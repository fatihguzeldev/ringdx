use super::{
    Renderer, Result,
    canvas::{CanvasTarget, CanvasTransform, render_display},
    refresh::Clock,
    video::{self, VideoCanvas, VideoSource},
    window_slices::{SliceCopy, VisibleRegion},
};
use crate::graphics::{
    BlitCompletion, DeviceLoss, FlipPresentation, FlipStatistics, FlipUpdate, Image, PixelFormat,
    PresentOutputRestriction, PresentationTransform, Rect, RenderError, VideoPresentation,
    flip_timeline::FlipTimeline,
};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

pub(super) struct FlipPump(Rc<TimedOutput>);

struct TimedOutput {
    target: Rc<CanvasTarget>,
    device: wgpu::Device,
    queue: crate::webgpu::Queue,
    loss: DeviceLoss,
    clock: Clock,
    pending: RefCell<FlipTimeline<Frame>>,
    running: Cell<bool>,
    cache: RefCell<Option<CanvasTransform>>,
    video_cache: RefCell<VideoCanvas>,
    mirror: RefCell<CaptureMirror>,
    closed: BlitCompletion,
}

#[derive(Default)]
struct CaptureMirror {
    texture: Option<wgpu::Texture>,
    rgba: Option<CanvasTransform>,
    video: VideoCanvas,
}

enum Source {
    Rgba(wgpu::TextureView, PixelFormat),
    Video(VideoSource),
}

struct Frame {
    source: Source,
    retire: BlitCompletion,
    rotation: u32,
    gamma: Option<Rc<[[u16; 256]; 3]>>,
    layout: PresentationTransform,
    background: [f32; 4],
    alpha: u32,
    scaling: u32,
    restricted_output: Option<PresentOutputRestriction>,
    statistics: Option<FlipStatistics>,
    window_lease: Option<Rc<()>>,
    surface_lease: Option<Rc<dyn Any>>,
}

impl Frame {
    fn shows_on(&self, monitor: u64) -> bool {
        self.restricted_output
            .as_ref()
            .is_none_or(|restriction| restriction.allows(monitor))
    }

    fn metadata(&self) -> FlipPresentation<'_> {
        FlipPresentation {
            interval: 0,
            restart: false,
            rotation: self.rotation,
            gamma: self.gamma.as_ref(),
            layout: self.layout,
            background: self.background,
            alpha: self.alpha,
            scaling: self.scaling,
            restricted_output: self.restricted_output.as_ref(),
            statistics: None,
            window_lease: None,
            surface_lease: None,
        }
    }
}

impl FlipPump {
    fn new(renderer: &Renderer, target: Rc<CanvasTarget>, clock: Clock) -> Self {
        Self(Rc::new(TimedOutput {
            target,
            clock,
            device: renderer.device.clone(),
            queue: renderer.queue.clone(),
            loss: renderer.device_loss.clone(),
            pending: RefCell::default(),
            running: Cell::default(),
            cache: RefCell::default(),
            video_cache: RefCell::default(),
            mirror: RefCell::default(),
            closed: BlitCompletion::default(),
        }))
    }
}

impl TimedOutput {
    fn reserve(&self, restart: bool) -> Result<Option<FlipTimeline<Frame>>> {
        if restart {
            let mut replacement = FlipTimeline::default();
            replacement
                .reserve()
                .map_err(|_| RenderError::OutOfMemory)?;
            return Ok(Some(replacement));
        }
        self.pending
            .borrow_mut()
            .reserve()
            .map_err(|_| RenderError::OutOfMemory)?;
        Ok(None)
    }

    fn publish(
        self: &Rc<Self>,
        source: Source,
        metadata: FlipPresentation<'_>,
        replacement: Option<FlipTimeline<Frame>>,
    ) -> BlitCompletion {
        let retire = BlitCompletion::default();
        let restart = replacement.map(|replacement| self.pending.replace(replacement));
        self.pending.borrow_mut().push(
            metadata.interval,
            Frame {
                source,
                retire: retire.clone(),
                rotation: metadata.rotation,
                gamma: metadata.gamma.cloned(),
                layout: metadata.layout,
                background: metadata.background,
                alpha: metadata.alpha,
                scaling: metadata.scaling,
                restricted_output: metadata.restricted_output.cloned(),
                statistics: metadata.statistics.cloned(),
                window_lease: metadata.window_lease.cloned(),
                surface_lease: metadata.surface_lease.cloned(),
            },
        );
        if let Some(mut restart) = restart {
            for (_, obsolete) in restart.cancel() {
                self.retire(obsolete);
            }
        }
        if !self.running.replace(true) {
            wasm_bindgen_futures::spawn_local(drive(Rc::downgrade(self)));
        }
        retire
    }
}

impl Drop for FlipPump {
    fn drop(&mut self) {
        self.0.closed.complete();
        self.0.cancel();
    }
}

async fn drive(output: Weak<TimedOutput>) {
    loop {
        let Some(state) = output.upgrade() else {
            return;
        };
        if state.pending.borrow().is_idle() {
            state.running.set(false);
            return;
        }
        let hidden = state.clock.hidden().is_complete();
        let signal = if hidden {
            Ok(state.clock.visible())
        } else {
            state.clock.next(1)
        };
        let Ok(signal) = signal else {
            state.cancel();
            state.running.set(false);
            return;
        };
        let (loss, closed) = (state.loss.clone(), state.closed.clone());
        drop(state);
        if loss.while_live(signal.wait_or(&closed)).await.is_err() || closed.is_complete() {
            if let Some(state) = output.upgrade() {
                state.cancel();
                state.running.set(false);
            }
            return;
        }
        let Some(state) = output.upgrade() else {
            return;
        };
        if !hidden && !state.clock.hidden().is_complete() {
            state.advance();
        }
    }
}

impl TimedOutput {
    fn advance(&self) {
        let mut obsolete = Vec::new();
        let frame = self.pending.borrow_mut().step(|frame| obsolete.push(frame));
        for frame in obsolete {
            self.retire(frame);
        }
        let Some(frame) = frame else {
            return;
        };
        let extent = self.target.extent();
        let region = self.target.slices.borrow().region(
            extent,
            frame.restricted_output.as_ref(),
            self.target.virtual_output(),
        );
        let alpha = if matches!(region, VisibleRegion::Hidden) {
            3
        } else {
            frame.alpha
        };
        if let Ok(target) = self.target.acquire(
            &self.device,
            self.device.limits().max_texture_dimension_2d,
            alpha,
        ) {
            let (mut captures, valid) = self.target.slices.borrow_mut().take_pending(extent);
            captures.retain(|capture| valid && capture.live());
            let clipping_video = matches!(region, VisibleRegion::Slice(_))
                && matches!(&frame.source, Source::Video(_));
            let visible_capture = captures
                .iter()
                .any(|capture| frame.shows_on(capture.target.monitor));
            let mirror =
                (clipping_video || visible_capture).then(|| self.mirror_texture(&frame, extent));
            match region {
                VisibleRegion::Hidden => self.clear_output(&target.texture),
                VisibleRegion::Full => match &frame.source {
                    Source::Rgba(view, format) => render_display(
                        &self.device,
                        &self.queue,
                        &target.texture,
                        (view, *format),
                        frame.metadata(),
                        &mut self.cache.borrow_mut(),
                        None,
                    ),
                    Source::Video(source) => video::render_video(
                        &self.device,
                        &self.queue,
                        &target.texture,
                        source,
                        &mut self.video_cache.borrow_mut(),
                    ),
                },
                VisibleRegion::Slice(rect) => {
                    self.render_slice(&frame, &target.texture, rect, mirror.as_ref())
                }
            }
            self.queue.present(target);
            let timing = self.clock.last_timing().unwrap_or_default();
            if let Some(stats) = &frame.statistics {
                stats.record(timing.0, timing.1);
            }
            self.capture(&frame, mirror.as_ref(), captures, timing);
        }
        self.retire(frame);
    }

    fn render_slice(
        &self,
        frame: &Frame,
        target: &wgpu::Texture,
        rect: Rect,
        mirror: Option<&wgpu::Texture>,
    ) {
        let mut cache = self.cache.borrow_mut();
        match &frame.source {
            Source::Rgba(view, format) => {
                render_display(
                    &self.device,
                    &self.queue,
                    target,
                    (view, *format),
                    frame.metadata(),
                    &mut cache,
                    Some(rect),
                );
            }
            Source::Video(_) => {
                let view = mirror.unwrap().create_view(&Default::default());
                let mut metadata = frame.metadata();
                metadata.alpha = 3;
                render_display(
                    &self.device,
                    &self.queue,
                    target,
                    (&view, PixelFormat::Argb8888),
                    metadata,
                    &mut cache,
                    Some(rect),
                );
            }
        }
    }

    fn mirror_texture(&self, frame: &Frame, extent: [u32; 2]) -> wgpu::Texture {
        if let Source::Rgba(view, format) = &frame.source
            && frame.rotation <= 1
            && frame.gamma.is_none()
            && frame.layout.is_identity()
            && frame.scaling == 0
            && frame.alpha != 2
            && matches!(
                format,
                PixelFormat::Argb8888
                    | PixelFormat::Abgr8888
                    | PixelFormat::Argb8888Srgb
                    | PixelFormat::Abgr8888Srgb
            )
            && view.texture().format() == wgpu::TextureFormat::Bgra8Unorm
            && [view.texture().width(), view.texture().height()] == extent
        {
            return view.texture().clone();
        }
        let mut cache = self.mirror.borrow_mut();
        if cache
            .texture
            .as_ref()
            .is_none_or(|texture| [texture.width(), texture.height()] != extent)
        {
            cache.texture = Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("DXGI broker capture composite"),
                size: super::image::extent(extent[0], extent[1]),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }));
        }
        let texture = cache.texture.as_ref().unwrap().clone();
        match &frame.source {
            Source::Rgba(view, format) => render_display(
                &self.device,
                &self.queue,
                &texture,
                (view, *format),
                frame.metadata(),
                &mut cache.rgba,
                None,
            ),
            Source::Video(source) => video::render_video(
                &self.device,
                &self.queue,
                &texture,
                source,
                &mut cache.video,
            ),
        }
        texture
    }

    fn capture(
        &self,
        frame: &Frame,
        mirror: Option<&wgpu::Texture>,
        captures: Vec<SliceCopy>,
        timing: (u32, u64),
    ) {
        if captures.is_empty() {
            return;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DXGI authorized monitor slices"),
            });
        for capture in &captures {
            capture.encode(
                &mut encoder,
                mirror.filter(|_| frame.shows_on(capture.target.monitor)),
            );
        }
        self.queue.submit([encoder.finish()]);
        for capture in captures {
            let protected_masked_out = !frame.shows_on(capture.target.monitor);
            capture.publish(protected_masked_out, timing);
        }
    }

    fn clear_output(&self, target: &wgpu::Texture) {
        let view = target.create_view(&Default::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DXGI restricted output mask"),
            });
        let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(super::attachment(&view, Some(wgpu::Color::BLACK)))],
            ..Default::default()
        });
        self.queue.submit([encoder.finish()]);
    }

    fn cancel(&self) {
        let pending = self.pending.borrow_mut().cancel();
        for (_, frame) in pending {
            self.retire(frame);
        }
    }

    fn retire(&self, frame: Frame) {
        let receipt = frame.retire.clone();
        let loss = self.loss.clone();
        self.queue
            .on_submitted_work_done(move || receipt.complete());
        let leases = (frame.window_lease, frame.surface_lease);
        if leases.0.is_some() || leases.1.is_some() {
            wasm_bindgen_futures::spawn_local(async move {
                let _ = loss.while_live(frame.retire.wait()).await;
                drop(leases);
            });
        }
    }
}

impl Renderer {
    pub(super) fn queue_flip(
        &mut self,
        image: &Image,
        metadata: FlipPresentation<'_>,
    ) -> Result<BlitCompletion> {
        if image.sample_count() != 1 || metadata.rotation > 4 || metadata.interval > 4 {
            return Err(RenderError::InvalidCall);
        }
        let resident = self.realize(image, false)?;
        self.enqueue_flip(
            Source::Rgba(resident.gpu.view.clone(), image.format()),
            metadata,
        )
    }

    pub(super) fn queue_decode(&mut self, video: VideoPresentation<'_>) -> Result<BlitCompletion> {
        if video.interval > 4 || video.luma.sample_count() != 1 || video.chroma.sample_count() != 1
        {
            return Err(RenderError::InvalidCall);
        }
        let luma = self.realize(video.luma, false)?;
        let chroma = self.realize(video.chroma, false)?;
        let source = VideoSource::new(
            luma.gpu.view.clone(),
            chroma.gpu.view.clone(),
            luma.gpu.texture.format() == wgpu::TextureFormat::R16Uint,
            &video,
        );
        self.enqueue_flip(
            Source::Video(source),
            FlipPresentation {
                interval: video.interval,
                restart: video.restart,
                rotation: 0,
                gamma: None,
                layout: PresentationTransform::default(),
                alpha: 3,
                background: [0.0, 0.0, 0.0, 1.0],
                scaling: 0,
                restricted_output: video.restricted_output,
                statistics: Some(video.statistics),
                window_lease: None,
                surface_lease: Some(&video.surface_lease),
            },
        )
    }

    pub(super) fn queue_updated_flip(
        &mut self,
        history: &Image,
        update: FlipUpdate<'_>,
        metadata: FlipPresentation<'_>,
    ) -> Result<BlitCompletion> {
        if history.sample_count() != 1 || metadata.rotation > 4 || metadata.interval > 4 {
            return Err(RenderError::InvalidCall);
        }
        let output = self.ready_flip(metadata.alpha)?;
        let reservation = output.reserve(metadata.restart)?;
        let resident = self.copy_flip_update(history, update)?;
        let source = Source::Rgba(resident.gpu.view.clone(), history.format());
        Ok(output.publish(source, metadata, reservation))
    }

    fn enqueue_flip(
        &mut self,
        source: Source,
        metadata: FlipPresentation<'_>,
    ) -> Result<BlitCompletion> {
        let output = self.ready_flip(metadata.alpha)?;
        let reservation = output.reserve(metadata.restart)?;
        Ok(output.publish(source, metadata, reservation))
    }

    fn ready_flip(&mut self, alpha: u32) -> Result<Rc<TimedOutput>> {
        let output = self.outputs.current().ok_or(RenderError::Unsupported)?;
        let clock = output.clock.clone().ok_or(RenderError::Unsupported)?;
        output.target.supported_alpha(alpha)?;
        self.flush()?;
        let output = self.outputs.current().ok_or(RenderError::Unsupported)?;
        if output.flip.is_none() {
            let pump = FlipPump::new(self, output.target.clone(), clock);
            self.outputs.current_mut().unwrap().flip = Some(pump);
        }
        Ok(self
            .outputs
            .current()
            .unwrap()
            .flip
            .as_ref()
            .unwrap()
            .0
            .clone())
    }
}
