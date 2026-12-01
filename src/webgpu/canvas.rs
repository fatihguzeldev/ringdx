use super::{Renderer, Result, attachment};
use crate::graphics::{Image, RenderError};

impl Renderer {
    pub fn present(&mut self, image: &Image) -> Result<()> {
        let canvas = self.canvas.as_ref().ok_or(RenderError::Unsupported)?;
        if canvas
            .copy_front
            .as_ref()
            .is_some_and(|front| front.id() != image.id())
        {
            return self.present_copy(image, None, None, None, None);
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

impl Renderer {
    pub(super) fn present_copy(
        &mut self,
        image: &Image,
        source: Option<crate::graphics::SignedRect>,
        destination: Option<crate::graphics::SignedRect>,
        dirty: Option<&[crate::graphics::SignedRect]>,
        gamma: Option<&std::rc::Rc<[[u16; 256]; 3]>>,
    ) -> Result<()> {
        use crate::graphics::{PixelFormat, SignedRect};
        let canvas = self.canvas.as_mut().ok_or(RenderError::Unsupported)?;
        let (width, height) = (canvas.html.width(), canvas.html.height());
        if width == 0 || height == 0 {
            return Err(RenderError::WouldBlock);
        }
        if width > self.limits.max_texture_dimension_2d
            || height > self.limits.max_texture_dimension_2d
        {
            return Err(RenderError::InvalidCall);
        }
        let src_bounds = SignedRect::full(image);
        let bounds = SignedRect::new(0, 0, width as i32, height as i32);
        let from = source.unwrap_or(src_bounds);
        let to = destination.unwrap_or(bounds);
        if !from.valid() || !to.valid() {
            return Err(RenderError::InvalidCall);
        }
        // Canvas textures expire after composition. COPY needs an independent front because
        // a guest can repaint the entire back buffer between two partial presents.
        if canvas
            .copy_front
            .as_ref()
            .is_none_or(|f| f.width() != width || f.height() != height)
        {
            canvas.copy_front = Some(
                Image::gpu_surface(width, height, PixelFormat::Argb8888)
                    .map_err(|_| RenderError::OutOfMemory)?,
            );
        }
        let front = canvas.copy_front.as_ref().unwrap().clone();
        if dirty.is_none()
            && from == src_bounds
            && to == bounds
            && from == to
            && image.format() == front.format()
        {
            self.copy_rect(image, super::full(image), &front, 0, 0)?;
        } else if let Some(visible_source) = from.intersection(src_bounds) {
            let dirty = dirty.unwrap_or(std::slice::from_ref(&visible_source));
            let mut clips = Vec::new();
            clips
                .try_reserve_exact(dirty.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for r in dirty {
                if let Some(c) = r
                    .intersection(visible_source)
                    .and_then(|part| mapped_clip(from, to, part).intersection(bounds))
                {
                    clips.push(crate::graphics::Rect {
                        left: c.left as u32,
                        top: c.top as u32,
                        right: c.right as u32,
                        bottom: c.bottom as u32,
                    });
                }
            }
            if let [clip] = clips.as_slice()
                && from.right.abs_diff(from.left) == to.right.abs_diff(to.left)
                && from.bottom.abs_diff(from.top) == to.bottom.abs_diff(to.top)
                && front.format() == image.format()
            {
                let x = |v| (i64::from(from.left) + i64::from(v) - i64::from(to.left)) as u32;
                let y = |v| (i64::from(from.top) + i64::from(v) - i64::from(to.top)) as u32;
                let region = crate::graphics::Rect {
                    left: x(clip.left),
                    top: y(clip.top),
                    right: x(clip.right),
                    bottom: y(clip.bottom),
                };
                self.copy_rect(image, region, &front, clip.left, clip.top)?;
            } else if !clips.is_empty() {
                self.stretch_clips((image, from), (&front, to), &clips, false)?;
            }
        }
        match gamma {
            Some(ramp) => crate::graphics::Renderer::present_gamma_image(self, &front, ramp),
            None => self.present(&front),
        }
    }
}

fn mapped_clip(
    from: crate::graphics::SignedRect,
    to: crate::graphics::SignedRect,
    part: crate::graphics::SignedRect,
) -> crate::graphics::SignedRect {
    // The first covered pixel center samples at or beyond the source region edge.
    let edge = |v: i32, src: i32, end: i32, dst: i32, last: i32| {
        let span = i128::from(end) - i128::from(src);
        let offset = (i128::from(v) - i128::from(src)) * (i128::from(last) - i128::from(dst));
        (i128::from(dst) + (2 * offset + span - 1) / (2 * span)) as i32
    };
    crate::graphics::SignedRect::new(
        edge(part.left, from.left, from.right, to.left, to.right),
        edge(part.top, from.top, from.bottom, to.top, to.bottom),
        edge(part.right, from.left, from.right, to.left, to.right),
        edge(part.bottom, from.top, from.bottom, to.top, to.bottom),
    )
}
