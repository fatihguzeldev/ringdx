use super::{Renderer, Result, attachment};
use crate::graphics::{Image, RenderError};

pub(super) struct Canvas {
    pub(super) copy_front: Option<Image>,
    pub(super) html: web_sys::HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
}

impl Renderer {
    pub fn present(&mut self, image: &Image) -> Result<()> {
        let canvas = self.outputs.current().ok_or(RenderError::Unsupported)?;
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
        let canvas = self.outputs.current_mut().ok_or(RenderError::Unsupported)?;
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
    window: web_sys::Window,
    periods: u8,
    tick: crate::graphics::BlitCompletion,
    fault: std::sync::Arc<std::sync::atomic::AtomicU8>,
) -> Result<()> {
    use wasm_bindgen::{JsCast, closure::Closure};
    let next_window = window.clone();
    let callback = Closure::once(move |_: f64| {
        if periods > 1 {
            if request_refresh(next_window, periods - 1, tick.clone(), fault.clone()).is_ok() {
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

pub(super) struct Outputs {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    primary: Option<Canvas>,
    windows: std::collections::HashMap<u64, Canvas>,
    pub(super) selected: Option<u64>,
}
impl Outputs {
    pub(super) fn new(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        primary: Option<Canvas>,
    ) -> Self {
        Self {
            instance,
            adapter,
            primary,
            windows: Default::default(),
            selected: None,
        }
    }
    pub(super) fn current(&self) -> Option<&Canvas> {
        match self.selected {
            Some(key) => self.windows.get(&key),
            None => self.primary.as_ref(),
        }
    }
    pub(super) fn current_mut(&mut self) -> Option<&mut Canvas> {
        match self.selected {
            Some(key) => self.windows.get_mut(&key),
            None => self.primary.as_mut(),
        }
    }
    pub(super) fn select(&mut self, window: u64, primary: u64) -> Result<Option<u64>> {
        let output = if self.windows.contains_key(&window) {
            Some(window)
        } else if window == primary && self.primary.is_some() {
            None
        } else {
            return Err(RenderError::Unsupported);
        };
        Ok(std::mem::replace(&mut self.selected, output))
    }
}

impl Canvas {
    pub(super) fn configure(
        html: web_sys::HtmlCanvasElement,
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        shaders: &super::Shaders,
    ) -> Result<Self> {
        let limit = device.limits().max_texture_dimension_2d;
        if html.width() > limit || html.height() > limit {
            return Err(RenderError::InvalidCall);
        }
        let config = surface
            .get_default_config(adapter, html.width().max(1), html.height().max(1))
            .ok_or(RenderError::Unsupported)?;
        surface.configure(device, &config);
        let pipeline = shaders.pipeline(device, config.format, None);
        Ok(Self {
            html,
            surface,
            config,
            pipeline,
            copy_front: None,
        })
    }
}

impl Renderer {
    /// Associate a guest HWND with a host canvas on this existing GPU device and queue.
    pub fn register_present_window(
        &mut self,
        window: u64,
        canvas: web_sys::HtmlCanvasElement,
    ) -> Result<()> {
        self.live()?;
        if window == 0
            || self.outputs.windows.contains_key(&window)
            || self
                .outputs
                .primary
                .iter()
                .chain(self.outputs.windows.values())
                .any(|c| c.html == canvas)
        {
            return Err(RenderError::InvalidCall);
        }
        self.outputs
            .windows
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let surface = self
            .outputs
            .instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|_| RenderError::Unsupported)?;
        let output = Canvas::configure(
            canvas,
            surface,
            &self.outputs.adapter,
            &self.device,
            &self.shaders,
        )?;
        self.outputs.windows.insert(window, output);
        Ok(())
    }
    pub fn unregister_present_window(&mut self, window: u64) -> Result<()> {
        if self.outputs.selected == Some(window) {
            return Err(RenderError::InvalidCall);
        }
        self.outputs
            .windows
            .remove(&window)
            .map(|_| ())
            .ok_or(RenderError::InvalidCall)
    }
}
