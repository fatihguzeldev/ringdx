use super::{Renderer, Result, attachment};
use crate::graphics::{Image, PixelFormat, RenderError, TypedFormat};

pub(super) struct Canvas {
    pub(super) clock: Option<super::refresh::Clock>,
    pub(super) copy_front: Option<Image>,
    resolve_front: Option<Image>,
    pub(super) html: web_sys::HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    converted: [std::cell::OnceCell<wgpu::RenderPipeline>; 2],
}

#[derive(Clone, Copy)]
enum Encoding {
    Display,
    Linear,
    Xr,
}

impl Renderer {
    pub fn present(&mut self, image: &Image) -> Result<()> {
        let resolved = if self.uses_software_resolve(image) {
            let canvas = self.outputs.current_mut().ok_or(RenderError::Unsupported)?;
            if canvas.resolve_front.as_ref().is_none_or(|front| {
                front.bounds() != image.bounds() || front.format() != image.format()
            }) {
                canvas.resolve_front = Some(
                    Image::gpu_surface(image.width(), image.height(), image.format())
                        .map_err(|_| RenderError::OutOfMemory)?,
                );
            }
            let front = canvas.resolve_front.as_ref().unwrap().clone();
            self.resolve_color(image, &front)?;
            Some(front)
        } else {
            None
        };
        let image = resolved.as_ref().unwrap_or(image);
        let canvas = self.outputs.current().ok_or(RenderError::Unsupported)?;
        let typed_display =
            matches!(image.format(), PixelFormat::Typed(format) if format.displayable());
        if !typed_display
            && canvas
                .copy_front
                .as_ref()
                .is_some_and(|front| front.id() != image.id())
        {
            return self.present_copy(image, None, None, None, None);
        }
        let encoding = match image.format() {
            PixelFormat::Typed(TypedFormat::Rgba16Float) => Encoding::Linear,
            PixelFormat::Typed(TypedFormat::Rgb10A2XrBias) => Encoding::Xr,
            _ => Encoding::Display,
        };
        let resident = self.realize(image, false)?;
        let gpu = &resident.gpu;
        let canvas = self.outputs.current().ok_or(RenderError::Unsupported)?;
        if matches!(encoding, Encoding::Display)
            && matches!(
                image.format(),
                PixelFormat::Argb8888
                    | PixelFormat::Abgr8888
                    | PixelFormat::Argb8888Srgb
                    | PixelFormat::Abgr8888Srgb
            )
            && canvas.config.usage.contains(wgpu::TextureUsages::COPY_DST)
            && canvas.config.format == gpu.texture.format()
            && [canvas.html.width(), canvas.html.height()] == [image.width(), image.height()]
        {
            return self.show_texture_copy(&gpu.texture);
        }
        let sampled = if typed_display {
            gpu.sampled
                .get_or_init(|| self.shaders.texture(&self.device, &gpu.view))
        } else {
            gpu.sampled.get().ok_or(RenderError::Unsupported)?
        };
        self.show_encoded(sampled, encoding)
    }
    pub(super) fn show(&mut self, sampled: &wgpu::BindGroup) -> Result<()> {
        self.show_encoded(sampled, Encoding::Display)
    }

    fn show_texture_copy(&mut self, source: &wgpu::Texture) -> Result<()> {
        self.flush()?;
        let canvas = self.outputs.current_mut().ok_or(RenderError::Unsupported)?;
        let frame = canvas.acquire(&self.device, self.limits.max_texture_dimension_2d)?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DirectX identity present"),
            });
        encoder.copy_texture_to_texture(
            source.as_image_copy(),
            frame.texture.as_image_copy(),
            source.size(),
        );
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        Ok(())
    }

    fn show_encoded(&mut self, sampled: &wgpu::BindGroup, encoding: Encoding) -> Result<()> {
        self.flush()?;
        let canvas = self.outputs.current_mut().ok_or(RenderError::Unsupported)?;
        let frame = canvas.acquire(&self.device, self.limits.max_texture_dimension_2d)?;
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(attachment(&view, Some(wgpu::Color::BLACK)))],
                ..Default::default()
            });
            let convert = |slot: usize, entry| {
                canvas.converted[slot].get_or_init(|| {
                    self.shaders
                        .presentation_pipeline(&self.device, canvas.config.format, entry)
                })
            };
            let pipeline = match encoding {
                Encoding::Display => &canvas.pipeline,
                Encoding::Linear => convert(0, "present_linear"),
                Encoding::Xr => convert(1, "present_xr"),
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, sampled, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        Ok(())
    }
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
    pub(super) fn for_window(&self, window: u64, primary: u64) -> Option<&Canvas> {
        let fallback = if window == primary {
            self.primary.as_ref()
        } else {
            None
        };
        self.windows.get(&window).or(fallback)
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
    fn acquire(
        &mut self,
        device: &wgpu::Device,
        extent_limit: u32,
    ) -> Result<wgpu::SurfaceTexture> {
        let (width, height) = (self.html.width(), self.html.height());
        if width == 0 || height == 0 {
            return Err(RenderError::WouldBlock);
        }
        if width > extent_limit || height > extent_limit {
            return Err(RenderError::InvalidCall);
        }
        if width != self.config.width || height != self.config.height {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(device, &self.config);
        }
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => Ok(frame),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                Err(RenderError::WouldBlock)
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(device, &self.config);
                Err(RenderError::WouldBlock)
            }
            _ => Err(RenderError::DeviceLost),
        }
    }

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
        let mut config = surface
            .get_default_config(adapter, html.width().max(1), html.height().max(1))
            .ok_or(RenderError::Unsupported)?;
        config.usage |= surface.get_capabilities(adapter).usages & wgpu::TextureUsages::COPY_DST;
        surface.configure(device, &config);
        let pipeline = shaders.pipeline(device, config.format, None);
        let clock = html
            .owner_document()
            .and_then(|document| document.default_view().map(|window| (document, window)))
            .map(|(document, window)| super::refresh::Clock::new(document, window))
            .transpose()?;
        Ok(Self {
            clock,
            html,
            surface,
            config,
            pipeline,
            converted: Default::default(),
            copy_front: None,
            resolve_front: None,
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
