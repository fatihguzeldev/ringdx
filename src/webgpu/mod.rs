mod canvas;
mod copy;
mod depth;
mod image;
mod indexed;
mod pipeline;

use crate::graphics::{
    Clear, Compare, Cull, Draw, DrawState, DrawVertex, Image, PixelFormat, Rect, RenderError,
    Renderer as Render, SamplerState, TextureStage, WeakImage,
};
use image::{COLOR, GpuImage};
use pipeline::{Key, Shaders};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

type Result<T> = std::result::Result<T, RenderError>;

struct Resident {
    reservation: Option<crate::graphics::VideoReservation>,
    owner: WeakImage,
    gpu: GpuImage,
    revision: u64,
}
struct Canvas {
    html: web_sys::HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
}
struct Batch {
    target: u64,
    depth_id: Option<u64>,
    color: GpuImage,
    depth: Option<GpuImage>,
    color_clear: Option<wgpu::Color>,
    depth_clear: Option<f32>,
    stencil_clear: Option<u32>,
}
struct Command {
    pipeline: wgpu::RenderPipeline,
    groups: [wgpu::BindGroup; 3],
    vertices: Range<u32>,
    indices: Range<u32>,
    scissor: Rect,
    stencil: u32,
}
#[derive(Default)]
struct Stream<T> {
    buffer: Option<wgpu::Buffer>,
    // The last submitted bytes still occupy this GPU buffer. Rotate CPU scratch
    // storage after encoding, so checking them never requires a second copy.
    previous: Vec<T>,
}
impl<T: bytemuck::Pod> Stream<T> {
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        values: &[T],
        usage: wgpu::BufferUsages,
    ) -> u64 {
        let data: &[u8] = bytemuck::cast_slice(values);
        if data.is_empty() || data == bytemuck::cast_slice(&self.previous) {
            return 0;
        }
        let len = data.len() as u64;
        if self.buffer.as_ref().is_none_or(|buf| buf.size() < len) {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("geometry stream"),
                size: len.next_power_of_two().min(device.limits().max_buffer_size),
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        queue.write_buffer(self.buffer.as_ref().unwrap(), 0, data);
        len
    }
    fn recycle(&mut self, values: &mut Vec<T>) {
        if !values.is_empty() {
            std::mem::swap(&mut self.previous, values);
            values.clear();
        }
    }
}
/// The counters count actual queue submissions and render passes issued for draw batches.
#[derive(Clone, Copy, Default)]
pub struct Statistics {
    pub batches: u64,
    pub draws: u64,
    pub texture_uploads: u64,
    pub readbacks: u64,
    pub geometry_bytes_uploaded: u64,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    fault: Arc<AtomicU8>,
    canvas: Option<Canvas>,
    shaders: Shaders,
    white: wgpu::BindGroup,
    sampler_groups: HashMap<(u64, SamplerState), wgpu::BindGroup>,
    samplers: HashMap<SamplerState, wgpu::Sampler>,
    colors: HashMap<(u32, u32), wgpu::BindGroup>,
    images: HashMap<u64, Resident>,
    pipelines: HashMap<Key, wgpu::RenderPipeline>,
    indexed: indexed::Cache,
    batch: Option<Batch>,
    commands: Vec<Command>,
    sampled: HashSet<u64>,
    vertices: Vec<DrawVertex>,
    indices: Vec<u32>,
    depth_transfer: std::cell::OnceCell<depth::Transfer>,
    vertex_stream: Stream<DrawVertex>,
    index_stream: Stream<u32>,
    stats: Statistics,
}

impl Renderer {
    pub async fn new(canvas: Option<web_sys::HtmlCanvasElement>) -> Result<Self> {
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
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("ringdx"),
                ..Default::default()
            })
            .await
            .map_err(|_| RenderError::Unsupported)?;
        let fault = Arc::new(AtomicU8::new(0));
        let loss = fault.clone();
        device.set_device_lost_callback(move |_, _| loss.store(3, Ordering::Release));
        let error = fault.clone();
        device.on_uncaptured_error(Arc::new(move |failure| {
            let code = match failure {
                wgpu::Error::OutOfMemory { .. } => 2,
                wgpu::Error::Validation { .. } => 1,
                wgpu::Error::Internal { .. } => 3,
            };
            error.fetch_max(code, Ordering::Release);
        }));
        let shaders = Shaders::new(&device);
        let white = GpuImage::new(&device, &shaders, 1, 1, COLOR);
        image::write(&queue, white.texture.as_image_copy(), &[255; 4], 4, 1, 1);
        let canvas = if let (Some(html), Some(surface)) = (canvas, surface) {
            let limit = device.limits().max_texture_dimension_2d;
            if html.width() > limit || html.height() > limit {
                return Err(RenderError::InvalidCall);
            }
            let config = surface
                .get_default_config(&adapter, html.width().max(1), html.height().max(1))
                .ok_or(RenderError::Unsupported)?;
            surface.configure(&device, &config);
            let pipeline = shaders.pipeline(&device, config.format, None);
            Some(Canvas {
                html,
                surface,
                config,
                pipeline,
            })
        } else {
            None
        };
        Ok(Self {
            indexed: Default::default(),
            device,
            queue,
            fault,
            canvas,
            shaders,
            white: white.sampled.unwrap(),
            sampler_groups: Default::default(),
            samplers: Default::default(),
            colors: Default::default(),
            images: HashMap::new(),
            pipelines: HashMap::new(),
            batch: None,
            commands: Vec::new(),
            sampled: HashSet::new(),
            vertices: Vec::new(),
            indices: Vec::new(),
            depth_transfer: Default::default(),
            vertex_stream: Stream::default(),
            index_stream: Stream::default(),
            stats: Statistics::default(),
        })
    }

    // Call after submitting any pending use of these backings. Delay the release
    // of logical video memory until the queue has retired its references.
    fn retire_images(&mut self, mut remove: impl FnMut(&u64, &Resident) -> bool) {
        let mut reservations = Vec::new();
        self.images.retain(|id, record| {
            if !remove(id, record) {
                return true;
            }
            if let Some(reservation) = record.reservation.take() {
                reservations.push(reservation);
            }
            false
        });
        self.sampler_groups
            .retain(|(id, _), _| self.images.contains_key(id));
        if !reservations.is_empty() {
            self.queue
                .on_submitted_work_done(move || drop(reservations));
        }
    }

    pub fn statistics(&self) -> Statistics {
        self.stats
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
        self.batch
            .as_ref()
            .is_some_and(|b| b.target == id || b.depth_id == Some(id))
            || self.sampled.contains(&id)
    }
    fn prune_images(&mut self) -> Result<()> {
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
        self.live()?;
        if img.leased() {
            return Err(RenderError::WouldBlock);
        }
        if let Some(record) = self.images.get(&img.id())
            && record.revision == img.revision()
        {
            return Ok(record.gpu.clone());
        }
        if !img.cpu_is_current() {
            return Err(RenderError::WouldBlock);
        }
        let limit = self.device.limits().max_texture_dimension_2d;
        if img.width() > limit || img.height() > limit {
            return Err(RenderError::Unsupported);
        }
        let format = image::format(img)?;
        // A queue upload must follow all previously recorded consumers of the old bytes.
        if self.images.contains_key(&img.id()) {
            if self.pending_use(img.id()) {
                self.flush()?;
            }
        } else {
            self.prune_images()?;
        }
        let reservation = img
            .reserve_video_memory()
            .map_err(|_| RenderError::OutOfMemory)?;
        let gpu = self
            .images
            .get(&img.id())
            .map(|r| r.gpu.clone())
            .unwrap_or_else(|| {
                GpuImage::new(
                    &self.device,
                    &self.shaders,
                    img.width(),
                    img.height(),
                    format,
                )
            });
        image::upload(&self.device, &self.queue, img, &gpu, &self.depth_transfer)?;
        self.images.insert(
            img.id(),
            Resident {
                reservation,
                owner: img.downgrade(),
                gpu: gpu.clone(),
                revision: img.revision(),
            },
        );
        self.stats.texture_uploads += 1;
        Ok(gpu)
    }

    fn attachments(&mut self, target: &Image, depth: Option<&Image>) -> Result<()> {
        if !matches!(
            target.format(),
            PixelFormat::Rgb555
                | PixelFormat::Rgb565
                | PixelFormat::Bgr24
                | PixelFormat::Xrgb8888
                | PixelFormat::Argb8888
        ) {
            return Err(RenderError::Unsupported);
        }
        if depth.is_some_and(|z| {
            !z.format().is_depth() || z.width() != target.width() || z.height() != target.height()
        }) {
            return Err(RenderError::InvalidCall);
        }
        let color = self.gpu(target)?;
        let gpu_depth = depth.map(|z| self.gpu(z)).transpose()?;
        let depth_id = depth.map(Image::id);
        if self
            .batch
            .as_ref()
            .is_some_and(|b| b.target == target.id() && b.depth_id == depth_id)
        {
            return Ok(());
        }
        self.flush()?;
        self.batch = Some(Batch {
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

    fn mark(&mut self, img: &Image) {
        self.images.get_mut(&img.id()).unwrap().revision = img.mark_gpu_write();
    }
    fn stage_group(&mut self, stage: TextureStage<'_>) -> Result<wgpu::BindGroup> {
        let Some(img) = stage.image else {
            return Ok(self.white.clone());
        };
        let gpu = self.gpu(img)?;
        if stage.sampler == SamplerState::default() {
            return gpu.sampled.ok_or(RenderError::Unsupported);
        }
        let sampler = self
            .samplers
            .entry(stage.sampler)
            .or_insert_with(|| Shaders::sampler(&self.device, stage.sampler));
        Ok(self
            .sampler_groups
            .entry((img.id(), stage.sampler))
            .or_insert_with(|| self.shaders.bind_texture(&self.device, &gpu.view, sampler))
            .clone())
    }
    fn colors(&mut self, factor: u32, fog: u32) -> wgpu::BindGroup {
        if self.colors.len() >= 128 && !self.colors.contains_key(&(factor, fog)) {
            self.colors.clear();
        }
        self.colors
            .entry((factor, fog))
            .or_insert_with(|| self.shaders.colors(&self.device, factor, fog))
            .clone()
    }
    fn command(
        &mut self,
        key: Key,
        groups: [wgpu::BindGroup; 3],
        vertices: &[DrawVertex],
        indices: &[u32],
        scissor: Rect,
        stencil: u32,
    ) -> Result<()> {
        let start = u32::try_from(self.vertices.len()).map_err(|_| RenderError::OutOfMemory)?;
        let end = start
            .checked_add(u32::try_from(vertices.len()).map_err(|_| RenderError::OutOfMemory)?)
            .ok_or(RenderError::OutOfMemory)?;
        let first = u32::try_from(self.indices.len()).map_err(|_| RenderError::OutOfMemory)?;
        let last = first
            .checked_add(u32::try_from(indices.len()).map_err(|_| RenderError::OutOfMemory)?)
            .ok_or(RenderError::OutOfMemory)?;
        let max = self.device.limits().max_buffer_size;
        if end > i32::MAX as u32
            || u64::from(end) * size_of::<DrawVertex>() as u64 > max
            || u64::from(last) * 4 > max
        {
            return Err(RenderError::OutOfMemory);
        }
        self.vertices
            .try_reserve(vertices.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        self.indices
            .try_reserve(indices.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        self.commands
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let pipeline = self
            .pipelines
            .entry(key)
            .or_insert_with(|| self.shaders.pipeline(&self.device, COLOR, Some(key)))
            .clone();
        self.vertices.extend_from_slice(vertices);
        self.indices.extend_from_slice(indices);
        self.commands.push(Command {
            pipeline,
            groups,
            vertices: start..end,
            indices: first..last,
            scissor,
            stencil,
        });
        Ok(())
    }

    pub fn flush(&mut self) -> Result<()> {
        self.live()?;
        let Some(batch) = self.batch.take() else {
            return Ok(());
        };
        self.stats.geometry_bytes_uploaded += self.vertex_stream.upload(
            &self.device,
            &self.queue,
            &self.vertices,
            wgpu::BufferUsages::VERTEX,
        );
        self.stats.geometry_bytes_uploaded += self.index_stream.upload(
            &self.device,
            &self.queue,
            &self.indices,
            wgpu::BufferUsages::INDEX,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let colors = [Some(attachment(&batch.color.view, batch.color_clear))];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("legacy draws"),
                color_attachments: &colors,
                depth_stencil_attachment: batch.depth.as_ref().map(|z| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view: &z.view,
                        depth_ops: Some(ops(batch.depth_clear)),
                        stencil_ops: z
                            .texture
                            .format()
                            .has_stencil_aspect()
                            .then(|| ops(batch.stencil_clear)),
                    }
                }),
                ..Default::default()
            });
            if !self.vertices.is_empty() {
                pass.set_vertex_buffer(0, self.vertex_stream.buffer.as_ref().unwrap().slice(..))
            }
            if !self.indices.is_empty() {
                pass.set_index_buffer(
                    self.index_stream.buffer.as_ref().unwrap().slice(..),
                    wgpu::IndexFormat::Uint32,
                )
            }
            let mut last_pipeline = None;
            let mut last_groups = [None, None, None];
            let mut last_scissor = None;
            for cmd in &self.commands {
                if last_pipeline != Some(&cmd.pipeline) {
                    pass.set_pipeline(&cmd.pipeline);
                    last_pipeline = Some(&cmd.pipeline)
                }
                for (i, (group, last)) in cmd.groups.iter().zip(last_groups.iter_mut()).enumerate()
                {
                    if *last != Some(group) {
                        pass.set_bind_group(i as u32, group, &[]);
                        *last = Some(group);
                    }
                }
                if last_scissor != Some(cmd.scissor) {
                    let r = cmd.scissor;
                    pass.set_scissor_rect(r.left, r.top, r.right - r.left, r.bottom - r.top);
                    last_scissor = Some(r)
                }
                if batch
                    .depth
                    .as_ref()
                    .is_some_and(|d| d.texture.format().has_stencil_aspect())
                {
                    pass.set_stencil_reference(cmd.stencil)
                }
                if cmd.indices.is_empty() {
                    pass.draw(cmd.vertices.clone(), 0..1)
                } else {
                    pass.draw_indexed(cmd.indices.clone(), cmd.vertices.start as i32, 0..1)
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.draws += self.commands.len() as u64;
        self.vertex_stream.recycle(&mut self.vertices);
        self.index_stream.recycle(&mut self.indices);
        self.commands.clear();
        self.sampled.clear();
        self.retire_images(|_, entry| entry.owner.upgrade().is_none());
        Ok(())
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

    pub async fn readback(&mut self, image: &Image) -> Result<()> {
        self.live()?;
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        if image.cpu_is_current() {
            return Ok(());
        }
        let gpu = self.gpu(image)?;
        self.flush()?;
        let revision = image.revision();
        let depth = image.format() == PixelFormat::Z16;

        let row = image.width() * if depth { 2 } else { 4 };
        let pitch = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = u64::from(pitch) * u64::from(image.height());
        if size > self.device.limits().max_buffer_size {
            return Err(RenderError::OutOfMemory);
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("explicit surface readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let packed = (image.format() == PixelFormat::Z24S8).then(|| {
            self.depth_transfer
                .get_or_init(|| depth::Transfer::new(&self.device))
                .pack(&self.device, &mut encoder, &gpu)
        });
        let mut source = packed.as_ref().unwrap_or(&gpu.texture).as_image_copy();
        if depth {
            source.aspect = wgpu::TextureAspect::DepthOnly
        }
        encoder.copy_texture_to_buffer(
            source,
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            image::extent(image.width(), image.height()),
        );
        self.queue.submit([encoder.finish()]);
        let (done, wait) = futures_channel::oneshot::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = done.send(result);
            });
        wait.await
            .map_err(|_| RenderError::DeviceLost)?
            .map_err(|_| RenderError::DeviceLost)?;
        let bytes = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|_| RenderError::DeviceLost)?;
        let mut native = vec![0; image.pitch() as usize * image.height() as usize];
        for (src, dst) in bytes
            .chunks_exact(pitch as usize)
            .zip(native.chunks_exact_mut(image.pitch() as usize))
        {
            let green = image::green_bits(image.format());
            if green != 0 {
                for (p, q) in src
                    .chunks_exact(4)
                    .take(image.width() as usize)
                    .zip(dst.chunks_exact_mut(2))
                {
                    let channel =
                        |c: u8, bits: u8| (u16::from(c) * ((1u16 << bits) - 1) + 127) / 255;
                    let word = channel(p[0], 5)
                        | (channel(p[1], green) << 5)
                        | (channel(p[2], 5) << (5 + green));
                    q.copy_from_slice(&word.to_le_bytes());
                }
            } else if image.format() == PixelFormat::Bgr24 {
                for (p, q) in src
                    .chunks_exact(4)
                    .take(image.width() as usize)
                    .zip(dst.chunks_exact_mut(3))
                {
                    q.copy_from_slice(&p[..3])
                }
            } else {
                dst[..row as usize].copy_from_slice(&src[..row as usize]);
            }
        }
        drop(bytes);
        buffer.unmap();
        self.live()?;
        if !image.accept_readback(revision, native) {
            return Err(RenderError::WouldBlock);
        }
        self.stats.readbacks += 1;
        Ok(())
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
fn color_mask(target: &Image) -> wgpu::ColorWrites {
    if target.format() == PixelFormat::Argb8888 {
        wgpu::ColorWrites::ALL
    } else {
        wgpu::ColorWrites::COLOR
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

impl Render for Renderer {
    fn preload(&mut self, image: &Image) -> Result<()> {
        if image.format() == PixelFormat::Index8 {
            self.live()?;
            if image.leased() {
                return Err(RenderError::WouldBlock);
            }
            if image.width() > self.device.limits().max_texture_dimension_2d
                || image.height() > self.device.limits().max_texture_dimension_2d
            {
                return Err(RenderError::Unsupported);
            }
            self.indexed.prune(&self.queue);
            self.stats.texture_uploads +=
                u64::from(
                    self.indexed
                        .upload(&self.device, &self.queue, image, false)?,
                );
            return Ok(());
        }
        self.gpu(image).map(|_| ())
    }
    fn evict(&mut self, image: &Image) -> Result<()> {
        self.live()?;
        if !image.cpu_is_current() || image.leased() {
            return Err(RenderError::WouldBlock);
        }
        self.indexed.evict(&self.queue, image.id());
        if self.images.contains_key(&image.id()) {
            self.flush()?;
            self.retire_images(|id, _| *id == image.id());
        }
        Ok(())
    }
    fn resolve_indexed(&mut self, indices: &Image, palette: &Image) -> Result<Image> {
        self.indexed_image(indices, palette)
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
    fn draw(&mut self, draw: Draw<'_>) -> Result<()> {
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
        if green_bits != 0
            && draw.state.blend.is_some_and(|pair| {
                pair != (
                    crate::graphics::BlendFactor::One,
                    crate::graphics::BlendFactor::Zero,
                )
            })
        {
            // Blended packed targets need quantization after each destination blend.
            return Err(RenderError::Unsupported);
        }
        let groups = [
            self.stage_group(draw.stages[0])?,
            self.stage_group(draw.stages[1])?,
            self.colors(draw.texture_factor, draw.fog_color),
        ];
        self.attachments(draw.target, draw.depth)?;
        let key = Key {
            state: draw.state,
            depth: draw.depth.map(image::format).transpose()?,
            color_mask: color_mask(draw.target),
            stages: draw.stages.map(|s| s.program),
            packed_green_bits: green_bits,
            replace_stencil: false,
        };
        self.command(
            key,
            groups,
            draw.vertices,
            draw.indices,
            full(draw.target),
            u32::from(draw.stencil_reference),
        )?;
        self.sampled
            .extend(draw.stages.iter().filter_map(|s| s.image.map(Image::id)));
        self.mark(draw.target);
        if draw.state.depth_write || draw.state.stencil.is_some_and(|s| s.writes()) {
            self.mark(draw.depth.unwrap())
        }
        Ok(())
    }

    fn clear(&mut self, clear: Clear<'_>) -> Result<()> {
        if clear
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
            if clear.target.format() != PixelFormat::Argb8888 {
                c[3] = 1.0
            }
            c
        });
        if color.is_none() && clear.z.is_none() && clear.stencil.is_none() {
            return Ok(());
        }
        if clear.rects.is_empty() || clear.rects == [full(clear.target)] {
            if !self.commands.is_empty() {
                self.flush()?
            }
            self.attachments(clear.target, clear.depth)?;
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
            self.attachments(clear.target, clear.depth)?;
            let state = DrawState {
                cull: Cull::None,
                depth_write: clear.z.is_some(),
                ..Default::default()
            };
            let key = Key {
                state,
                depth: clear.depth.map(image::format).transpose()?,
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
            let groups = [
                self.white.clone(),
                self.white.clone(),
                self.colors(u32::MAX, 0),
            ];
            for &rect in clear
                .rects
                .iter()
                .filter(|r| r.left < r.right && r.top < r.bottom)
            {
                self.command(
                    key,
                    groups.clone(),
                    &vertices,
                    &[],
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

impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = self.flush();
        self.indexed.release_all(&self.queue);
        self.retire_images(|_, _| true);
    }
}
