mod depth;
mod encode;
mod occlusion;
mod pipeline;
mod program;
mod sampled;
mod timestamp;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use wasm_bindgen::{JsCast, JsValue};

use crate::graphics::{
    Buffer, Command, PixelData, PixelFormat, Rect, Texture, WeakBuffer, WeakTexture,
};

use self::occlusion::{OcclusionBatch, OcclusionRenderer};
use self::pipeline::Pipelines;
use self::program::{Programs, can_share_program_pass};

const MAX_PROGRAM_DRAWS_PER_PASS: usize = 128;

type BrowserResult<T> = Result<T, JsValue>;
pub type Readback = Pin<Box<dyn Future<Output = BrowserResult<PixelData>>>>;

struct CanvasTarget {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    canvas: Canvas,
}

enum Canvas {
    Html(web_sys::HtmlCanvasElement),
    Offscreen(web_sys::OffscreenCanvas),
}

impl Canvas {
    fn size(&self) -> [u32; 2] {
        match self {
            Self::Html(canvas) => [canvas.width(), canvas.height()],
            Self::Offscreen(canvas) => [canvas.width(), canvas.height()],
        }
    }

    fn create_surface(&self, instance: &wgpu::Instance) -> BrowserResult<wgpu::Surface<'static>> {
        let target = match self {
            Self::Html(canvas) => wgpu::SurfaceTarget::Canvas(canvas.clone()),
            Self::Offscreen(canvas) => wgpu::SurfaceTarget::OffscreenCanvas(canvas.clone()),
        };
        instance.create_surface(target).map_err(gpu_error)
    }
}

struct MipBacking {
    levels: Vec<(u64, u64)>,
    image: GpuImage,
}

struct GpuBacking {
    identity: WeakTexture,
    image: GpuImage,
    revision: u64,
}

#[derive(Clone)]
struct GpuImage {
    // A multisampled color attachment resolves into the ordinary view for sampling, copies and presentation.
    multisampled_color: Option<wgpu::TextureView>,
    multisampled_srgb: Option<wgpu::TextureView>,
    srgb_view: Option<wgpu::TextureView>,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    format: wgpu::TextureFormat,
}

impl GpuImage {
    fn new(
        device: &wgpu::Device,
        extent: wgpu::Extent3d,
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
        label: &'static str,
    ) -> Self {
        Self::with_samples(device, extent, format, 1, usage, label)
    }

    fn with_samples(
        device: &wgpu::Device,
        extent: wgpu::Extent3d,
        format: wgpu::TextureFormat,
        sample_count: u32,
        usage: wgpu::TextureUsages,
        label: &'static str,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: srgb_formats(format),
        });
        Self::from_texture(texture, format, None)
    }

    fn from_texture(
        texture: wgpu::Texture,
        format: wgpu::TextureFormat,
        dimension: Option<wgpu::TextureViewDimension>,
    ) -> Self {
        let descriptor = wgpu::TextureViewDescriptor {
            dimension,
            ..Default::default()
        };
        let view = texture.create_view(&descriptor);
        let srgb_view = srgb_formats(format).first().map(|format| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(*format),
                ..descriptor
            })
        });
        Self {
            srgb_view,
            multisampled_srgb: None,
            texture,
            view,
            format,
            multisampled_color: None,
        }
    }

    // GpuImage is a lightweight clone of the retained backing. Changing these views
    // only changes how this draw samples, blends and resolves the same texels.
    fn select_srgb(mut self) -> Self {
        if let Some(view) = self.srgb_view.take() {
            self.format = self.format.add_srgb_suffix();
            self.view = view;
            self.multisampled_color = self.multisampled_srgb.take();
        }
        self
    }

    fn resolve_bytes(&self) -> u64 {
        if self.multisampled_color.is_none() {
            return 0;
        }
        let bytes = self
            .format
            .block_copy_size(None)
            .expect("color attachment block size");
        u64::from(self.texture.width()) * u64::from(self.texture.height()) * u64::from(bytes)
    }

    fn color_attachment(
        &self,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPassColorAttachment<'_> {
        wgpu::RenderPassColorAttachment {
            view: self.multisampled_color.as_ref().unwrap_or(&self.view),
            depth_slice: None,
            resolve_target: self.multisampled_color.as_ref().map(|_| &self.view),
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        }
    }
}

type GammaLut = (std::sync::Weak<[[u16; 3]; 256]>, GpuImage);

pub struct WebGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    canvas: Option<CanvasTarget>,
    backings: HashMap<u64, GpuBacking>,
    buffers: HashMap<u64, (WeakBuffer, wgpu::Buffer)>,
    mip_backings: HashMap<u64, MipBacking>,
    plane_pipelines: depth::Planes,
    pub(crate) resolve_bytes: u64,
    pipelines: Pipelines,
    programs: Programs,
    occlusion: OcclusionRenderer,
    timestamp_arena: Option<timestamp::TimestampArena>,
    scratch: HashMap<ScratchKey, GpuImage>,
    default_texture: GpuImage,
    default_palette: GpuImage,
    gamma_luts: HashMap<usize, GammaLut>,
    lost: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ScratchPurpose {
    BlitSource,
    BlitDestination,
    Overlay,
    DrawFeedback,
    PackedBlend,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct ScratchKey {
    extent: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    purpose: ScratchPurpose,
}

impl Drop for WebGpu {
    fn drop(&mut self) {
        // A readback or guest wait holds the session until its promise finishes.
        // Release the browser device as soon as previously submitted draws have drained.
        if let Some(raw) = self.device.as_webgpu() {
            let device = raw.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let _ =
                    wasm_bindgen_futures::JsFuture::from(device.queue().on_submitted_work_done())
                        .await;
                device.destroy();
            });
        }
    }
}

impl WebGpu {
    pub async fn new(canvas: JsValue) -> BrowserResult<Self> {
        let canvas = if canvas.is_null() || canvas.is_undefined() {
            None
        } else if let Some(canvas) = canvas.dyn_ref::<web_sys::HtmlCanvasElement>() {
            Some(Canvas::Html(canvas.clone()))
        } else if let Some(canvas) = canvas.dyn_ref::<web_sys::OffscreenCanvas>() {
            Some(Canvas::Offscreen(canvas.clone()))
        } else {
            return Err(gpu_error("expected an html canvas or an offscreen canvas"));
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = canvas
            .as_ref()
            .map(|canvas| canvas.create_surface(&instance))
            .transpose()?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: surface.as_ref(),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(gpu_error)?;
        let adapter_limits = adapter.limits();
        let required_limits = wgpu::Limits {
            max_color_attachment_bytes_per_sample: adapter_limits
                .max_color_attachment_bytes_per_sample
                .min(34),
            ..wgpu::Limits::default().using_resolution(adapter_limits)
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("ringdx"),
                required_limits,
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                ..Default::default()
            })
            .await
            .map_err(gpu_error)?;
        let canvas = match (canvas, surface) {
            (Some(canvas), Some(surface)) => {
                let [width, height] = canvas.size();
                let max = device.limits().max_texture_dimension_2d;
                if width > max || height > max {
                    return Err(gpu_error("canvas exceeds the device extent limit"));
                }
                let mut config = surface
                    .get_default_config(&adapter, width.max(1), height.max(1))
                    .ok_or_else(|| {
                        gpu_error("the selected device cannot present to this canvas")
                    })?;
                let caps = surface.get_capabilities(&adapter);
                if caps.usages.contains(wgpu::TextureUsages::COPY_DST) {
                    config.usage |= wgpu::TextureUsages::COPY_DST;
                }
                if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
                    config.alpha_mode = wgpu::CompositeAlphaMode::Opaque;
                }
                surface.configure(&device, &config);
                Some(CanvasTarget {
                    surface,
                    config,
                    canvas,
                })
            }
            _ => None,
        };
        let lost = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&lost);
        device.set_device_lost_callback(move |_, _| signal.store(true, Ordering::Release));
        let error = Arc::new(Mutex::new(None));
        let uncaptured = Arc::clone(&error);
        let signal = Arc::clone(&lost);
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            let mut captured = uncaptured.lock().unwrap_or_else(|error| error.into_inner());
            captured.get_or_insert_with(|| error.to_string());
            signal.store(true, Ordering::Release);
        }));

        let default_texture = rgba_lookup(&device, 1, 1);
        write_rgba(&queue, &default_texture, &[255; 4], 1, 1);
        let default_palette = rgba_lookup(&device, 256, 1);
        let grayscale = default_colors();
        write_rgba(
            &queue,
            &default_palette,
            bytemuck::cast_slice(&grayscale),
            256,
            1,
        );
        let pipelines = Pipelines::new(&device);
        Ok(Self {
            device,
            queue,
            canvas,
            backings: HashMap::new(),
            buffers: HashMap::new(),
            mip_backings: HashMap::new(),
            pipelines,
            programs: Programs::default(),
            plane_pipelines: depth::Planes::default(),
            resolve_bytes: 0,
            occlusion: OcclusionRenderer::default(),
            timestamp_arena: None,
            scratch: HashMap::new(),
            default_texture,
            default_palette,
            gamma_luts: HashMap::new(),
            lost,
            error,
        })
    }

    pub fn max_extent(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub fn timestamp_frequency(&self) -> Option<u64> {
        self.device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| {
                (1_000_000_000.0 / f64::from(self.queue.get_timestamp_period())).round() as u64
            })
    }

    pub fn occlusion_color_targets(&self) -> u32 {
        // RGBA8 targets use 8 bytes/sample of the WebGPU attachment budget. The
        // R16Float counting target adds 2 bytes/sample, independently of the MRT count.
        (self.device.limits().max_color_attachment_bytes_per_sample - 2) / 8
    }

    pub fn program_builds(&self) -> (u64, u64) {
        self.programs.builds()
    }

    pub fn can_present(&self) -> bool {
        let max = self.max_extent();
        self.canvas.as_ref().is_none_or(|target| {
            let [width, height] = target.canvas.size();
            width == 0 || height == 0 || (width <= max && height <= max)
        })
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    pub fn on_completed(&self, callback: impl FnOnce() + Send + 'static) {
        self.queue.on_submitted_work_done(callback);
    }

    pub fn submit(&mut self, commands: Vec<Command>) -> BrowserResult<()> {
        if self.is_lost() {
            return Err(self.device_error());
        }
        if commands.is_empty() {
            return Ok(());
        }
        self.backings
            .retain(|_, backing| backing.identity.upgrade().is_some());
        self.buffers.retain(|_, (identity, _)| identity.is_live());
        self.gamma_luts
            .retain(|_, (curve, _)| curve.strong_count() != 0);
        self.programs.collect();
        self.mip_backings
            .retain(|id, _| self.backings.contains_key(id));
        let mut encoder: Option<wgpu::CommandEncoder> = None;
        let mut occlusion: Option<OcclusionBatch> = None;
        let mut query_readbacks = Vec::new();
        let mut timestamps: Option<timestamp::TimestampBatch> = None;
        let mut timestamp_readbacks = Vec::new();
        let mut wrote = false;
        let mut commands = commands.into_iter().peekable();
        while let Some(command) = commands.next() {
            match command {
                Command::Upload {
                    texture,
                    rect,
                    pixels,
                } => {
                    self.finish(&mut encoder);
                    self.upload(&texture, rect, &pixels)?;
                    self.mark_written(&texture);
                    wrote = true;
                }
                Command::UploadBuffer {
                    buffer,
                    offset,
                    bytes,
                } => {
                    self.finish(&mut encoder);
                    let backing = self.buffer(&buffer);
                    self.queue.write_buffer(&backing, u64::from(offset), &bytes);
                    wrote = true;
                }
                Command::CopyDepthStencil { source, target } => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    let src = self.image(&source);
                    let dst = self.image(&target);
                    encoder.copy_texture_to_texture(
                        src.texture.as_image_copy(),
                        dst.texture.as_image_copy(),
                        src.texture.size(),
                    );
                    self.mark_written(&target);
                }
                Command::DepthUpload {
                    target,
                    rect,
                    stencil,
                    values,
                } => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    self.write_plane(encoder, &target, rect, stencil, &values);
                    self.mark_written(&target);
                }
                Command::Fence => {}
                Command::Timestamp(token) => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    if timestamps
                        .as_ref()
                        .is_some_and(timestamp::TimestampBatch::full)
                    {
                        timestamp_readbacks
                            .push(timestamps.take().unwrap().resolve(&self.device, encoder));
                    }
                    timestamps
                        .get_or_insert_with(|| {
                            self.timestamp_arena
                                .get_or_insert_with(|| timestamp::TimestampArena::new(&self.device))
                                .batch()
                        })
                        .record(encoder, token);
                }
                Command::Blit(blit) => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    self.blit(encoder, &blit, None)?;
                    self.mark_written(&blit.target);
                }
                Command::Scale(scale) => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    self.scale(encoder, &scale);
                    self.mark_written(&scale.target);
                }
                Command::Clear(clear) => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    self.clear(encoder, &clear)?;
                    if let Some(texture) = &clear.target {
                        self.mark_written(texture);
                    }
                }
                Command::Draw(draw) => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    self.draw(encoder, &draw)?;
                    self.mark_written(&draw.target);
                }
                Command::ProgramDraw(draw) => {
                    let encoder = encoder.get_or_insert_with(|| self.encoder());
                    if !draw.occlusion.is_empty() {
                        if occlusion.as_ref().is_some_and(OcclusionBatch::full) {
                            query_readbacks
                                .push(occlusion.take().unwrap().encode(&self.device, encoder));
                        }
                        let batch =
                            occlusion.get_or_insert_with(|| OcclusionBatch::new(&self.device));
                        let attachment = draw
                            .targets
                            .first()
                            .and_then(Option::as_ref)
                            .or(draw.depth.as_ref())
                            .ok_or_else(|| gpu_error("counted draw has no target"))?;
                        let extent = attachment.desc();
                        let query = self.occlusion.draw(
                            &self.device,
                            batch,
                            [extent.width, extent.height],
                            attachment.sample_count(),
                            draw.occlusion.clone(),
                        );
                        self.draw_program(encoder, &draw, Some(&query))?;
                    } else if matches!(commands.peek(), Some(Command::ProgramDraw(next)) if can_share_program_pass(&draw, next))
                    {
                        let mut draws = Vec::with_capacity(MAX_PROGRAM_DRAWS_PER_PASS);
                        draws.push(draw);
                        while draws.len() < MAX_PROGRAM_DRAWS_PER_PASS
                            && matches!(commands.peek(), Some(Command::ProgramDraw(next)) if can_share_program_pass(&draws[0], next))
                        {
                            let Some(Command::ProgramDraw(next)) = commands.next() else {
                                unreachable!("a compatible draw was already inspected")
                            };
                            draws.push(next);
                        }
                        self.draw_program_batch(encoder, &draws)?;
                        if draws
                            .iter()
                            .any(|draw| draw.state.color_write_mask & 15 != 0)
                        {
                            self.mark_program_targets(&draws[0]);
                        }
                        continue;
                    } else {
                        self.draw_program(encoder, &draw, None)?;
                    }
                    if draw.state.color_write_mask & 15 != 0 {
                        self.mark_program_targets(&draw);
                    }
                }
                Command::Present(present) => {
                    let frame = self
                        .encode_present(encoder.get_or_insert_with(|| self.encoder()), &present)?;
                    if let Some(frame) = frame {
                        self.finish(&mut encoder);
                        self.queue.present(frame);
                        wrote = false;
                    }
                }
                Command::Preload(texture) => {
                    self.image(&texture);
                }
                Command::EvictManaged => {
                    self.scratch.clear();
                    self.mip_backings.clear();
                }
            }
        }
        if let Some(batch) = timestamps {
            timestamp_readbacks
                .push(batch.resolve(&self.device, encoder.get_or_insert_with(|| self.encoder())));
        }
        if let Some(batch) = occlusion {
            query_readbacks
                .push(batch.encode(&self.device, encoder.get_or_insert_with(|| self.encoder())));
        }
        if encoder.is_some() {
            self.finish(&mut encoder);
        } else if wrote {
            self.queue.submit([]);
        }
        for readback in timestamp_readbacks {
            readback.publish();
        }
        for readback in query_readbacks {
            readback.publish();
        }
        Ok(())
    }

    pub fn begin_readback(&mut self, texture: &Texture) -> BrowserResult<Readback> {
        if self.is_lost() {
            return Err(self.device_error());
        }
        let desc = texture.desc();
        let mut encoder = self.encoder();
        let image = if desc.format.is_depth() {
            if texture.sample_count() > 1 {
                return Err(gpu_error(
                    "multisample depth readback requires an explicit resolve",
                ));
            }
            self.read_planes(&mut encoder, texture)
        } else {
            self.image(texture)
        };
        let rgba_pitch = (desc.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ringdx explicit readback"),
            size: u64::from(rgba_pitch) * u64::from(desc.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            image.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(rgba_pitch),
                    rows_per_image: Some(desc.height),
                },
            },
            extent(desc.width, desc.height),
        );
        self.queue.submit([encoder.finish()]);

        let mapping = begin_mapping(&buffer);
        let lost = Arc::clone(&self.lost);
        Ok(Box::pin(async move {
            mapping.await?;
            if lost.load(Ordering::Acquire) {
                return Err(gpu_error("the WebGPU device was lost"));
            }
            let view = buffer.slice(..).get_mapped_range().map_err(gpu_error)?;
            let data = encode::pack_pixels(desc, image.format, &view, rgba_pitch);
            drop(view);
            buffer.unmap();
            data
        }))
    }

    fn device_error(&self) -> JsValue {
        let error = self.error.lock().unwrap_or_else(|error| error.into_inner());
        gpu_error(error.as_deref().unwrap_or("the WebGPU device was lost"))
    }

    fn encoder(&self) -> wgpu::CommandEncoder {
        self.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ringdx ordered graphics commands"),
            })
    }

    fn finish(&self, encoder: &mut Option<wgpu::CommandEncoder>) {
        if let Some(encoder) = encoder.take() {
            self.queue.submit([encoder.finish()]);
        }
    }

    fn image(&mut self, texture: &Texture) -> GpuImage {
        self.backings
            .entry(texture.id())
            .or_insert_with(|| {
                let desc = texture.desc();
                let usage = color_usage();
                GpuBacking {
                    identity: texture.weak(),
                    revision: 0,
                    image: {
                        let size = extent(desc.width, desc.height);
                        let format = native_format(desc.format);
                        let samples = texture.sample_count();
                        if samples > 1 && desc.format.is_depth() {
                            GpuImage::with_samples(
                                &self.device,
                                size,
                                format,
                                samples,
                                usage,
                                "ringdx multisample depth",
                            )
                        } else {
                            let mut image = GpuImage::new(
                                &self.device,
                                size,
                                format,
                                usage,
                                "ringdx shared backing",
                            );
                            if samples > 1 {
                                let multisampled = GpuImage::with_samples(
                                    &self.device,
                                    size,
                                    format,
                                    samples,
                                    wgpu::TextureUsages::RENDER_ATTACHMENT,
                                    "ringdx multisample color",
                                );
                                image.multisampled_color = Some(multisampled.view);
                                image.multisampled_srgb = multisampled.srgb_view;
                            }
                            image
                        }
                    },
                }
            })
            .image
            .clone()
    }

    fn buffer(&mut self, buffer: &Buffer) -> wgpu::Buffer {
        self.buffers
            .entry(buffer.id())
            .or_insert_with(|| {
                let backing = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("ringdx resident buffer"),
                    size: u64::from(buffer.allocated_size()),
                    usage: wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::VERTEX
                        | wgpu::BufferUsages::INDEX,
                    mapped_at_creation: false,
                });
                (buffer.weak(), backing)
            })
            .1
            .clone()
    }

    fn mark_program_targets(&mut self, draw: &crate::graphics::ProgramDraw) {
        for target in draw.targets.iter().flatten() {
            self.mark_written(target);
        }
    }

    fn mark_written(&mut self, texture: &Texture) {
        if let Some(backing) = self.backings.get_mut(&texture.id()) {
            backing.revision = backing.revision.wrapping_add(1);
        }
    }

    fn snapshot(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        source: &GpuImage,
        purpose: ScratchPurpose,
    ) -> GpuImage {
        let copy = self.scratch_image(source, purpose);
        encoder.copy_texture_to_texture(
            source.texture.as_image_copy(),
            copy.texture.as_image_copy(),
            source.texture.size(),
        );
        copy
    }

    fn scratch_image(&mut self, source: &GpuImage, purpose: ScratchPurpose) -> GpuImage {
        let extent = source.texture.size();
        let key = ScratchKey {
            extent,
            format: source.format,
            purpose,
        };
        if !self.scratch.contains_key(&key) {
            self.scratch
                .retain(|previous, _| previous.purpose != purpose);
        }
        self.scratch
            .entry(key)
            .or_insert_with(|| {
                GpuImage::new(
                    &self.device,
                    extent,
                    source.format,
                    color_usage(),
                    "ringdx backing snapshot",
                )
            })
            .clone()
    }
}

fn begin_mapping(buffer: &wgpu::Buffer) -> impl Future<Output = BrowserResult<()>> + use<> {
    let mapping = Arc::new(Mutex::new(Mapping::default()));
    let completion = Arc::clone(&mapping);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let waker = {
                let mut completion = completion.lock().unwrap_or_else(|error| error.into_inner());
                completion.result = Some(result);
                completion.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    std::future::poll_fn(move |cx| {
        let mut mapping = mapping.lock().unwrap_or_else(|error| error.into_inner());
        match mapping.result.take() {
            Some(result) => Poll::Ready(result.map_err(gpu_error)),
            None => {
                mapping.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    })
}

#[derive(Default)]
struct Mapping {
    result: Option<Result<(), wgpu::BufferAsyncError>>,
    waker: Option<Waker>,
}

fn gpu_error(message: impl std::fmt::Display) -> JsValue {
    js_sys::Error::new(&message.to_string()).into()
}

fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

fn srgb_formats(format: wgpu::TextureFormat) -> &'static [wgpu::TextureFormat] {
    use wgpu::TextureFormat::*;
    match format {
        Rgba8Unorm => &[Rgba8UnormSrgb],
        Bgra8Unorm => &[Bgra8UnormSrgb],
        _ => &[],
    }
}
fn native_format(format: PixelFormat) -> wgpu::TextureFormat {
    match format {
        PixelFormat::Xrgb8888 | PixelFormat::Argb8888 => wgpu::TextureFormat::Bgra8Unorm,
        PixelFormat::Depth16 => wgpu::TextureFormat::Depth16Unorm,
        PixelFormat::Depth24Stencil8 => wgpu::TextureFormat::Depth24PlusStencil8,
        PixelFormat::Depth32 => wgpu::TextureFormat::Depth32Float,
        _ => wgpu::TextureFormat::Rgba8Unorm,
    }
}

fn color_usage() -> wgpu::TextureUsages {
    wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST
        | wgpu::TextureUsages::TEXTURE_BINDING
}

fn rgba_lookup(device: &wgpu::Device, width: u32, height: u32) -> GpuImage {
    GpuImage::new(
        device,
        extent(width, height),
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        "ringdx lookup",
    )
}

fn write_rgba(queue: &wgpu::Queue, image: &GpuImage, bytes: &[u8], width: u32, height: u32) {
    queue.write_texture(
        image.texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        extent(width, height),
    );
}

fn default_colors() -> [[u8; 4]; 256] {
    std::array::from_fn(|index| [index as u8, index as u8, index as u8, 255])
}

fn format_code(format: PixelFormat) -> u32 {
    match format {
        PixelFormat::Indexed8 => 0,
        PixelFormat::Rgb555 => 1,
        PixelFormat::Rgb565 => 2,
        PixelFormat::Bgr24 => 3,
        PixelFormat::Xrgb8888 => 4,
        PixelFormat::Argb8888 => 5,
        PixelFormat::Rgba8888 => 6,
        PixelFormat::Argb1555 => 7,
        PixelFormat::Argb4444 => 8,
        PixelFormat::A1 => 9,
        PixelFormat::Depth16
        | PixelFormat::Depth24Stencil8
        | PixelFormat::Depth32
        | PixelFormat::Depth16Lockable
        | PixelFormat::Depth32Lockable
        | PixelFormat::Depth32FloatLockable
        | PixelFormat::Stencil8Lockable => 0,
    }
}

fn argb(color: u32) -> [f32; 4] {
    [16, 8, 0, 24].map(|shift| ((color >> shift) & 255) as f32 / 255.0)
}

fn rect_origin(rect: Rect) -> wgpu::Origin3d {
    wgpu::Origin3d {
        x: rect.left as u32,
        y: rect.top as u32,
        z: 0,
    }
}
