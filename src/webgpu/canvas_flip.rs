use super::{
    Renderer, Result,
    canvas::{CanvasTarget, CanvasTransform, submit_display},
    refresh::Clock,
};
use crate::graphics::{
    BlitCompletion, DeviceLoss, FlipPresentation, FlipStatistics, Image, PixelFormat,
    PresentationTransform, RenderError, flip_timeline::FlipTimeline,
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

pub(super) struct FlipPump(Rc<TimedOutput>);

struct TimedOutput {
    target: Rc<CanvasTarget>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    loss: DeviceLoss,
    clock: Clock,
    pending: RefCell<FlipTimeline<Frame>>,
    running: Cell<bool>,
    cache: RefCell<Option<CanvasTransform>>,
    closed: BlitCompletion,
}

struct Frame {
    source: wgpu::TextureView,
    format: PixelFormat,
    retire: BlitCompletion,
    rotation: u32,
    gamma: Option<Rc<[[u16; 256]; 3]>>,
    layout: PresentationTransform,
    background: [f32; 4],
    alpha: u32,
    scaling: u32,
    restricted_output: Option<u64>,
    statistics: Option<FlipStatistics>,
    window_lease: Option<Rc<()>>,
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
            closed: BlitCompletion::default(),
        }))
    }

    fn push(
        &self,
        source: wgpu::TextureView,
        format: PixelFormat,
        metadata: FlipPresentation<'_>,
    ) -> Result<BlitCompletion> {
        let retire = BlitCompletion::default();
        let output = &self.0;
        let restart = if metadata.restart {
            let mut replacement = FlipTimeline::default();
            replacement
                .reserve()
                .map_err(|_| RenderError::OutOfMemory)?;
            Some(std::mem::replace(
                &mut *output.pending.borrow_mut(),
                replacement,
            ))
        } else {
            output
                .pending
                .borrow_mut()
                .reserve()
                .map_err(|_| RenderError::OutOfMemory)?;
            None
        };
        output.pending.borrow_mut().push(
            metadata.interval,
            Frame {
                source,
                format,
                retire: retire.clone(),
                rotation: metadata.rotation,
                gamma: metadata.gamma.cloned(),
                layout: metadata.layout,
                background: metadata.background,
                alpha: metadata.alpha,
                scaling: metadata.scaling,
                restricted_output: metadata.restricted_output,
                statistics: metadata.statistics.cloned(),
                window_lease: metadata.window_lease.cloned(),
            },
        );
        if let Some(mut restart) = restart {
            for (_, obsolete) in restart.cancel() {
                output.retire(obsolete);
            }
        }
        if !output.running.replace(true) {
            wasm_bindgen_futures::spawn_local(drive(Rc::downgrade(output)));
        }
        Ok(retire)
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
        let frame = self
            .pending
            .borrow_mut()
            .step(|discarded| self.retire(discarded));
        let Some(frame) = frame else {
            return;
        };
        let visible = frame
            .restricted_output
            .is_none_or(|output| self.target.virtual_output() == Some(output));
        if let Ok(target) = self.target.acquire(
            &self.device,
            self.device.limits().max_texture_dimension_2d,
            if visible { frame.alpha } else { 3 },
        ) {
            let result = if visible {
                submit_display(
                    &self.device,
                    &self.queue,
                    target,
                    &frame.source,
                    frame.format,
                    FlipPresentation {
                        interval: 0,
                        restart: false,
                        rotation: frame.rotation,
                        gamma: frame.gamma.as_ref(),
                        layout: frame.layout,
                        background: frame.background,
                        alpha: frame.alpha,
                        scaling: frame.scaling,
                        restricted_output: frame.restricted_output,
                        statistics: None,
                        window_lease: None,
                    },
                    &mut self.cache.borrow_mut(),
                )
            } else {
                self.blackout(target);
                Ok(())
            };
            if result.is_ok()
                && let Some(stats) = &frame.statistics
                && let Some((tick, time)) = self.clock.last_timing()
            {
                stats.record(tick, time);
            }
        }
        self.retire(frame);
    }

    fn blackout(&self, target: wgpu::SurfaceTexture) {
        let view = target.texture.create_view(&Default::default());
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
        self.queue.present(target);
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
        if let Some(lease) = frame.window_lease {
            wasm_bindgen_futures::spawn_local(async move {
                let _ = loss.while_live(frame.retire.wait()).await;
                drop(lease);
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
        let output = self.outputs.current().ok_or(RenderError::Unsupported)?;
        let clock = output.clock.clone().ok_or(RenderError::Unsupported)?;
        output.target.supported_alpha(metadata.alpha)?;
        let resident = self.realize(image, false)?;
        self.flush()?;
        let output = self.outputs.current().ok_or(RenderError::Unsupported)?;
        if output.flip.is_none() {
            let pump = FlipPump::new(self, output.target.clone(), clock);
            self.outputs.current_mut().unwrap().flip = Some(pump);
        }
        self.outputs.current().unwrap().flip.as_ref().unwrap().push(
            resident.gpu.view.clone(),
            image.format(),
            metadata,
        )
    }
}
