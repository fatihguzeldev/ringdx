mod batch;
mod blocks;
mod browser_errors;
mod canvas;
pub use canvas::CanvasRange;
mod canvas_copy;
mod canvas_flip;
mod cast;
mod composite;
mod compressed;
mod compute;
mod feedback;
mod geometry;
mod grid;
mod mip;
mod modern;
mod modern_buffers;
mod native_blit;
mod predication;
mod prepare;
mod programmable;
mod queue;
mod readback;
mod refresh;
pub(crate) use composite::Layer;
mod copy;
mod depth;
mod depth_plane;
mod image;
mod indexed;
mod indirect;
mod overlay;
mod packed;
mod pipeline;
mod software;
mod static_vertices;
mod stream;
mod tessellation;
mod tiled;
mod typed;
mod uav_budget;
mod unordered_clear;
mod video;
mod window_slices;
use queue::Queue;
use stream::Stream;
use uav_budget::D3D11_MIN_ATOMIC_RESOURCE_BYTES;
pub use window_slices::{PendingWindowSlice, WindowOutputSlice, WindowSliceFrame};

use crate::graphics::{
    Clear, Compare, Cull, Draw, DrawState, DrawVertex, Image, PixelFormat, PreparedDraw,
    PreparedGeometryId, Rect, RenderError, Renderer as Render, SamplerState, TextureStage,
    WeakImage,
};
use image::{COLOR, GpuImage};
use pipeline::{Key, Shaders};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

type Result<T> = std::result::Result<T, RenderError>;

struct Resident {
    unused: std::cell::OnceCell<wgpu::Texture>,
    reservation: Option<crate::graphics::VideoReservation>,
    owner: WeakImage,
    gpu: GpuImage,
    srgb_view: Option<wgpu::TextureView>,
    multisampled_color: Option<wgpu::TextureView>,
    revision: Cell<u64>,
}
impl Resident {
    fn color_attachment(&self, clear: Option<wgpu::Color>) -> wgpu::RenderPassColorAttachment<'_> {
        let resolved = self.srgb_view.as_ref().unwrap_or(&self.gpu.view);
        let mut color = attachment(self.multisampled_color.as_ref().unwrap_or(resolved), clear);
        color.resolve_target = self.multisampled_color.as_ref().map(|_| resolved);
        color
    }
}
struct Batch {
    last_untextured: Option<(Key, [u32; 4])>,
    target: u64,
    depth_id: Option<u64>,
    color: Rc<Resident>,
    depth: Option<Rc<Resident>>,
    color_clear: Option<wgpu::Color>,
    depth_clear: Option<f32>,
    stencil_clear: Option<u32>,
}
struct Bindings {
    pipeline: wgpu::RenderPipeline,
    groups: [wgpu::BindGroup; 3],
}
struct Command {
    bindings: Option<Bindings>,
    static_buffer: Option<wgpu::Buffer>,
    vertices: Range<u32>,
    indices: Range<u32>,
    scissor: Rect,
    stencil: u32,
}
/// The counters count actual queue submissions and render passes issued for draw batches.
#[derive(Clone, Copy, Default)]
pub struct Statistics {
    pub batches: u64,
    pub render_passes: u64,
    pub draws: u64,
    pub texture_uploads: u64,
    /// Host bytes passed to surface and palette texture uploads.
    pub texture_bytes_uploaded: u64,
    pub readbacks: u64,
    /// Device-local copies used to construct dirty/scroll flip history, excluding final display copies.
    pub flip_history_copy_bytes: u64,
    pub source_key_blits: u64,
    pub geometry_bytes_uploaded: u64,
    /// Vertex and index bytes copied into mutable per-batch geometry streams.
    pub geometry_bytes_packed: u64,
    /// Extra CPU bytes written to compact patch staging, including destination descriptors.
    pub geometry_patch_bytes_staged: u64,
    /// Vertex and index bytes reused at their prior stream offsets without a mirror comparison.
    pub geometry_bytes_reused: u64,
    pub static_draws: u64,
    /// Entries in the image cache, excluding presentation surfaces and typed buffers.
    pub resident_images: usize,
    pub cached_pipelines: usize,
    pub cached_indexed_bytes: u64,
}

const D3D11_MIN_ATOMIC_WINDOW_BYTES: u64 = 8 * D3D11_MIN_ATOMIC_RESOURCE_BYTES;
const D3D11_1_ATOMIC_BANK_LIMIT: u64 = (u32::MAX as u64) & !3;

pub struct Renderer {
    limits: wgpu::Limits,
    features: wgpu::Features,
    atomic_storage_binding_size: u64,
    adapter_description: String,
    subgroup_range: Option<[u32; 2]>,
    fallback_adapter: bool,
    read_write_storage_textures: bool,
    device: wgpu::Device,
    queue: Queue,
    fault: Arc<AtomicU8>,
    device_loss: crate::graphics::DeviceLoss,
    outputs: canvas::Outputs,
    shaders: Shaders,
    white: wgpu::BindGroup,
    sampler_groups: HashMap<(wgpu::TextureView, wgpu::TextureView, SamplerState), wgpu::BindGroup>,
    mip_views: mip::Cache,
    samplers: HashMap<SamplerState, wgpu::Sampler>,
    colors: HashMap<[u32; 4], wgpu::BindGroup>,
    bump_colors: HashMap<([u32; 4], [u32; 8]), wgpu::BindGroup>,
    images: HashMap<u64, Rc<Resident>>,
    managed_retirement: std::sync::Weak<()>,
    image_readbacks: HashMap<u64, (crate::graphics::WeakImage, readback::ImageReadback)>,
    block_surfaces: blocks::Cache,
    pipelines: pipeline::PipelineCache,
    indexed: indexed::Cache,
    batch: Option<Batch>,
    program: programmable::State,
    modern: modern::State,
    software: software::State,
    compute: compute::State,
    predicate_arguments: Option<wgpu::ComputePipeline>,
    indirect: indirect::Normalizer,
    tile_directory_update: Option<wgpu::ComputePipeline>,
    tile_predicate_reduce: Option<wgpu::ComputePipeline>,
    predicate_clears: predication::ClearPipelines,
    predicate_samples: predication::SampleCopyPipelines,
    geometry: geometry::State,
    tessellation: tessellation::State,
    modern_buffers: modern_buffers::Buffers,
    commands: Vec<Command>,
    sampled: HashSet<u64>,
    depth_transfer: std::cell::OnceCell<depth::Transfer>,
    plane_writer: std::cell::OnceCell<depth_plane::PlaneWriter>,
    overlay: overlay::Cache,
    compositor: Option<composite::Compositor>,
    processor: video::VideoCanvas,
    key_pipeline: Option<wgpu::RenderPipeline>,
    native_blits: native_blit::Pipelines,
    stretch_pipeline: Option<wgpu::RenderPipeline>,
    srgb_stretch_pipeline: Option<wgpu::RenderPipeline>,
    display_copy_pipelines: std::collections::HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    cast_words: Option<wgpu::ComputePipeline>,
    packed_snapshot: Option<GpuImage>,
    static_vertices: static_vertices::Cache,
    vertex_stream: Stream,
    index_stream: Stream,
    prepared_slots: stream::PreparedSlots,
    timestamps: std::cell::OnceCell<timestamp::State>,
    patch_pipeline: std::cell::OnceCell<wgpu::ComputePipeline>,
    stats: Statistics,
}

impl Renderer {
    pub async fn new(canvas: Option<web_sys::HtmlCanvasElement>) -> Result<Self> {
        Self::new_with_canvas_range(canvas, CanvasRange::Standard).await
    }

    pub async fn new_with_canvas_range(
        canvas: Option<web_sys::HtmlCanvasElement>,
        range: CanvasRange,
    ) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = canvas
            .as_ref()
            .map(|c| instance.create_surface(wgpu::SurfaceTarget::Canvas(c.clone())))
            .transpose()
            .map_err(|_| RenderError::Unsupported)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: surface.as_ref(),
                ..Default::default()
            })
            .await
            .map_err(|_| RenderError::Unsupported)?;
        let adapter_limits = adapter.limits();
        let defaults = wgpu::Limits::default();
        macro_rules! available {
            ($field:ident, $required:literal) => {
                adapter_limits.$field.clamp(defaults.$field, $required)
            };
        }
        let limits = wgpu::Limits {
            max_texture_dimension_1d: available!(max_texture_dimension_1d, 16_384),
            max_texture_dimension_2d: available!(max_texture_dimension_2d, 16_384),
            max_texture_array_layers: available!(max_texture_array_layers, 2_048),
            max_vertex_buffers: available!(max_vertex_buffers, 32),
            max_vertex_attributes: available!(max_vertex_attributes, 32),
            max_inter_stage_shader_variables: available!(max_inter_stage_shader_variables, 32),
            max_sampled_textures_per_shader_stage: available!(
                max_sampled_textures_per_shader_stage,
                128
            ),
            max_storage_buffers_per_shader_stage: available!(
                max_storage_buffers_per_shader_stage,
                136
            ),
            max_storage_textures_per_shader_stage: available!(
                max_storage_textures_per_shader_stage,
                8
            ),
            max_uniform_buffers_per_shader_stage: available!(
                max_uniform_buffers_per_shader_stage,
                16
            ),
            max_color_attachment_bytes_per_sample: available!(
                max_color_attachment_bytes_per_sample,
                128
            ),
            max_compute_workgroup_storage_size: available!(
                max_compute_workgroup_storage_size,
                32_768
            ),
            max_compute_invocations_per_workgroup: available!(
                max_compute_invocations_per_workgroup,
                1_024
            ),
            max_compute_workgroup_size_x: available!(max_compute_workgroup_size_x, 1_024),
            max_compute_workgroup_size_y: available!(max_compute_workgroup_size_y, 1_024),
            ..defaults
        };
        let atomic_storage = adapter_limits
            .max_storage_buffer_binding_size
            .min(adapter_limits.max_buffer_size)
            .min(D3D11_1_ATOMIC_BANK_LIMIT);
        let requested = wgpu::Limits {
            max_storage_buffer_binding_size: limits
                .max_storage_buffer_binding_size
                .max(atomic_storage),
            max_buffer_size: limits.max_buffer_size.max(atomic_storage),
            ..limits.clone()
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("ringdx"),
                required_features: adapter.features()
                    & (wgpu::Features::SUBGROUP
                        | wgpu::Features::TIMESTAMP_QUERY
                        | wgpu::Features::TEXTURE_COMPRESSION_BC
                        | wgpu::Features::TEXTURE_COMPRESSION_BC_SLICED_3D
                        | wgpu::Features::BGRA8UNORM_STORAGE
                        | wgpu::Features::FLOAT32_FILTERABLE
                        | wgpu::Features::FLOAT32_BLENDABLE
                        | wgpu::Features::RG11B10UFLOAT_RENDERABLE
                        | wgpu::Features::DEPTH32FLOAT_STENCIL8
                        | wgpu::Features::INDIRECT_FIRST_INSTANCE
                        | wgpu::Features::DEPTH_CLIP_CONTROL
                        | wgpu::Features::DUAL_SOURCE_BLENDING),
                required_limits: requested,
                ..Default::default()
            })
            .await
            .map_err(|_| RenderError::Unsupported)?;
        let queue = Queue::new(queue);
        let adapter_info = adapter.get_info();
        let fallback_adapter = adapter_info.device_type == wgpu::DeviceType::Cpu;
        let fault = Arc::new(AtomicU8::new(0));
        let loss = fault.clone();
        let device_loss = crate::graphics::DeviceLoss::default();
        let lost = device_loss.clone();
        device.set_device_lost_callback(move |_, _| {
            loss.store(3, Ordering::Release);
            lost.report();
        });
        browser_errors::observe_uncaptured(
            device.as_webgpu().ok_or(RenderError::Unsupported)?,
            fault.clone(),
            device_loss.clone(),
        );
        let actual = device.limits();
        let features = device.features();
        let atomic_storage_binding_size = actual
            .max_storage_buffer_binding_size
            .min(actual.max_buffer_size);
        let limits = actual;
        let shaders = Shaders::new(&device);
        let white = GpuImage::new(&device, &shaders, 1, 1, COLOR);
        image::write(&queue, white.texture.as_image_copy(), &[255; 4], 4, 1, 1);
        let canvas = if let (Some(html), Some(surface)) = (canvas, surface) {
            Some(canvas::Canvas::configure(
                html, surface, &adapter, &device, &shaders, range,
            )?)
        } else {
            None
        };
        Ok(Self {
            limits,
            features,
            atomic_storage_binding_size,
            adapter_description: adapter_info.name,
            subgroup_range: features.contains(wgpu::Features::SUBGROUP).then_some([
                adapter_info.subgroup_min_size,
                adapter_info.subgroup_max_size,
            ]),
            fallback_adapter,
            read_write_storage_textures: instance
                .wgsl_language_features()
                .contains(wgpu::WgslLanguageFeatures::ReadOnlyAndReadWriteStorageTextures),
            indexed: Default::default(),
            device,
            queue,
            fault,
            device_loss,
            outputs: canvas::Outputs::new(instance, adapter, canvas),
            shaders,
            white: white.sampled.into_inner().unwrap(),
            sampler_groups: Default::default(),
            mip_views: Default::default(),
            samplers: Default::default(),
            colors: Default::default(),
            bump_colors: Default::default(),
            images: HashMap::new(),
            managed_retirement: Default::default(),
            image_readbacks: HashMap::new(),
            block_surfaces: Default::default(),
            pipelines: Default::default(),
            batch: None,
            program: Default::default(),
            modern: Default::default(),
            software: Default::default(),
            compute: Default::default(),
            predicate_arguments: None,
            indirect: Default::default(),
            tile_directory_update: None,
            tile_predicate_reduce: None,
            predicate_clears: Default::default(),
            predicate_samples: Default::default(),
            geometry: Default::default(),
            tessellation: Default::default(),
            modern_buffers: Default::default(),
            commands: Vec::new(),
            sampled: HashSet::new(),
            depth_transfer: Default::default(),
            plane_writer: Default::default(),
            overlay: Default::default(),
            compositor: None,
            processor: Default::default(),
            key_pipeline: None,
            native_blits: Default::default(),
            stretch_pipeline: None,
            srgb_stretch_pipeline: None,
            display_copy_pipelines: Default::default(),
            cast_words: None,
            packed_snapshot: None,
            static_vertices: Default::default(),
            vertex_stream: Stream::default(),
            index_stream: Stream::default(),
            prepared_slots: Default::default(),
            timestamps: Default::default(),
            patch_pipeline: Default::default(),
            stats: Statistics::default(),
        })
    }

    // Call after submitting any pending use of these backings. Delay the release
    // of logical video memory until the queue has retired its references.
    fn retire_images(&mut self, mut remove: impl FnMut(&u64, &Resident) -> bool) {
        let mut reservations = Vec::new();
        let mut retired = HashSet::new();
        self.images.retain(|id, record| {
            if !remove(id, record) {
                return true;
            }
            retired.insert(*id);
            if let Some(reservation) = record.reservation.clone() {
                reservations.push(reservation);
            }
            false
        });
        if !retired.is_empty() {
            self.invalidate_image_bindings(|id| !retired.contains(&id));
        }
        if !reservations.is_empty() {
            self.queue
                .on_submitted_work_done(move || drop(reservations));
        }
    }

    fn invalidate_image_bindings(&mut self, keep: impl Fn(u64) -> bool) {
        self.compute.prune_typed_images(&keep);
        self.software.ordered_transfers.prune(&keep);
        self.mip_views.prune(|id| keep(*id));
        self.program.prune_views(|id| keep(*id));
        self.modern.prune_textures(keep);
        self.sampler_groups.clear();
    }

    pub fn statistics(&self) -> Statistics {
        Statistics {
            resident_images: self.images.len(),
            cached_pipelines: self.pipelines.len()
                + self.program.cached_pipelines()
                + self.modern.cached_pipelines()
                + self.overlay.len(),
            cached_indexed_bytes: self.indexed.cached_bytes(),
            ..self.stats
        }
    }

    pub fn max_interstage_shader_variables(&self) -> u32 {
        self.limits.max_inter_stage_shader_variables
    }
    fn live(&self) -> Result<()> {
        match self.fault.load(Ordering::Acquire) {
            0 => Ok(()),
            1 => Err(RenderError::InvalidCall),
            2 => Err(RenderError::OutOfMemory),
            _ => Err(RenderError::DeviceLost),
        }
    }
    fn pending_use(&self, id: u64) -> bool {
        if self.compute.uses_image(id) {
            return true;
        }
        self.batch
            .as_ref()
            .is_some_and(|b| b.target == id || b.depth_id == Some(id))
            || self.sampled.contains(&id)
            || self.program.pending_use(id)
            || self.modern.pending_use(id)
    }
    fn reserve_upload(
        &mut self,
        image: &Image,
    ) -> Result<Option<crate::graphics::VideoReservation>> {
        if let Ok(charge) = image.reserve_video_memory() {
            return Ok(charge);
        }
        // A guest retry must not evict another texture while the first
        // selection is still charged to the submitting queue.
        if self.managed_retirement.strong_count() != 0 {
            return Err(RenderError::WouldBlock);
        }
        let images = self
            .images
            .values()
            .filter_map(|r| r.owner.upgrade())
            .chain(self.indexed.images())
            .filter(|i| !self.pending_use(i.id()));
        let victims = image.eviction_candidates(images);
        if victims.is_empty() {
            return Err(RenderError::OutOfMemory);
        }
        let victims: HashSet<_> = victims.into_iter().collect();
        self.indexed.evict_set(&self.queue, &victims);
        self.retire_images(|id, _| victims.contains(id));
        let done = Arc::new(());
        self.managed_retirement = Arc::downgrade(&done);
        self.queue.on_submitted_work_done(move || drop(done));
        Err(RenderError::WouldBlock)
    }

    fn prune_images(&mut self) -> Result<()> {
        self.software.prune();
        self.block_surfaces.prune();
        self.indexed.prune(&self.queue);
        let expired = |r: &Resident| r.owner.upgrade().is_none();
        if self
            .images
            .iter()
            .any(|(id, r)| expired(r) && self.pending_use(*id))
        {
            self.flush()?;
        }
        self.retire_images(|_, r| expired(r));
        Ok(())
    }
    fn gpu(&mut self, img: &Image) -> Result<GpuImage> {
        Ok(self.realize(img, false)?.gpu.clone())
    }
    fn resident_image_format(&self, image: &Image) -> Result<wgpu::TextureFormat> {
        let features = self.device.features();
        let format = match image.format() {
            PixelFormat::Typed(format) => {
                typed::Layout::resident_format(format, features).ok_or(RenderError::Unsupported)?
            }
            _ => image::format(image)?,
        };
        if !features.contains(format.required_features()) {
            return Err(RenderError::Unsupported);
        }
        Ok(format)
    }

    fn realize(&mut self, img: &Image, overwrite: bool) -> Result<Rc<Resident>> {
        self.live()?;
        if img.leased() {
            return Err(RenderError::WouldBlock);
        }
        let previous = self.images.get(&img.id());
        if let Some(record) = previous
            && record.revision.get() == img.revision()
            && record.owner.same_interpretation(img)
        {
            return Ok(record.clone());
        }
        let previous = previous.cloned();
        let current = previous
            .as_ref()
            .filter(|record| record.revision.get() == img.revision());
        if !overwrite && !img.cpu_is_current() && current.is_none() {
            return Err(RenderError::WouldBlock);
        }
        let limit = self.limits.max_texture_dimension_2d;
        if img.width() > limit || img.height() > limit {
            return Err(RenderError::Unsupported);
        }
        let format = self.resident_image_format(img)?;
        let multisampled = img.sample_count() != 1;
        let flags = format
            .guaranteed_format_features(self.device.features())
            .flags;
        if multisampled && !flags.sample_count_supported(img.sample_count()) {
            return Err(RenderError::Unsupported);
        }
        if multisampled && !overwrite && img.revision() != 0 && current.is_none() {
            // Sample contents cannot be restored from resolved CPU bytes.
            return Err(RenderError::Unsupported);
        }
        // A queue upload must follow all previously recorded consumers of the old bytes.
        if previous.is_some() {
            if self.pending_use(img.id()) {
                self.flush()?;
            }
        } else {
            self.prune_images()?;
        }
        let reservation = self.reserve_upload(img)?;
        let compatible = previous
            .as_ref()
            .filter(|record| record.gpu.texture.format() == format);
        let (gpu, multisampled_color) = if let Some(r) = compatible {
            (r.gpu.clone(), r.multisampled_color.clone())
        } else if multisampled
            && !flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
        {
            (GpuImage::multisampled(&self.device, img, format), None)
        } else {
            let gpu = GpuImage::new(
                &self.device,
                &self.shaders,
                img.width(),
                img.height(),
                format,
            );
            let color = multisampled.then(|| {
                let multi = GpuImage::multisampled(&self.device, img, format);
                let (ms, resolved) = if img.format().is_srgb() {
                    (multi.srgb_view(), gpu.srgb_view())
                } else {
                    (multi.view, gpu.view.clone())
                };
                if !overwrite
                    && matches!(
                        img.format(),
                        PixelFormat::Xrgb8888
                            | PixelFormat::Xrgb8888Srgb
                            | PixelFormat::R8Unorm
                            | PixelFormat::Rg8Unorm
                    )
                {
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    let mut initial = attachment(&ms, Some(wgpu::Color::BLACK));
                    initial.resolve_target = Some(&resolved);
                    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(initial)],
                        ..Default::default()
                    }));
                    self.queue.submit([encoder.finish()]);
                }
                ms
            });
            (gpu, color)
        };
        let previous_revision = compatible
            .filter(|_| !img.format().is_depth())
            .map(|r| r.revision.get());
        let bytes = if overwrite {
            0
        } else if let Some(previous) = current {
            if previous.gpu.texture.format() != format {
                if multisampled {
                    return Err(RenderError::Unsupported);
                }
                let old = previous.owner.upgrade().ok_or(RenderError::WouldBlock)?;
                self.copy_cast(&old, &previous.gpu, img, &gpu)?;
            }
            0
        } else if multisampled || img.zero_gpu_initialization() {
            0
        } else {
            img.upload_changes(previous_revision, |rect| {
                image::upload(
                    &self.device,
                    &self.queue,
                    img,
                    image::UploadTarget::Surface(&gpu, &self.depth_transfer),
                    rect,
                )
            })?
        };
        self.stats.texture_bytes_uploaded += bytes;
        img.record_upload(bytes);
        img.uploaded();
        let record = Rc::new(Resident {
            unused: Default::default(),
            reservation,
            owner: img.downgrade(),
            srgb_view: img.format().is_srgb().then(|| {
                self.images
                    .get(&img.id())
                    .and_then(|resident| resident.srgb_view.clone())
                    .unwrap_or_else(|| gpu.srgb_view())
            }),
            gpu,
            multisampled_color,
            revision: Cell::new(img.revision()),
        });
        if previous.is_some() && compatible.is_none() {
            self.invalidate_image_bindings(|id| id != img.id());
        }
        self.images.insert(img.id(), Rc::clone(&record));
        self.stats.texture_uploads += u64::from(bytes != 0);
        Ok(record)
    }

    #[inline]
    fn attachments(
        &mut self,
        target: &Image,
        depth: Option<&Image>,
        overwrite_color: bool,
    ) -> Result<()> {
        let depth_id = depth.map(Image::id);
        if let Some(batch) = &self.batch
            && batch.target == target.id()
            && batch.depth_id == depth_id
        {
            self.live()?;
            let current = |img: &Image, record: &Resident| {
                !img.leased()
                    && record.revision.get() == img.revision()
                    && record.owner.same_interpretation(img)
            };
            if current(target, &batch.color)
                && depth
                    .zip(batch.depth.as_deref())
                    .is_none_or(|(z, r)| current(z, r))
            {
                return Ok(());
            }
        }
        self.change_attachments(target, depth, overwrite_color)
    }

    #[inline(never)]
    fn change_attachments(
        &mut self,
        target: &Image,
        depth: Option<&Image>,
        overwrite_color: bool,
    ) -> Result<()> {
        if !renderable(target.format()) {
            return Err(RenderError::Unsupported);
        }
        if depth.is_some_and(|z| {
            !z.format().is_depth()
                || z.width() != target.width()
                || z.height() != target.height()
                || z.sample_count() != target.sample_count()
        }) {
            return Err(RenderError::InvalidCall);
        }
        let depth_id = depth.map(Image::id);
        self.flush()?;
        let gpu_depth = depth.map(|z| self.realize(z, false)).transpose()?;
        let color = self.realize(target, overwrite_color)?;
        self.batch = Some(Batch {
            last_untextured: None,
            target: target.id(),
            depth_id,
            color,
            depth: gpu_depth,
            color_clear: None,
            depth_clear: None,
            stencil_clear: None,
        });
        Ok(())
    }

    #[inline]
    fn mark(&mut self, img: &Image) {
        let active = self.batch.as_ref().and_then(|batch| {
            if batch.target == img.id() {
                Some(&*batch.color)
            } else if batch.depth_id == Some(img.id()) {
                batch.depth.as_deref()
            } else {
                None
            }
        });
        let record = active.unwrap_or_else(|| &self.images[&img.id()]);
        record.revision.set(img.mark_gpu_write());
    }
    fn stage_group(&mut self, stage: TextureStage<'_>) -> Result<wgpu::BindGroup> {
        let Some(img) = stage.image else {
            return Ok(self.white.clone());
        };
        if stage.mips.is_empty()
            && stage.cube_faces == 0
            && stage.coverage.is_none()
            && stage.sampler == SamplerState::default()
        {
            return self
                .gpu(img)?
                .sampled
                .into_inner()
                .ok_or(RenderError::Unsupported);
        }
        let (view, reuse) = self.mip_view(img, stage.mips, stage.cube_faces, false)?;
        let (mask, mask_reuse) = match stage.coverage {
            Some(mask) => self.mip_view(
                mask,
                stage.coverage_mips,
                stage.cube_faces,
                stage.sampler.linear_mag || stage.sampler.linear_min || stage.sampler.linear_mip,
            )?,
            None => (view.clone(), true),
        };
        let sampler = self
            .samplers
            .entry(stage.sampler)
            .or_insert_with(|| Shaders::sampler(&self.device, stage.sampler));
        let group = || {
            self.shaders
                .bind_texture(&self.device, &view, sampler, &mask, stage.program.cube)
        };
        if !reuse || !mask_reuse {
            return Ok(group());
        }
        Ok(self
            .sampler_groups
            .entry((view.clone(), mask.clone(), stage.sampler))
            .or_insert_with(group)
            .clone())
    }
    fn colors(&mut self, colors: [u32; 4]) -> wgpu::BindGroup {
        if self.colors.len() >= 128 && !self.colors.contains_key(&colors) {
            self.colors.clear();
        }
        self.colors
            .entry(colors)
            .or_insert_with(|| self.shaders.colors(&self.device, colors, [0; 8]))
            .clone()
    }
    fn draw_constants(&mut self, draw: &Draw<'_>, colors: [u32; 4]) -> Result<wgpu::BindGroup> {
        let stage = draw.stages[0];
        let Some(bump) = stage.bump else {
            return Ok(self.colors(colors));
        };
        let (delta, luminance) = match stage.image.map(Image::format) {
            Some(PixelFormat::V8U8) => (255. / 127., 1.),
            Some(PixelFormat::L6V5U5) => (255. / 120., 255. / 252.),
            _ => return Err(RenderError::InvalidCall),
        };
        let [a, b, c, d] = bump.matrix;
        let key = [
            a,
            b,
            c,
            d,
            bump.luminance_scale,
            bump.luminance_offset,
            delta,
            luminance,
        ]
        .map(f32::to_bits);
        if self.bump_colors.len() >= 128 && !self.bump_colors.contains_key(&(colors, key)) {
            self.bump_colors.clear();
        }
        Ok(self
            .bump_colors
            .entry((colors, key))
            .or_insert_with(|| self.shaders.colors(&self.device, colors, key))
            .clone())
    }
    pub async fn wait(&mut self) -> Result<()> {
        self.flush()?;
        let (done, wait) = futures_channel::oneshot::channel();
        self.queue.on_submitted_work_done(move || {
            let _ = done.send(());
        });
        wait.await.map_err(|_| RenderError::DeviceLost)?;
        self.live()
    }
}

fn ops<T: Copy>(clear: Option<T>) -> wgpu::Operations<T> {
    wgpu::Operations {
        load: clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear),
        store: wgpu::StoreOp::Store,
    }
}
fn attachment(
    view: &wgpu::TextureView,
    clear: Option<wgpu::Color>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: ops(clear),
    }
}
fn renderable(format: PixelFormat) -> bool {
    format.rgba8_target()
        || matches!(
            format,
            PixelFormat::Rgb555 | PixelFormat::Rgb565 | PixelFormat::Bgr24
        )
}
fn color_mask(target: &Image) -> wgpu::ColorWrites {
    use wgpu::ColorWrites as W;
    match target.format() {
        PixelFormat::Typed(_) => W::ALL,
        PixelFormat::Argb8888
        | PixelFormat::Abgr8888
        | PixelFormat::Argb8888Srgb
        | PixelFormat::Abgr8888Srgb => W::ALL,
        PixelFormat::R8Unorm => W::RED,
        PixelFormat::Rg8Unorm => W::RED | W::GREEN,
        PixelFormat::A8Unorm => W::ALPHA,
        _ => W::COLOR,
    }
}
fn full(img: &Image) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right: img.width(),
        bottom: img.height(),
    }
}

mod timestamp;
impl Render for Renderer {
    fn device_loss(&self) -> Option<crate::graphics::DeviceLoss> {
        Some(self.device_loss.clone())
    }
    fn device_limits(&self) -> crate::graphics::DeviceLimits {
        crate::graphics::DeviceLimits {
            texture_2d: self.limits.max_texture_dimension_2d,
            texture_3d: self.limits.max_texture_dimension_3d,
            texture_array_layers: self.limits.max_texture_array_layers,
            streams: self.limits.max_vertex_buffers,
            stride: self.limits.max_vertex_buffer_array_stride,
            render_targets: self.limits.max_color_attachments.min(
                self.limits.max_color_attachment_bytes_per_sample / modern::COLOR_ATTACHMENT_COST,
            ),
            buffer_bytes: self
                .limits
                .max_buffer_size
                .min(D3D11_MIN_ATOMIC_WINDOW_BYTES),
            multisample_four: true,
        }
    }

    fn adapter_description(&self) -> Option<&str> {
        (!self.adapter_description.is_empty()).then_some(&self.adapter_description)
    }

    fn is_fallback_adapter(&self) -> Option<bool> {
        Some(self.fallback_adapter)
    }

    fn modern_vertex_streams(&self) -> u32 {
        modern::guest_streams(&self.limits)
    }

    fn modern_texture_support(
        &self,
        format: PixelFormat,
    ) -> crate::graphics::modern::TextureSupport {
        use crate::graphics::modern::TextureSupport;

        if let PixelFormat::Video(format) = format {
            return video::texture_support(self, format);
        }
        if format == PixelFormat::Typed(crate::graphics::TypedFormat::Rgb10A2XrBias) {
            return TextureSupport {
                texture_2d: true,
                cpu_lockable: true,
                display: true,
                ..Default::default()
            };
        }
        if let PixelFormat::Typed(format) = format {
            use crate::graphics::TypedFormat;
            use wgpu::TextureFormatFeatureFlags as Flags;
            let features = self.device.features();
            let layout = typed::Layout::select(format, features);
            let color = layout.is_some();
            let attachment = typed::Layout::color_attachment(format, features);
            let flags = attachment.map_or(Flags::empty(), |(_, flags)| flags);
            let emulated = software::emulates_color(PixelFormat::Typed(format));
            let render_target = attachment.is_some() || emulated;
            let packed_msaa =
                render_target && software::format_supported(PixelFormat::Typed(format));
            let software_four = render_target && software::packed_four(format, flags);
            return TextureSupport {
                texture_1d: color,
                texture_2d: color,
                texture_3d: color && self.limits.max_texture_dimension_3d != 0,
                texture_cube: color && self.limits.max_texture_array_layers >= 6,
                shader_load: color,
                typed_uav_store: compute::typed::support(
                    PixelFormat::Typed(format),
                    features,
                    false,
                ),
                typed_uav_load: compute::typed::support(PixelFormat::Typed(format), features, true),
                typed_uav_atomics: matches!(
                    format,
                    TypedFormat::R32Float | TypedFormat::R32Uint | TypedFormat::R32Sint
                ) && self.atomic_storage_binding_size
                    >= D3D11_MIN_ATOMIC_RESOURCE_BYTES
                    && self.limits.max_storage_buffers_per_shader_stage >= 8
                    && self.limits.max_bind_groups >= 3
                    && self.limits.max_bindings_per_bind_group
                        > crate::shaders::dxbc::STORAGE_TEXTURE_METADATA,
                shader_sample: color && layout.is_some_and(|layout| layout.filterable(features)),
                mip: color,
                mip_autogen: mip::generation_format(PixelFormat::Typed(format), features).is_some(),
                render_target,
                blendable: emulated && !format.is_integer()
                    || format.packed16_channels().is_some()
                    || flags.contains(Flags::BLENDABLE),
                sample_count_two: packed_msaa,
                sample_count_four: flags.contains(Flags::MULTISAMPLE_X4) || software_four,
                sample_count_eight: packed_msaa,
                sample_count_sixteen: packed_msaa,
                multisample_resolve: flags
                    .contains(Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_RESOLVE)
                    || packed_msaa && !format.is_integer(),
                multisample_load: flags.contains(Flags::MULTISAMPLE_X4) || packed_msaa,
                cpu_lockable: true,
                display: color && format.displayable(),
                ..Default::default()
            };
        }
        if matches!(
            format,
            PixelFormat::Compressed(_) | PixelFormat::PackedRgb(_)
        ) {
            return TextureSupport {
                texture_1d: matches!(format, PixelFormat::PackedRgb(_)),
                texture_2d: true,
                texture_3d: self.limits.max_texture_dimension_3d != 0,
                texture_cube: self.limits.max_texture_array_layers >= 6,
                shader_load: true,
                shader_sample: true,
                mip: true,
                cpu_lockable: true,
                ..Default::default()
            };
        }
        let features = self.device.features();
        use wgpu::TextureFormatFeatureFlags as Flags;
        let multisample =
            |format: wgpu::TextureFormat| format.guaranteed_format_features(features).flags;
        // Native WebGPU may compare D24 at float32 precision. The software
        // multisample attachment has explicit 24-bit depth and 8-bit stencil.
        if format == PixelFormat::Z24S8 {
            return TextureSupport {
                texture_1d: true,
                texture_2d: true,
                texture_cube: self.limits.max_texture_array_layers >= 6,
                mip: true,
                cpu_lockable: true,
                shader_sample: features.contains(wgpu::Features::FLOAT32_FILTERABLE),
                depth_stencil: true,
                sample_count_two: true,
                sample_count_four: true,
                sample_count_eight: true,
                sample_count_sixteen: true,
                ..Default::default()
            };
        }
        let depth_format = match format {
            PixelFormat::Z16 => Some(wgpu::TextureFormat::Depth16Unorm),
            PixelFormat::Z32Float => Some(wgpu::TextureFormat::Depth32Float),
            PixelFormat::Z32FloatS8 if features.contains(wgpu::Features::DEPTH32FLOAT_STENCIL8) => {
                Some(wgpu::TextureFormat::Depth32FloatStencil8)
            }
            _ => None,
        };
        if let Some(format) = depth_format {
            return TextureSupport {
                texture_1d: true,
                texture_2d: true,
                texture_cube: self.limits.max_texture_array_layers >= 6,
                mip: true,
                cpu_lockable: true,
                shader_sample: features.contains(wgpu::Features::FLOAT32_FILTERABLE),
                depth_stencil: true,
                sample_count_two: true,
                sample_count_four: multisample(format).contains(Flags::MULTISAMPLE_X4),
                sample_count_eight: true,
                sample_count_sixteen: true,
                ..Default::default()
            };
        }
        if !format.rgba8_target() {
            return TextureSupport::default();
        }
        let color_format = if format.is_srgb() {
            COLOR.add_srgb_suffix()
        } else {
            COLOR
        };
        let color = multisample(color_format);
        let packed_msaa = software::format_supported(format);
        TextureSupport {
            texture_1d: true,
            texture_2d: true,
            texture_3d: self.limits.max_texture_dimension_3d > 0,
            texture_cube: self.limits.max_texture_array_layers >= 6,
            typed_uav_store: compute::typed::support(format, features, false),
            typed_uav_load: compute::typed::support(format, features, true),
            typed_uav_atomics: false,
            shader_load: true,
            shader_sample: true,
            mip: true,
            mip_autogen: true,
            render_target: true,
            blendable: true,
            depth_stencil: false,
            sample_count_two: packed_msaa,
            sample_count_four: color.contains(Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_RESOLVE),
            sample_count_eight: packed_msaa,
            sample_count_sixteen: packed_msaa,
            multisample_resolve: color.contains(Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_RESOLVE),
            multisample_load: color.contains(Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_RESOLVE),
            cpu_lockable: true,
            display: matches!(
                format,
                PixelFormat::Argb8888
                    | PixelFormat::Abgr8888
                    | PixelFormat::Argb8888Srgb
                    | PixelFormat::Abgr8888Srgb
            ),
        }
    }

    fn supports_depth_shader_views(&self) -> bool {
        true
    }

    fn supports_stream_output(&self) -> bool {
        geometry::stream_output::supported(&self.limits)
    }

    fn supports_modern_draw(&self) -> bool {
        true
    }

    fn supports_render_pass_emulation(&self) -> bool {
        // The software rasterizer shares attachment storage with compute.
        // Keep the full raster binding budget plus writable texture access.
        self.supports_counted_draws_without_uavs()
            && self.limits.max_storage_textures_per_shader_stage != 0
    }

    fn supports_versioned_transfers(&self) -> bool {
        self.limits.max_storage_buffers_per_shader_stage >= 2
    }

    fn supports_default_resource_mapping(&self) -> bool {
        self.supports_versioned_transfers()
    }

    fn tiled_resources_tier(&self) -> u32 {
        let common = self.supports_d3d11_1_unordered_access()
            && self.supports_counted_occlusion()
            && self.limits.max_texture_dimension_2d >= crate::shaders::dxbc::BUFFER_SRV_PAGE_EDGE
            && self
                .features
                .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        if !common {
            return 0;
        }
        if self.limits.max_texture_dimension_3d >= 2048 {
            3
        } else {
            2
        }
    }

    fn supports_tiled_format(&self, format: PixelFormat) -> bool {
        modern::textures::tiled_sample_format_supported(self.features, format)
    }

    fn supports_min_max_filtering(&self) -> bool {
        self.tiled_resources_tier() >= 2
    }

    fn subgroup_range(&self) -> Option<[u32; 2]> {
        self.subgroup_range
    }
    fn supports_pixel_waves(&self) -> bool {
        self.features.contains(wgpu::Features::SUBGROUP)
    }

    fn supports_software_pixel_waves(&self) -> bool {
        self.supports_counted_draws_without_uavs()
    }

    fn supports_color_sample_positions(&self) -> bool {
        self.supports_counted_draws_without_uavs()
    }

    fn supports_forced_sampling(&self) -> bool {
        self.supports_counted_draws_without_uavs()
    }

    fn d3d11_3_raster_capabilities(&self) -> crate::graphics::modern::RasterCapabilities {
        crate::graphics::modern::RasterCapabilities {
            conservative_rasterization_tier: if self.supports_counted_draws_without_uavs() {
                3
            } else {
                0
            },
            ps_specified_stencil_ref: self.supports_counted_draws_without_uavs(),
            rasterizer_ordered_views: self.supports_d3d11_1_unordered_access()
                && software::supports_ordered_attachments(self),
            vp_and_rt_array_index_from_any_shader: self.supports_counted_draws_without_uavs(),
            typed_uav_load_additional_formats: self.supports_d3d11_resource_limits()
                && compute::typed::supports_additional_loads(self.device.features()),
        }
    }

    fn supports_output_logic(&self) -> bool {
        self.supports_counted_draws_without_uavs()
    }

    fn supports_shader_buffer_views(&self) -> bool {
        use crate::shaders::dxbc::{BUFFER_SRV_SLOTS, raster_srv_binding};
        self.limits.max_bind_groups >= 3
            && self.limits.max_storage_buffers_per_shader_stage > 0
            && self.limits.max_storage_buffer_binding_size >= 4
            && self.limits.max_uniform_buffer_binding_size >= (BUFFER_SRV_SLOTS + 8) as u64 * 16
            && self.limits.max_bindings_per_bind_group
                > raster_srv_binding(1, BUFFER_SRV_SLOTS as u32)
    }

    fn supports_texture_comparison(&self) -> bool {
        true
    }

    fn supports_texture_gather(&self) -> bool {
        true
    }

    fn draw_modern(&mut self, draw: &crate::graphics::modern::Draw<'_>) -> Result<()> {
        self.render_modern(draw, &[])
    }

    fn supports_occlusion_predicates(&self) -> bool {
        true
    }

    fn supports_counted_occlusion(&self) -> bool {
        self.atomic_storage_binding_size >= D3D11_MIN_ATOMIC_WINDOW_BYTES
            && self.supports_counted_draws_without_uavs()
    }

    fn supports_counted_draws_without_uavs(&self) -> bool {
        self.atomic_storage_binding_size >= D3D11_MIN_ATOMIC_RESOURCE_BYTES
            && self.limits.max_storage_buffers_per_shader_stage >= 8
            && self.limits.max_uniform_buffers_per_shader_stage >= 12
    }

    fn supports_pipeline_statistics(&self) -> bool {
        self.supports_counted_occlusion()
    }

    fn supports_d3d11_compute_limits(&self) -> bool {
        self.limits.max_compute_invocations_per_workgroup >= 1024
            && self.limits.max_compute_workgroup_size_x >= 1024
            && self.limits.max_compute_workgroup_size_y >= 1024
            && self.limits.max_compute_workgroup_size_z >= 64
            && self.limits.max_compute_workgroups_per_dimension >= 65_535
            && self.limits.max_compute_workgroup_storage_size >= 32 << 10
            && self.read_write_storage_textures
    }

    fn supports_folded_atlas_planes(&self) -> bool {
        self.sampled_atlas_extent() != 0
    }

    fn sampled_atlas_extent(&self) -> u32 {
        use crate::shaders::dxbc::{SAMPLED_ATLAS_ROWS_BINDING, SAMPLED_ATLAS_ROWS_WIDTH};
        let edge = self.limits.max_texture_dimension_2d;
        if edge >= SAMPLED_ATLAS_ROWS_WIDTH
            && self.limits.max_sampled_textures_per_shader_stage >= 2
            && self.limits.max_bindings_per_bind_group > SAMPLED_ATLAS_ROWS_BINDING
        {
            edge
        } else {
            0
        }
    }

    fn supports_d3d11_resource_limits(&self) -> bool {
        self.supports_shader_buffer_views()
            && self.limits.max_texture_dimension_1d >= 16_384
            && self.limits.max_bind_groups >= 4
            && self.sampled_atlas_extent() != 0
            && self.limits.max_storage_buffers_per_shader_stage >= 10
            && self.limits.max_storage_textures_per_shader_stage >= 8
            && self.limits.max_samplers_per_shader_stage >= 16
            && self.limits.max_uniform_buffers_per_shader_stage >= 12
            && self.limits.max_uniform_buffer_binding_size >= 64 << 10
    }

    fn supports_d3d11_1_unordered_access(&self) -> bool {
        use crate::{graphics::TypedFormat, shaders::dxbc::STORAGE_TEXTURE_METADATA};

        self.supports_d3d11_resource_limits()
            && self.limits.max_bindings_per_bind_group > STORAGE_TEXTURE_METADATA
            && uav_budget::fits_all_stages(
                self.atomic_storage_binding_size,
                self.limits.max_storage_buffers_per_shader_stage,
            )
            && [
                TypedFormat::R32Uint,
                TypedFormat::R32Sint,
                TypedFormat::R32Float,
            ]
            .into_iter()
            .all(|format| {
                let support = self.modern_texture_support(PixelFormat::Typed(format));
                support.typed_uav_store && support.typed_uav_load && support.typed_uav_atomics
            })
    }

    fn draw_modern_with_occlusion(
        &mut self,
        draw: &crate::graphics::modern::Draw<'_>,
        scopes: &[crate::graphics::modern::BufferMemory],
    ) -> Result<()> {
        self.render_modern(draw, scopes)
    }

    fn draw_modern_indirect(
        &mut self,
        draw: &crate::graphics::modern::Draw<'_>,
        arguments: &crate::graphics::modern::BufferMemory,
        offset: u32,
        scopes: &[crate::graphics::modern::BufferMemory],
    ) -> Result<()> {
        self.render_indirect(draw, arguments, offset, scopes)
    }

    fn draw_modern_counted(
        &mut self,
        draw: &crate::graphics::modern::Draw<'_>,
        span: crate::graphics::CountedIndirect<'_>,
        scopes: &[crate::graphics::modern::BufferMemory],
    ) -> Result<()> {
        self.render_counted_indirect(draw, span, scopes, false)
    }

    fn transfer_indirect_view(&mut self, view: crate::graphics::IndirectView<'_>) -> Result<()> {
        self.project_indirect(view)
    }

    fn addressed_indirect_limit(&self) -> u64 {
        self.limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size)
    }

    fn draw_modern_addressed(
        &mut self,
        draw: &crate::graphics::modern::Draw<'_>,
        span: crate::graphics::CountedIndirect<'_>,
        scopes: &[crate::graphics::modern::BufferMemory],
    ) -> Result<()> {
        self.render_counted_indirect(draw, span, scopes, true)
    }

    async fn draw_modern_indirect_with_readback(
        &mut self,
        draw: &crate::graphics::modern::Draw<'_>,
        arguments: &crate::graphics::modern::BufferMemory,
        offset: u32,
        scopes: &[crate::graphics::modern::BufferMemory],
    ) -> Result<()> {
        self.render_indirect_with_readback(draw, arguments, offset, scopes)
            .await
    }

    fn draw_modern_auto(
        &mut self,
        draw: &crate::graphics::modern::Draw<'_>,
        cursor: &crate::graphics::modern::BufferMemory,
        offset_stride_capacity: [u32; 3],
        scopes: &[crate::graphics::modern::BufferMemory],
    ) -> Result<()> {
        self.render_auto(draw, cursor, offset_stride_capacity, scopes)
    }

    fn finish_counted_occlusion(
        &mut self,
        scope: &crate::graphics::modern::BufferMemory,
    ) -> Result<crate::graphics::GpuOcclusionCount> {
        self.read_counted_occlusion(scope)
    }

    fn finish_stream_output_statistics(
        &mut self,
        scope: &crate::graphics::modern::BufferMemory,
    ) -> Result<crate::graphics::GpuStreamOutputStatistics> {
        self.read_stream_output_statistics(scope)
    }

    fn supports_mesh_statistics(&self) -> bool {
        self.supports_pipeline_statistics() && self.supports_counted_draws_without_uavs()
    }

    fn resolve_mesh_statistics(
        &mut self,
        primary: &crate::graphics::modern::BufferMemory,
        amplification: &crate::graphics::modern::BufferMemory,
        mesh: &crate::graphics::modern::BufferMemory,
        result: &crate::graphics::modern::BufferMemory,
    ) -> Result<()> {
        self.merge_mesh_statistics(primary, amplification, mesh, result)
    }
    fn finish_pipeline_statistics(
        &mut self,
        scope: &crate::graphics::modern::BufferMemory,
    ) -> Result<crate::graphics::GpuPipelineStatistics> {
        self.read_pipeline_statistics(scope)
    }

    fn finish_occlusion(
        &mut self,
        scope: &crate::graphics::modern::BufferMemory,
    ) -> Result<crate::graphics::GpuPredicate> {
        self.read_occlusion(scope)
    }

    fn normalize_indirect(
        &mut self,
        span: crate::graphics::CountedIndirect<'_>,
    ) -> Result<crate::graphics::modern::BufferMemory> {
        self.pack_indirect(span, None)
    }

    fn indirect_mesh_buffer_limit(&self) -> u64 {
        self.limits.max_storage_buffer_binding_size
    }

    fn expand_mesh_primitives(
        &mut self,
        layout: crate::graphics::modern::MeshPrimitiveLayout,
        buffers: [&crate::graphics::modern::BufferMemory; 3],
        grid: &crate::graphics::modern::BufferMemory,
    ) -> Result<()> {
        self.expand_mesh(layout, buffers, grid)
    }

    fn plan_mesh_children(
        &mut self,
        batch: &crate::graphics::modern::MeshChildren<'_>,
    ) -> Result<()> {
        self.assign_mesh_children(batch)
    }

    fn plan_indirect_mesh(
        &mut self,
        record: crate::graphics::CountedIndirect<'_>,
        capacity: u32,
        windows: u32,
    ) -> Result<crate::graphics::modern::BufferMemory> {
        self.pack_indirect(record, Some((capacity, windows)))
    }

    fn dispatch_modern(&mut self, dispatch: &crate::graphics::modern::Dispatch<'_>) -> Result<()> {
        self.run_compute(dispatch)
    }

    fn supports_feedback_transcode(&self, plane: crate::graphics::modern::FeedbackPlane) -> bool {
        self.feedback_bindings(plane).is_ok()
    }

    fn transcode_feedback(
        &mut self,
        request: crate::graphics::modern::FeedbackTranscode<'_>,
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        self.encode_feedback(request, predicate)
    }

    fn supports_pattern_clear(&self) -> bool {
        self.limits.max_storage_buffers_per_shader_stage >= 1
            && self.limits.max_compute_invocations_per_workgroup >= 64
            && self.limits.max_compute_workgroup_size_x >= 64
    }
    fn clear_modern_buffer(
        &mut self,
        buffer: &crate::graphics::modern::BufferMemory,
        range: Range<u32>,
        word: u32,
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        self.clear_buffer_memory(buffer, range, &[word], predicate)
    }

    fn clear_modern_buffer_pattern(
        &mut self,
        buffer: &crate::graphics::modern::BufferMemory,
        range: Range<u32>,
        pattern: &[u32],
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        self.clear_buffer_memory(buffer, range, pattern, predicate)
    }

    fn clear_modern_texture_pattern(
        &mut self,
        images: &[Image],
        pattern: &[u32],
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        self.clear_texture_words(images, pattern, predicate, &[])
    }

    fn clear_modern_texture_pattern_rects(
        &mut self,
        images: &[Image],
        pattern: &[u32],
        predicate: Option<&crate::graphics::modern::Predicate>,
        rects: &[Rect],
    ) -> Result<()> {
        self.clear_texture_words(images, pattern, predicate, rects)
    }

    fn supports_depth_plane_copy(&self) -> bool {
        self.limits.max_storage_buffers_per_shader_stage >= 2
    }

    fn copy_depth_plane(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
        image: &Image,
        layout: crate::graphics::BufferImageCopy,
        aspect: crate::graphics::modern::TextureAspect,
    ) -> Result<()> {
        self.transfer_depth_bytes(memory, image, layout, aspect)
    }

    fn copy_buffer_image(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
        image: &Image,
        layout: crate::graphics::BufferImageCopy,
    ) -> Result<()> {
        self.transfer_image_bytes(memory, image, layout)
    }

    fn copy_modern_buffer(
        &mut self,
        source: &crate::graphics::modern::BufferMemory,
        source_offset: u32,
        dest: &crate::graphics::modern::BufferMemory,
        dest_offset: u32,
        size: u32,
    ) -> Result<()> {
        self.copy_buffer_memory(source, source_offset, dest, dest_offset, size, None)
    }

    fn copy_modern_buffer_predicated(
        &mut self,
        source: &crate::graphics::modern::BufferMemory,
        source_offset: u32,
        dest: &crate::graphics::modern::BufferMemory,
        dest_offset: u32,
        size: u32,
        predicate: &crate::graphics::modern::Predicate,
    ) -> Result<()> {
        self.copy_buffer_memory(
            source,
            source_offset,
            dest,
            dest_offset,
            size,
            Some(predicate),
        )
    }

    fn copy_tile_buffers(
        &mut self,
        copies: &[crate::graphics::tiled::TileBufferCopy],
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        self.copy_backing_page_buffers(copies, predicate)
    }

    fn publish_buffer_range(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
        range: std::ops::Range<u32>,
        after: Option<crate::graphics::BlitCompletion>,
        publish: impl FnOnce(Result<&[u8]>) + 'static,
    ) -> Result<crate::graphics::BlitCompletion> {
        self.publish_buffer_bytes(memory, range, after, publish)
    }

    fn try_synchronize_modern_buffer(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
    ) -> Result<()> {
        self.poll_buffer_readback(memory)
    }

    async fn synchronize_modern_buffer(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
    ) -> Result<()> {
        self.read_buffer_memory(memory).await
    }

    fn preload_buffer(&mut self, data: &Rc<[u8]>) -> Result<()> {
        self.preload_program_buffer(data)
    }
    fn image_resident(&self, image: &Image) -> bool {
        if image.format() == PixelFormat::Index8 {
            return self.indexed.resident(image);
        }
        self.images
            .get(&image.id())
            .is_some_and(|r| r.revision.get() == image.revision())
            || self.program.sample_resident(image)
    }
    fn evict_buffer(&mut self, data: &Rc<[u8]>) -> Result<()> {
        self.flush()?;
        self.program.evict_buffer(data);
        Ok(())
    }
    fn buffer_resident(&self, data: &Rc<[u8]>) -> bool {
        self.program.buffer_resident(data)
    }

    fn modern_buffer_resident(&self, buffer: &crate::graphics::modern::BufferMemory) -> bool {
        self.has_buffer_memory(buffer)
    }
    fn timestamp_buffer(&mut self) -> Result<crate::graphics::modern::BufferMemory> {
        let resolved = self.resolve_timestamp()?;
        self.adopt_buffer_memory(resolved, 8)
    }

    fn predicate_scope(
        &mut self,
        source: &crate::graphics::modern::BufferMemory,
        offset: u32,
    ) -> Result<crate::graphics::modern::BufferMemory> {
        self.capture_predicate(source, offset)
    }

    fn timestamp_frequency(&self) -> Option<u64> {
        self.device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| (1e9 / f64::from(self.queue.get_timestamp_period())).round() as u64)
    }
    fn timestamp(&mut self) -> Result<crate::graphics::GpuTimestamp> {
        self.timestamp_marker()
    }

    fn present_image(&mut self, image: &Image) -> Result<()> {
        self.present(image)
    }

    fn present_display_image(
        &mut self,
        image: &Image,
        rotation: u32,
        gamma: Option<&Rc<[[u16; 256]; 3]>>,
    ) -> Result<()> {
        if rotation <= 1 && gamma.is_none() {
            self.present(image)
        } else {
            self.present_transformed(image, rotation, gamma)
        }
    }
    fn validate_flip_target(&self, alpha: u32) -> Result<()> {
        let output = self.outputs.current().ok_or(RenderError::Unsupported)?;
        if output.clock.is_none() {
            return Err(RenderError::Unsupported);
        }
        output.target.supported_alpha(alpha)
    }

    fn retains_flip_surface(&self) -> bool {
        true
    }

    fn present_flip_image(
        &mut self,
        image: &Image,
        metadata: crate::graphics::FlipPresentation<'_>,
    ) -> Result<Option<crate::graphics::BlitCompletion>> {
        self.queue_flip(image, metadata).map(Some)
    }
    fn video_support(&self) -> crate::graphics::VideoSupport {
        crate::graphics::VideoSupport {
            rgb: true,
            nv12: true,
            p010: true,
        }
    }
    fn process_video(&mut self, op: &crate::graphics::VideoProcess) -> Result<()> {
        op.validate(self.video_support())?;
        self.process_video_frame(op)
    }
    fn supports_decode_presentation(&self, ten_bit: bool) -> bool {
        self.outputs
            .current()
            .is_some_and(|output| output.clock.is_some())
            && (!ten_bit || video::supports_p010(self.device.features()))
    }
    fn present_decode_image(
        &mut self,
        metadata: crate::graphics::VideoPresentation<'_>,
    ) -> Result<Option<crate::graphics::BlitCompletion>> {
        self.queue_decode(metadata).map(Some)
    }
    fn with_present_window<T>(
        &mut self,
        window: u64,
        primary: u64,
        submit: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let previous = self.outputs.select(window, primary)?;
        let result = submit(self);
        self.outputs.selected = previous;
        result
    }
    fn present_copy_image(
        &mut self,
        image: &Image,
        source: Option<crate::graphics::SignedRect>,
        destination: Option<crate::graphics::SignedRect>,
        dirty: Option<&[crate::graphics::SignedRect]>,
        gamma: Option<&Rc<[[u16; 256]; 3]>>,
    ) -> Result<()> {
        self.present_copy(image, source, destination, dirty, gamma)
    }
    fn output_hidden(&self, window: u64, primary: u64) -> Option<crate::graphics::BlitCompletion> {
        self.outputs
            .for_window(window, primary)?
            .clock
            .as_ref()
            .map(refresh::Clock::hidden)
    }
    fn next_display_refresh(
        &mut self,
        periods: u8,
    ) -> Result<Option<crate::graphics::BlitCompletion>> {
        self.outputs
            .current()
            .and_then(|canvas| canvas.clock.as_ref())
            .ok_or(RenderError::Unsupported)?
            .next(periods)
            .map(Some)
    }
    fn present_gamma_image(&mut self, image: &Image, gamma: &Rc<[[u16; 256]; 3]>) -> Result<()> {
        if self
            .outputs
            .current()
            .and_then(|c| c.copy_front.as_ref())
            .is_some_and(|front| front.id() != image.id())
        {
            return self.present_copy(image, None, None, None, Some(gamma));
        }
        let rect = [0, 0, image.width() as i32, image.height() as i32];
        let layer = composite::Layer {
            image,
            palette: None,
            source: rect,
            destination: rect,
            source_key: None,
            destination_key: None,
        };
        let matrix = [[4096, 0, 0, 0], [0, 4096, 0, 0], [0, 0, 4096, 0]];
        if self.composite(&layer, &[], gamma, &matrix)? {
            Ok(())
        } else {
            Err(RenderError::Unsupported)
        }
    }
    fn try_synchronize_image(&mut self, image: &Image) -> Result<()> {
        self.poll_image_readback(image)
    }
    async fn synchronize_image(&mut self, image: &Image) -> Result<()> {
        self.readback(image).await
    }
    fn overlay(&mut self, frame: &crate::graphics::overlay::Overlay) -> Result<()> {
        self.encode_overlay(frame)
    }
    fn submit_pending(&mut self) -> Result<()> {
        self.flush()
    }
    fn annotate_commands(&mut self, annotation: &crate::graphics::CommandAnnotation) -> Result<()> {
        use crate::graphics::CommandAnnotation;

        self.flush_pending_draws()?;
        // Guest ranges can outlive a WebGPU encoder. Encode their endpoints as
        // timeline markers so every encoder finishes with a balanced group stack.
        let (kind, label, value) = match annotation {
            CommandAnnotation::Begin { label, value } => ("begin", label, value),
            CommandAnnotation::Marker { label, value } => ("marker", label, value),
            CommandAnnotation::End => {
                self.queue.record_annotation(&self.device, "D3D11 end");
                return Ok(());
            }
        };
        let label = label.replace("#d", &value.to_string());
        self.queue
            .record_annotation(&self.device, &format!("D3D11 {kind} {label} ({value})"));
        Ok(())
    }
    fn compact(&mut self) -> Result<()> {
        self.live()?;
        self.static_vertices.prune();
        self.prune_images()
    }
    fn trim_resources(&mut self) -> Result<()> {
        self.live()?;
        // Submitted commands retain their own GPU objects until queue retirement.
        self.vertex_stream = Default::default();
        self.index_stream = Default::default();
        self.prepared_slots = Default::default();
        self.modern.trim_uniform_bindings();
        self.modern.trim_buffer_target_scratch();
        self.prune_image_readbacks();
        self.prune_buffer_readbacks();
        self.compact()
    }
    fn write_depth_plane(
        &mut self,
        target: &Image,
        rect: Rect,
        stencil: bool,
        words: &[u32],
    ) -> Result<()> {
        if target.sample_count() != 1 {
            return Err(RenderError::Unsupported);
        }
        self.upload_depth_plane(target, rect, stencil, words)
    }
    fn copy_depth_field(&mut self, field: &Image, depth: &Image, rects: &[Rect]) -> Result<()> {
        if field.sample_count() != 1 || depth.sample_count() != 1 {
            return Err(RenderError::Unsupported);
        }
        Renderer::copy_depth_field(self, field, depth, rects)
    }
    fn supports_queue_completion(&self) -> bool {
        true
    }
    fn blit_completion(&mut self) -> Result<Option<crate::graphics::BlitCompletion>> {
        self.flush()?;
        Ok(Some(self.queue.checkpoint()))
    }
    async fn prepare_images(&mut self, images: &[Image]) -> Result<()> {
        self.prepare_surface_images(images).await
    }
    fn discard_offered_images(&mut self, images: &[Image]) -> Result<()> {
        self.live()?;
        self.flush()?;
        for image in images {
            self.indexed.evict(&self.queue, image.id());
            self.block_surfaces.evict(image.id());
            self.software.surfaces.remove(&image.id());
        }
        self.retire_images(|id, _| images.iter().any(|image| image.id() == *id));
        self.invalidate_image_bindings(|id| images.iter().all(|image| image.id() != id));
        Ok(())
    }

    async fn restore_offered_images(&mut self, images: &[Image]) -> Result<()> {
        self.prepare_offered_surfaces(images).await
    }

    fn discard_offered_buffer(
        &mut self,
        buffer: &crate::graphics::modern::BufferMemory,
        cursor: Option<&crate::graphics::modern::BufferMemory>,
    ) -> Result<()> {
        self.evict_offered_buffer(buffer, cursor)
    }

    async fn restore_offered_buffer(
        &mut self,
        buffer: &crate::graphics::modern::BufferMemory,
        cursor: Option<&crate::graphics::modern::BufferMemory>,
    ) -> Result<()> {
        self.prepare_offered_buffer(buffer, cursor).await
    }
    fn preload(&mut self, image: &Image) -> Result<()> {
        if image.format() == PixelFormat::Index8 {
            self.live()?;
            if image.leased() {
                return Err(RenderError::WouldBlock);
            }
            if image.width() > self.limits.max_texture_dimension_2d
                || image.height() > self.limits.max_texture_dimension_2d
            {
                return Err(RenderError::Unsupported);
            }
            self.indexed.prune(&self.queue);
            let reservation = self.reserve_upload(image)?;
            let bytes =
                self.indexed
                    .upload(&self.device, &self.queue, image, false, reservation)?;
            self.stats.texture_bytes_uploaded += bytes;
            self.stats.texture_uploads += u64::from(bytes != 0);
            return Ok(());
        }
        self.gpu(image).map(|_| ())
    }
    fn evict(&mut self, image: &Image) -> Result<()> {
        self.live()?;
        if !image.cpu_is_current() || image.leased() {
            return Err(RenderError::WouldBlock);
        }
        if image.sample_count() != 1 && image.revision() != 0 {
            return Err(RenderError::Unsupported);
        }
        self.indexed.evict(&self.queue, image.id());
        if self.images.contains_key(&image.id()) {
            self.flush()?;
            self.retire_images(|id, _| *id == image.id());
        } else {
            if self.pending_use(image.id()) {
                self.flush()?;
            }
            self.program.prune_views(|id| *id != image.id());
            self.modern.prune_textures(|id| id != image.id());
        }
        self.block_surfaces.evict(image.id());
        Ok(())
    }
    fn resolve_indexed(&mut self, indices: &Image, palette: &Image) -> Result<Image> {
        self.indexed_image(indices, palette)
    }
    fn blit_native(&mut self, blit: crate::graphics::NativeBlit<'_>) -> Result<()> {
        self.copy_native(blit)
    }
    fn blit_source_key(&mut self, blit: crate::graphics::SourceKeyBlit<'_>) -> Result<()> {
        self.copy_keyed(blit)
    }
    fn stretch_rect(
        &mut self,
        src: &Image,
        source: Rect,
        dst: &Image,
        target: Rect,
        linear: bool,
    ) -> Result<()> {
        if src.sample_count() != 1 || dst.sample_count() != 1 {
            return Err(RenderError::Unsupported);
        }
        self.scale_surface(src, source, dst, target, linear)
    }

    fn copy_display_image(
        &mut self,
        source: &Image,
        destination: &Image,
        rotation: u32,
    ) -> Result<()> {
        self.copy_display(source, destination, rotation)
    }
    fn resolve_color(&mut self, source: &Image, dest: &Image) -> Result<()> {
        Renderer::resolve_color(self, source, dest)
    }
    fn supports_resolve_region(&self, request: crate::graphics::modern::ResolveRegion<'_>) -> bool {
        let source = request.source;
        request.extent().is_some()
            && (software::format_supported(source.format())
                || source.sample_count() == 1 && matches!(source.format(), PixelFormat::Typed(_)))
    }
    fn resolve_region(
        &mut self,
        request: crate::graphics::modern::ResolveRegion<'_>,
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        use crate::graphics::modern::TextureAspect;
        match request.aspect {
            TextureAspect::Color => self.resolve_color_region(request, predicate),
            TextureAspect::Depth | TextureAspect::Stencil => {
                self.resolve_depth_region(request, predicate)
            }
        }
    }
    fn generate_mip(
        &mut self,
        source: &Image,
        adjacent: Option<(&Image, f32)>,
        dest: &Image,
    ) -> Result<()> {
        self.generate_mip_plane(source, adjacent, dest, None)
    }
    fn supports_flip_history_update(&self) -> bool {
        true
    }

    fn present_updated_flip_image(
        &mut self,
        history: &Image,
        update: crate::graphics::FlipUpdate<'_>,
        metadata: crate::graphics::FlipPresentation<'_>,
    ) -> Result<crate::graphics::BlitCompletion> {
        self.queue_updated_flip(history, update, metadata)
    }

    fn copy_image_regions(
        &mut self,
        destination: &Image,
        copies: &[crate::graphics::ImageCopy<'_>],
    ) -> Result<()> {
        self.copy_images_ordered(destination, copies.iter().copied())
    }

    fn copy_image_sequence<'a>(
        &mut self,
        destination: &Image,
        copies: impl Iterator<Item = crate::graphics::ImageCopy<'a>> + Clone,
    ) -> Result<()> {
        self.copy_images_ordered(destination, copies)
    }

    fn copy_rect(
        &mut self,
        source: &Image,
        region: Rect,
        dest: &Image,
        x: u32,
        y: u32,
    ) -> Result<()> {
        Renderer::copy_rect(self, source, region, dest, x, y)
    }
    #[inline(always)]
    fn draw(&mut self, draw: Draw<'_>) -> Result<()> {
        self.render_draw(&draw, VertexSource::Stream(None))
    }

    #[inline(always)]
    fn draw_prepared(&mut self, prepared: PreparedDraw<'_>) -> Result<()> {
        let (draw, id) = prepared.parts();
        self.render_draw(draw, VertexSource::Stream(Some(id)))
    }

    fn draw_static(
        &mut self,
        draw: Draw<'_>,
        storage: &Rc<[DrawVertex]>,
        first: u32,
    ) -> Result<()> {
        let start = first as usize;
        let end = start
            .checked_add(draw.vertices.len())
            .ok_or(RenderError::InvalidCall)?;
        if !draw.indices.is_empty()
            || !storage
                .get(start..end)
                .is_some_and(|slice| std::ptr::eq(slice, draw.vertices))
        {
            return Err(RenderError::InvalidCall);
        }
        self.render_draw(&draw, VertexSource::Static(storage, first))
    }

    fn supports_integer_target_clear(&self) -> bool {
        true
    }

    fn clear_integer_target(
        &mut self,
        target: &Image,
        value: [u32; 4],
        rects: &[Rect],
        predicate: Option<&crate::graphics::modern::Predicate>,
    ) -> Result<()> {
        if !matches!(target.format(), PixelFormat::Typed(t) if t.is_integer()) {
            return Err(RenderError::InvalidCall);
        }
        if let Some(ready) = predicate.and_then(crate::graphics::modern::Predicate::known_passes)
            && !ready?
        {
            return Ok(());
        }
        self.clear_with_shader(
            target,
            Some(predication::ClearColor::Integer(value)),
            None,
            None,
            rects,
            predicate,
        )
    }

    fn mutate_texture_predicated(
        &mut self,
        operation: crate::graphics::modern::TextureMutation<'_>,
        predicate: &crate::graphics::modern::Predicate,
    ) -> Result<()> {
        use crate::graphics::modern::TextureMutation;
        if let Some(ready) = predicate.known_passes()
            && !ready?
        {
            return Ok(());
        }
        match operation {
            TextureMutation::ClearColor(target, color, rects) => self.clear_with_shader(
                target,
                Some(predication::ClearColor::Float(color)),
                None,
                None,
                rects,
                Some(predicate),
            ),
            TextureMutation::ClearDepthStencil(target, depth, stencil, rects) => {
                self.clear_with_shader(target, None, depth, stencil, rects, Some(predicate))
            }
            TextureMutation::Copy {
                source,
                region,
                dest,
                origin,
            } => {
                if source.tiled_resource().is_some() || dest.tiled_resource().is_some() {
                    self.copy_tiled_image((source, region), (dest, origin), Some(predicate))
                } else {
                    self.copy_texture_predicated((source, region), (dest, origin), predicate)
                }
            }
            TextureMutation::GenerateMip {
                source,
                adjacent,
                dest,
            } => self.generate_mip_plane(source, adjacent, dest, Some(predicate)),
            TextureMutation::Resolve { source, dest } => {
                self.resolve_predicated(source, dest, predicate)
            }
        }
    }

    fn clear_depth_stencil(
        &mut self,
        depth: &Image,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        if !depth.format().attachment_depth()
            || stencil.is_some() && !depth.format().has_stencil()
            || z.is_some_and(|z| !(0.0..=1.0).contains(&z))
        {
            return Err(RenderError::InvalidCall);
        }
        if z.is_none() && stencil.is_none() {
            return Ok(());
        }
        if depth.tiled_resource().is_some() || self.uses_packed_samples(depth) {
            return self.clear_software_depth(depth, z, stencil, &[], None);
        }
        self.flush()?;
        let overwrite = z.is_some() && (stencil.is_some() || !depth.format().has_stencil());
        let resource = self.realize(depth, overwrite)?;
        let z = z.map(|z| depth::native_clear_value(depth.format(), z));
        let clear = |depth: f32| wgpu::Operations {
            load: wgpu::LoadOp::Clear(depth),
            store: wgpu::StoreOp::Store,
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Direct3D depth stencil clear"),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &resource.gpu.view,
                depth_ops: z.map(clear),
                stencil_ops: stencil.map(|stencil| wgpu::Operations {
                    load: wgpu::LoadOp::Clear(stencil.into()),
                    store: wgpu::StoreOp::Store,
                }),
            }),
            ..Default::default()
        }));
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        resource.revision.set(depth.mark_gpu_write());
        Ok(())
    }

    fn clear_depth_stencil_rects(
        &mut self,
        depth: &Image,
        z: Option<f32>,
        stencil: Option<u8>,
        rects: &[Rect],
    ) -> Result<()> {
        if rects.is_empty() {
            return self.clear_depth_stencil(depth, z, stencil);
        }
        self.clear_with_shader(depth, None, z, stencil, rects, None)
    }

    fn clear(&mut self, clear: Clear<'_>) -> Result<()> {
        let typed = match clear.target.format() {
            PixelFormat::Typed(format) => Some(format),
            _ => None,
        };
        if !typed.is_some_and(crate::graphics::TypedFormat::is_integer)
            && clear
                .color
                .is_some_and(|c| !c.into_iter().all(f32::is_finite))
            || clear.z.is_some_and(|z| !(0.0..=1.0).contains(&z))
            || clear.z.is_some() && clear.depth.is_none()
            || clear.stencil.is_some()
                && !clear
                    .depth
                    .is_some_and(|z| z.format() == PixelFormat::Z24S8)
            || clear.rects.iter().any(|r| {
                r.left > r.right
                    || r.top > r.bottom
                    || r.right > clear.target.width()
                    || r.bottom > clear.target.height()
            })
        {
            return Err(RenderError::InvalidCall);
        }
        if clear.color.is_none() && clear.z.is_none() && clear.stencil.is_none() {
            return Ok(());
        }
        if clear.target.tiled_resource().is_some()
            || self.uses_packed_samples(clear.target)
            || software::emulates_color(clear.target.format())
        {
            if clear.depth.is_some() {
                return Err(RenderError::Unsupported);
            }
            return self.clear_software_color(
                clear.target,
                predication::ClearColor::Float(clear.color.ok_or(RenderError::InvalidCall)?),
                clear.rects,
                None,
            );
        }
        if typed.is_some() {
            if clear.depth.is_some() {
                return Err(RenderError::Unsupported);
            }
            let mut values = clear.color.ok_or(RenderError::InvalidCall)?;
            if !clear.rects.is_empty() || typed == Some(crate::graphics::TypedFormat::Rgb10A2Uint) {
                return self.clear_with_shader(
                    clear.target,
                    Some(predication::ClearColor::Float(values)),
                    None,
                    None,
                    clear.rects,
                    None,
                );
            }
            if let Some(format) = typed
                && format.packed16_channels().is_some()
            {
                values = format.decode_packed16(format.encode_packed16(values));
            }
            self.flush()?;
            let resource = self.realize(clear.target, true)?;
            let sample = resource
                .gpu
                .texture
                .format()
                .sample_type(None, Some(self.device.features()));
            let [r, g, b, a] = values.map(|value| match sample {
                Some(wgpu::TextureSampleType::Uint) => {
                    crate::graphics::typed_format::integer_rtv_clear(value, false)
                }
                Some(wgpu::TextureSampleType::Sint) => {
                    crate::graphics::typed_format::integer_rtv_clear(value, true)
                }
                _ => f64::from(value),
            });
            let color = wgpu::Color { r, g, b, a };
            let mut encoder = self.device.create_command_encoder(&Default::default());
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(resource.color_attachment(Some(color)))],
                ..Default::default()
            }));
            self.queue.submit([encoder.finish()]);
            self.stats.batches += 1;
            self.stats.render_passes += 1;
            resource.revision.set(clear.target.mark_gpu_write());
            return Ok(());
        }
        if let Some(z) = clear.depth
            && z.format().is_depth()
            && z.width() >= clear.target.width()
            && z.height() >= clear.target.height()
            && (z.width() != clear.target.width() || z.height() != clear.target.height())
        {
            if !renderable(clear.target.format())
                || z.sample_count() != 1
                || clear.target.sample_count() != 1
            {
                return Err(RenderError::Unsupported);
            }
            if z.leased() || clear.target.leased() {
                return Err(RenderError::WouldBlock);
            }
            let rects = [full(clear.target)];
            if clear.color.is_some() {
                self.realize(clear.target, clear.rects.is_empty() || clear.rects == rects)?;
            }
            if clear.z.is_some() || clear.stencil.is_some() {
                self.gpu(z)?;
                if self
                    .program
                    .clear_surface
                    .as_ref()
                    .is_none_or(|s| s.width() != z.width() || s.height() != z.height())
                {
                    self.program.clear_surface = Some(
                        Image::gpu_surface(z.width(), z.height(), PixelFormat::Argb8888)
                            .map_err(|_| RenderError::OutOfMemory)?,
                    );
                }
                let scratch = self.program.clear_surface.as_ref().unwrap().clone();
                // Only the target's logical rectangle is cleared, including when the caller passed no rectangles.
                self.clear(Clear {
                    target: &scratch,
                    depth: Some(z),
                    rects: if clear.rects.is_empty() {
                        &rects
                    } else {
                        clear.rects
                    },
                    color: None,
                    z: clear.z,
                    stencil: clear.stencil,
                })?;
            }
            return self.clear(Clear {
                target: clear.target,
                depth: None,
                rects: clear.rects,
                color: clear.color,
                z: None,
                stencil: None,
            });
        }
        let color = clear.color.map(|mut c| {
            let green = image::green_bits(clear.target.format());
            if green != 0 {
                for (channel, levels) in
                    c[..3]
                        .iter_mut()
                        .zip([31., ((1u32 << green) - 1) as f32, 31.])
                {
                    *channel = (channel.clamp(0., 1.) * levels).round_ties_even() / levels;
                }
            }
            let mask = color_mask(clear.target).bits();
            for (channel, value) in c.iter_mut().enumerate() {
                if mask & (1 << channel) == 0 {
                    *value = f32::from(channel == 3);
                }
            }
            c
        });
        if clear.rects.is_empty() || clear.rects == [full(clear.target)] {
            if !self.commands.is_empty() {
                self.flush()?
            }
            self.attachments(clear.target, clear.depth, color.is_some())?;
            let batch = self.batch.as_mut().unwrap();
            if let Some(c) = color {
                batch.color_clear = Some(wgpu::Color {
                    r: c[0] as f64,
                    g: c[1] as f64,
                    b: c[2] as f64,
                    a: c[3] as f64,
                })
            }
            if let Some(z) = clear.z {
                batch.depth_clear = Some(z)
            }
            if let Some(s) = clear.stencil {
                batch.stencil_clear = Some(s.into())
            }
        } else {
            self.attachments(clear.target, clear.depth, false)?;
            let state = DrawState {
                cull: Cull::None,
                depth_write: clear.z.is_some(),
                ..Default::default()
            };
            let key = Key {
                state,
                depth: clear.depth.map(image::format).transpose()?,
                samples: clear.target.sample_count(),
                color_mask: if color.is_some() {
                    color_mask(clear.target)
                } else {
                    wgpu::ColorWrites::empty()
                },
                stages: Default::default(),
                packed_green_bits: image::green_bits(clear.target.format()),
                replace_stencil: clear.stencil.is_some(),
            };
            let vertices = [[-1., -1.], [-1., 3.], [3., -1.]].map(|[x, y]| DrawVertex {
                clip_position: [x, y, clear.z.unwrap_or(0.), 1.],
                color: color.unwrap_or([0.; 4]),
                specular_fog: [0., 0., 0., 1.],
                ..Default::default()
            });
            for &rect in clear
                .rects
                .iter()
                .filter(|r| r.left < r.right && r.top < r.bottom)
            {
                self.command(
                    key,
                    batch::Groups::Untextured([u32::MAX, 0, 0, 0]),
                    batch::Geometry::Stream(&vertices, &[], None),
                    rect,
                    u32::from(clear.stencil.unwrap_or(0)),
                )?;
            }
        }
        if color.is_some() {
            self.mark(clear.target)
        }
        if clear.z.is_some() || clear.stencil.is_some() {
            self.mark(clear.depth.unwrap())
        }
        Ok(())
    }
}

enum VertexSource<'a> {
    Stream(Option<PreparedGeometryId>),
    Static(&'a Rc<[DrawVertex]>, u32),
}

impl Renderer {
    fn render_draw(&mut self, draw: &Draw<'_>, source: VertexSource<'_>) -> Result<()> {
        if draw
            .stages
            .iter()
            .filter_map(|s| s.image)
            .any(|i| i.id() == draw.target.id() || i.format().is_depth())
        {
            return Err(RenderError::InvalidCall);
        }
        if draw.state.stencil.is_some()
            && draw.depth.is_none_or(|z| z.format() != PixelFormat::Z24S8)
        {
            return Err(RenderError::InvalidCall);
        }
        if draw.depth.is_none()
            && (draw.state.depth_write || draw.state.depth_test != Compare::Always)
        {
            return Err(RenderError::InvalidCall);
        }
        if draw
            .indices
            .iter()
            .any(|&i| i as usize >= draw.vertices.len())
        {
            return Err(RenderError::InvalidCall);
        }
        if draw.vertices.is_empty() {
            return Ok(());
        }
        let green_bits = image::green_bits(draw.target.format());
        let colors = [
            draw.texture_factor,
            draw.fog_color,
            draw.stages[0].border_color,
            draw.stages[1].border_color,
        ];
        let untextured = draw
            .stages
            .iter()
            .all(|s| s.image.is_none() && s.coverage.is_none())
            && draw.stages[0].bump.is_none();
        let groups = if untextured {
            batch::Groups::Untextured(colors)
        } else {
            batch::Groups::Bound([
                self.stage_group(draw.stages[0])?,
                self.stage_group(draw.stages[1])?,
                self.draw_constants(draw, colors)?,
            ])
        };
        self.attachments(draw.target, draw.depth, false)?;
        let key = Key {
            state: draw.state,
            depth: draw.depth.map(image::format).transpose()?,
            samples: draw.target.sample_count(),
            color_mask: color_mask(draw.target),
            stages: draw.stages.map(|s| s.program),
            packed_green_bits: green_bits,
            replace_stencil: false,
        };
        if key.packed_blend().is_some() {
            let groups = groups.resolve(self);
            self.packed_draw(draw, key, groups)?;
        } else {
            let geometry = match source {
                VertexSource::Stream(id) => {
                    batch::Geometry::Stream(draw.vertices, draw.indices, id)
                }
                VertexSource::Static(storage, first) => {
                    if let Some((buffer, uploaded)) = self.static_vertices.get(
                        &self.device,
                        &self.queue,
                        storage,
                        self.limits.max_buffer_size,
                    )? {
                        let length = u32::try_from(draw.vertices.len())
                            .map_err(|_| RenderError::InvalidCall)?;
                        let end = first.checked_add(length).ok_or(RenderError::InvalidCall)?;
                        self.stats.geometry_bytes_uploaded += uploaded;
                        batch::Geometry::Resident(buffer, first..end)
                    } else {
                        batch::Geometry::Stream(draw.vertices, draw.indices, None)
                    }
                }
            };
            self.command(
                key,
                groups,
                geometry,
                full(draw.target),
                u32::from(draw.stencil_reference),
            )?;
            if !untextured {
                for stage in draw.stages {
                    for image in [stage.image, stage.coverage].into_iter().flatten() {
                        self.sampled.insert(image.id());
                    }
                }
            }
        }
        self.mark(draw.target);
        if draw.state.depth_write || draw.state.stencil.is_some_and(|s| s.writes()) {
            self.mark(draw.depth.unwrap())
        }
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = self.flush();
        self.indexed.release_all(&self.queue);
        self.retire_images(|_, _| true);
    }
}
