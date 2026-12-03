use crate::graphics::BlitCompletion;
use std::{cell::Cell, rc::Rc};

/// The render and compositor paths share one checkpoint for each submitted queue prefix.
#[derive(Clone)]
pub(super) struct Queue(Rc<State>);

struct State {
    raw: wgpu::Queue,
    checkpoint: Cell<Option<BlitCompletion>>,
}

impl Queue {
    pub(super) fn new(raw: wgpu::Queue) -> Self {
        Self(Rc::new(State {
            raw,
            checkpoint: Cell::default(),
        }))
    }

    pub(super) fn checkpoint(&self) -> BlitCompletion {
        if let Some(receipt) = self.0.checkpoint.take() {
            self.0.checkpoint.set(Some(receipt.clone()));
            return receipt;
        }
        let receipt = BlitCompletion::default();
        let finished = receipt.clone();
        self.on_submitted_work_done(move || finished.complete());
        self.0.checkpoint.set(Some(receipt.clone()));
        receipt
    }

    pub(super) fn submit(&self, buffers: impl IntoIterator<Item = wgpu::CommandBuffer>) {
        let _ = self.0.checkpoint.take();
        self.0.raw.submit(buffers);
    }

    pub(super) fn write_buffer(&self, buffer: &wgpu::Buffer, offset: u64, data: &[u8]) {
        let _ = self.0.checkpoint.take();
        self.0.raw.write_buffer(buffer, offset, data);
    }

    pub(super) fn write_texture(
        &self,
        texture: wgpu::TexelCopyTextureInfo<'_>,
        data: &[u8],
        layout: wgpu::TexelCopyBufferLayout,
        extent: wgpu::Extent3d,
    ) {
        let _ = self.0.checkpoint.take();
        self.0.raw.write_texture(texture, data, layout, extent);
    }

    pub(super) fn present(&self, frame: wgpu::SurfaceTexture) {
        let _ = self.0.checkpoint.take();
        self.0.raw.present(frame);
    }

    pub(super) fn get_timestamp_period(&self) -> f32 {
        self.0.raw.get_timestamp_period()
    }

    pub(super) fn on_submitted_work_done(&self, callback: impl FnOnce() + Send + 'static) {
        self.0.raw.on_submitted_work_done(callback);
    }
}
