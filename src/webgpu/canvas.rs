use super::{Renderer, Result, attachment};
use crate::graphics::{FlipPresentation, Image, PixelFormat, Rect, RenderError, TypedFormat};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Requested and negotiated browser composition range. Neither choice makes
/// a claim about the physical display, scanout, or HDR metadata.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CanvasRange {
    #[default]
    Standard,
    ExtendedSrgb,
}

// Some browsers accept the fp16 format but ignore the toneMapping dictionary.
// Read the actual WebGPU configuration at setup, never on each present.
fn extended_configured(html: &web_sys::HtmlCanvasElement) -> bool {
    use wasm_bindgen::{JsCast, JsValue};
    let get = |object: &JsValue, key: &str| js_sys::Reflect::get(object, &key.into()).ok();
    let read = || {
        let context = html.get_context("webgpu").ok()??;
        let config = get(&context, "getConfiguration")?
            .dyn_into::<js_sys::Function>()
            .ok()?
            .call0(&context)
            .ok()?;
        Some(
            get(&config, "format")? == "rgba16float"
                && get(&get(&config, "toneMapping")?, "mode")? == "extended",
        )
    };
    read().unwrap_or(false)
}

fn configure_range(
    surface: &wgpu::Surface<'_>,
    device: &wgpu::Device,
    html: &web_sys::HtmlCanvasElement,
    config: &mut wgpu::SurfaceConfiguration,
    extended: Option<&wgpu::Adapter>,
    standard: wgpu::TextureFormat,
) {
    if let Some(adapter) = extended
        && surface
            .get_capabilities(adapter)
            .format_capabilities
            .iter()
            .any(|caps| {
                caps.format == wgpu::TextureFormat::Rgba16Float
                    && caps
                        .color_spaces
                        .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB)
            })
    {
        config.format = wgpu::TextureFormat::Rgba16Float;
        config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgb;
        surface.configure(device, config);
        if extended_configured(html) {
            return;
        }
    }
    config.format = standard;
    config.color_space = wgpu::SurfaceColorSpace::Auto;
    surface.configure(device, config);
}

pub(super) struct Canvas {
    pub(super) clock: Option<super::refresh::Clock>,
    pub(super) copy_front: Option<Image>,
    resolve_front: Option<Image>,
    pub(super) html: web_sys::HtmlCanvasElement,
    pub(super) target: Rc<CanvasTarget>,
    pub(super) flip: Option<super::canvas_flip::FlipPump>,
    pipeline: wgpu::RenderPipeline,
    pipeline_format: wgpu::TextureFormat,
    converted: [std::cell::OnceCell<wgpu::RenderPipeline>; 2],
    transformed: Option<CanvasTransform>,
}

pub(super) struct CanvasTarget {
    html: web_sys::HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    config: RefCell<wgpu::SurfaceConfiguration>,
    extended: Option<wgpu::Adapter>,
    standard: wgpu::TextureFormat,
    opaque: wgpu::CompositeAlphaMode,
    supports_alpha: bool,
    output: Cell<Option<u64>>,
    pub(super) slices: RefCell<super::window_slices::WindowSlices>,
}

#[derive(Clone, Copy)]
#[repr(u32)]
enum Encoding {
    Display,
    Linear,
    Xr,
}

impl Encoding {
    fn for_image(image: &Image) -> Self {
        Self::for_format(image.format())
    }

    fn for_format(format: PixelFormat) -> Self {
        match format {
            PixelFormat::Typed(TypedFormat::Rgba16Float) => Self::Linear,
            PixelFormat::Typed(TypedFormat::Rgb10A2XrBias) => Self::Xr,
            _ => Self::Display,
        }
    }
}

type GammaRamp = Rc<[[u16; 256]; 3]>;

pub(super) struct CanvasTransform {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    params: [u32; 16],
    gamma: Option<GammaRamp>,
}

impl CanvasTransform {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let pipeline = super::composite::layer_pipeline(device, "present_display", format);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("display transform"),
            size: 64 + 256 * 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("display transform parameters"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            format,
            pipeline,
            uniform,
            bindings,
            params: [0; 16],
            gamma: None,
        }
    }

    fn update(
        &mut self,
        queue: &crate::webgpu::Queue,
        size: [u32; 2],
        encoding: Encoding,
        metadata: &FlipPresentation<'_>,
        clip: Option<Rect>,
    ) {
        let layout = metadata.layout;
        let gamma = metadata.gamma;
        let clip = clip.map_or([0; 4], |rect| {
            [rect.left, rect.top, rect.right, rect.bottom]
        });
        let params = [
            size[0],
            size[1],
            layout.source_extent[0],
            layout.source_extent[1],
            metadata.rotation,
            encoding as u32,
            u32::from(gamma.is_some()),
            metadata.alpha,
            layout.scale[0].to_bits(),
            layout.scale[1].to_bits(),
            layout.offset[0].to_bits(),
            layout.offset[1].to_bits(),
            clip[0],
            clip[1],
            clip[2],
            clip[3],
        ];
        if params != self.params {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&params));
            self.params = params;
        }
        if let Some(gamma) = gamma
            && self
                .gamma
                .as_ref()
                .is_none_or(|cached| !Rc::ptr_eq(cached, gamma))
        {
            let ramp: [[u32; 4]; 256] = std::array::from_fn(|i| {
                [
                    gamma[0][i].into(),
                    gamma[1][i].into(),
                    gamma[2][i].into(),
                    0,
                ]
            });
            queue.write_buffer(&self.uniform, 64, bytemuck::bytes_of(&ramp));
            self.gamma = Some(gamma.clone());
        }
    }
}

pub(super) fn submit_display(
    device: &wgpu::Device,
    queue: &crate::webgpu::Queue,
    frame: wgpu::SurfaceTexture,
    source: &wgpu::TextureView,
    source_format: PixelFormat,
    metadata: FlipPresentation<'_>,
    cache: &mut Option<CanvasTransform>,
) -> Result<()> {
    render_display(
        device,
        queue,
        &frame.texture,
        (source, source_format),
        metadata,
        cache,
        None,
    );
    queue.present(frame);
    Ok(())
}

pub(super) fn render_display(
    device: &wgpu::Device,
    queue: &crate::webgpu::Queue,
    target: &wgpu::Texture,
    source: (&wgpu::TextureView, PixelFormat),
    mut metadata: FlipPresentation<'_>,
    cache: &mut Option<CanvasTransform>,
    clip: Option<Rect>,
) {
    let (source, source_format) = source;
    let source_texture = source.texture();
    if metadata.scaling != 0 {
        let source_extent = if metadata.layout.source_extent == [0; 2] {
            [source_texture.width(), source_texture.height()]
        } else {
            metadata.layout.source_extent
        };
        let [sw, sh] = if matches!(metadata.rotation, 2 | 4) {
            [source_extent[1], source_extent[0]]
        } else {
            source_extent
        };
        let [w, h] = [target.width() as f32, target.height() as f32];
        let [sw, sh] = [sw as f32, sh as f32];
        let fit = if metadata.scaling == 2 {
            (w / sw).min(h / sh)
        } else {
            1.0
        };
        let [width, height] = [sw * fit, sh * fit];
        if metadata.scaling == 2 {
            metadata.layout.offset[0] += (w - width) * 0.5;
            metadata.layout.offset[1] += (h - height) * 0.5;
        }
        metadata.layout.scale[0] *= width / w;
        metadata.layout.scale[1] *= height / h;
    }
    let encoding = Encoding::for_format(source_format);
    if metadata.rotation <= 1
        && metadata.gamma.is_none()
        && metadata.layout.is_identity()
        && metadata.alpha != 2
        && clip.is_none()
        && matches!(encoding, Encoding::Display)
        && matches!(
            source_format,
            PixelFormat::Argb8888
                | PixelFormat::Abgr8888
                | PixelFormat::Argb8888Srgb
                | PixelFormat::Abgr8888Srgb
        )
        && target.usage().contains(wgpu::TextureUsages::COPY_DST)
        && source_texture.format() == target.format()
        && source_texture.size() == target.size()
    {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("DirectX identity present"),
        });
        encoder.copy_texture_to_texture(
            source_texture.as_image_copy(),
            target.as_image_copy(),
            target.size(),
        );
        queue.submit([encoder.finish()]);
        return;
    }
    if cache.as_ref().is_some_and(|p| p.format != target.format()) {
        *cache = None;
    }
    let transform = cache.get_or_insert_with(|| CanvasTransform::new(device, target.format()));
    transform.update(
        queue,
        [target.width(), target.height()],
        encoding,
        &metadata,
        clip,
    );
    let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("display transform source"),
        layout: &transform.pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(source),
        }],
    });
    let view = target.create_view(&Default::default());
    let [mut r, mut g, mut b, mut a] = metadata.background.map(f64::from);
    if metadata.alpha == 3 {
        a = 1.0;
    } else if metadata.alpha == 1 || metadata.alpha == 2 {
        r *= a;
        g *= a;
        b *= a;
    }
    let color = wgpu::Color { r, g, b, a };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("DirectX transformed present"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(attachment(&view, Some(color)))],
            ..Default::default()
        });
        pass.set_pipeline(&transform.pipeline);
        pass.set_bind_group(0, &bindings, &[]);
        pass.set_bind_group(1, &transform.bindings, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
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
        let encoding = Encoding::for_image(image);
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
            && canvas.target.extended.is_none()
            && canvas.target.supports_copy()
            && canvas.target.format() == gpu.texture.format()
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

    pub(super) fn present_transformed(
        &mut self,
        image: &Image,
        rotation: u32,
        gamma: Option<&GammaRamp>,
    ) -> Result<()> {
        if image.sample_count() != 1 || rotation > 4 {
            return Err(RenderError::InvalidCall);
        }
        let resident = self.realize(image, false)?;
        self.flush()?;
        let canvas = self.outputs.current_mut().ok_or(RenderError::Unsupported)?;
        let frame = canvas.acquire(&self.device, self.limits.max_texture_dimension_2d)?;
        submit_display(
            &self.device,
            &self.queue,
            frame,
            &resident.gpu.view,
            image.format(),
            FlipPresentation {
                interval: 0,
                restart: false,
                rotation,
                gamma,
                layout: Default::default(),
                alpha: 0,
                background: [0.0, 0.0, 0.0, 1.0],
                restricted_output: None,
                scaling: 0,
                window_lease: None,
                surface_lease: None,
                statistics: None,
            },
            &mut canvas.transformed,
        )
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
            let format = frame.texture.format();
            if canvas.pipeline_format != format {
                canvas.pipeline = self.shaders.pipeline(&self.device, format, None);
                canvas.pipeline_format = format;
                canvas.converted = Default::default();
            }
            let convert = |slot: usize, entry| {
                canvas.converted[slot].get_or_init(|| {
                    self.shaders
                        .presentation_pipeline(&self.device, canvas.target.format(), entry)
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
    pub(super) fn canvas(&self, window: Option<u64>) -> Option<&Canvas> {
        match window {
            Some(key) => self.windows.get(&key),
            None => self.primary.as_ref(),
        }
    }

    pub(super) fn current(&self) -> Option<&Canvas> {
        self.canvas(self.selected)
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

impl CanvasTarget {
    pub(super) fn supported_alpha(&self, alpha: u32) -> Result<()> {
        if matches!(alpha, 1 | 2) && !self.supports_alpha {
            Err(RenderError::Unsupported)
        } else {
            Ok(())
        }
    }

    pub(super) fn extent(&self) -> [u32; 2] {
        [self.html.width(), self.html.height()]
    }

    pub(super) fn virtual_output(&self) -> Option<u64> {
        self.output.get()
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.config.borrow().format
    }

    fn supports_copy(&self) -> bool {
        self.config
            .borrow()
            .usage
            .contains(wgpu::TextureUsages::COPY_DST)
    }

    pub(super) fn acquire(
        &self,
        device: &wgpu::Device,
        extent_limit: u32,
        alpha: u32,
    ) -> Result<wgpu::SurfaceTexture> {
        let (width, height) = (self.html.width(), self.html.height());
        if width == 0 || height == 0 {
            return Err(RenderError::WouldBlock);
        }
        if width > extent_limit || height > extent_limit {
            return Err(RenderError::InvalidCall);
        }
        self.supported_alpha(alpha)?;
        let alpha = if matches!(alpha, 1 | 2) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            self.opaque
        };
        let mut config = self.config.borrow_mut();
        if width != config.width || height != config.height || alpha != config.alpha_mode {
            config.width = width;
            config.height = height;
            config.alpha_mode = alpha;
            configure_range(
                &self.surface,
                device,
                &self.html,
                &mut config,
                self.extended.as_ref(),
                self.standard,
            );
        }
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => Ok(frame),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                Err(RenderError::WouldBlock)
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                configure_range(
                    &self.surface,
                    device,
                    &self.html,
                    &mut config,
                    self.extended.as_ref(),
                    self.standard,
                );
                Err(RenderError::WouldBlock)
            }
            _ => Err(RenderError::DeviceLost),
        }
    }
}

impl Canvas {
    fn acquire(&self, device: &wgpu::Device, extent_limit: u32) -> Result<wgpu::SurfaceTexture> {
        self.target.acquire(device, extent_limit, 0)
    }

    pub(super) fn configure(
        html: web_sys::HtmlCanvasElement,
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        shaders: &super::Shaders,
        range: CanvasRange,
    ) -> Result<Self> {
        let limit = device.limits().max_texture_dimension_2d;
        if html.width() > limit || html.height() > limit {
            return Err(RenderError::InvalidCall);
        }
        let mut config = surface
            .get_default_config(adapter, html.width().max(1), html.height().max(1))
            .ok_or(RenderError::Unsupported)?;
        let capabilities = surface.get_capabilities(adapter);
        config.usage |= capabilities.usages & wgpu::TextureUsages::COPY_DST;
        let supports_alpha = capabilities
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied);
        let clock = html
            .owner_document()
            .and_then(|document| document.default_view().map(|window| (document, window)))
            .map(|(document, window)| super::refresh::Clock::new(document, window))
            .transpose()?;
        let extended = (range == CanvasRange::ExtendedSrgb).then(|| adapter.clone());
        let standard = config.format;
        configure_range(
            &surface,
            device,
            &html,
            &mut config,
            extended.as_ref(),
            standard,
        );
        let pipeline_format = config.format;
        let pipeline = shaders.pipeline(device, pipeline_format, None);
        Ok(Self {
            clock,
            html: html.clone(),
            target: Rc::new(CanvasTarget {
                html,
                surface,
                opaque: config.alpha_mode,
                config: RefCell::new(config),
                extended,
                standard,
                supports_alpha,
                output: Cell::default(),
                slices: RefCell::default(),
            }),
            flip: None,
            pipeline,
            pipeline_format,
            converted: Default::default(),
            transformed: None,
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
        self.register_present_window_with_range(window, canvas, CanvasRange::Standard)
    }

    pub fn register_present_window_with_range(
        &mut self,
        window: u64,
        canvas: web_sys::HtmlCanvasElement,
        range: CanvasRange,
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
            range,
        )?;
        self.outputs.windows.insert(window, output);
        Ok(())
    }
    /// Resizing invalidates the old negotiation until the next acquisition.
    pub fn canvas_range(&self, window: Option<u64>) -> Option<CanvasRange> {
        self.live().ok()?;
        let target = &self.outputs.canvas(window)?.target;
        let config = target.config.borrow();
        if [config.width, config.height] != target.extent() {
            return None;
        }
        Some(
            if config.color_space == wgpu::SurfaceColorSpace::ExtendedSrgb {
                CanvasRange::ExtendedSrgb
            } else {
                CanvasRange::Standard
            },
        )
    }

    /// Associate a browser canvas with the virtual monitor identity used by DXGI restrictions.
    pub fn set_present_window_output(
        &mut self,
        window: Option<u64>,
        output: Option<u64>,
    ) -> Result<()> {
        self.live()?;
        if output == Some(0) {
            return Err(RenderError::InvalidCall);
        }
        let canvas = self
            .outputs
            .canvas(window)
            .ok_or(RenderError::InvalidCall)?;
        canvas.target.output.set(output);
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
