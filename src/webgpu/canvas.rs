use super::{Renderer, Result, attachment};
use crate::graphics::{Image, RenderError};

impl Renderer {
    pub fn present(&mut self, image: &Image) -> Result<()> {
        if self.canvas.is_none() {
            return Err(RenderError::Unsupported);
        }
        let gpu = self.gpu(image)?;
        let sampled = gpu.sampled.as_ref().ok_or(RenderError::Unsupported)?;
        self.show(sampled)
    }
    pub(super) fn show(&mut self, sampled: &wgpu::BindGroup) -> Result<()> {
        self.flush()?;
        let canvas = self.canvas.as_mut().ok_or(RenderError::Unsupported)?;
        let (w, h) = (canvas.html.width(), canvas.html.height());
        if w == 0 || h == 0 {
            return Err(RenderError::WouldBlock);
        }
        let limit = self.limits.max_texture_dimension_2d;
        if w > limit || h > limit {
            return Err(RenderError::InvalidCall);
        }
        if w != canvas.config.width || h != canvas.config.height {
            canvas.config.width = w;
            canvas.config.height = h;
            canvas.surface.configure(&self.device, &canvas.config);
        }
        let frame = match canvas.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Err(RenderError::WouldBlock);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                canvas.surface.configure(&self.device, &canvas.config);
                return Err(RenderError::WouldBlock);
            }
            _ => return Err(RenderError::DeviceLost),
        };
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(attachment(&view, Some(wgpu::Color::BLACK)))],
                ..Default::default()
            });
            pass.set_pipeline(&canvas.pipeline);
            pass.set_bind_group(0, sampled, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        Ok(())
    }
}

pub(super) fn request_refresh(
    periods: u8,
    tick: crate::graphics::BlitCompletion,
    fault: std::sync::Arc<std::sync::atomic::AtomicU8>,
) -> Result<()> {
    use wasm_bindgen::{JsCast, closure::Closure};
    let window = web_sys::window().ok_or(RenderError::Unsupported)?;
    let callback = Closure::once(move |_: f64| {
        if periods > 1 {
            if request_refresh(periods - 1, tick.clone(), fault.clone()).is_ok() {
                return;
            }
            fault.fetch_max(1, std::sync::atomic::Ordering::Release);
        }
        tick.complete();
    });
    window
        .request_animation_frame(callback.as_ref().unchecked_ref())
        .map_err(|_| RenderError::Unsupported)?;
    callback.forget();
    Ok(())
}
