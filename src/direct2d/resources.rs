use super::*;
use crate::{
    dxgi,
    graphics::{self, Image, ImageError, PixelFormat, RenderError, Renderer},
};
use std::{cell::RefCell, rc::Weak};

impl From<ImageError> for Error {
    fn from(e: ImageError) -> Self {
        match e {
            ImageError::OutOfMemory => Self::OUT_OF_MEMORY,
            ImageError::InvalidLayout => Self::INVALID_ARGUMENT,
            _ => Self::WRONG_STATE,
        }
    }
}
impl From<RenderError> for Error {
    fn from(e: RenderError) -> Self {
        match e {
            RenderError::Unsupported => Self::UNSUPPORTED,
            RenderError::DeviceLost => Self::RECREATE_TARGET,
            RenderError::OutOfMemory => Self::OUT_OF_MEMORY,
            RenderError::InvalidCall => Self::INVALID_ARGUMENT,
            RenderError::WouldBlock => Self::WRONG_STATE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RenderingPriority {
    #[default]
    Normal,
    Low,
}

struct Resources {
    budget: Cell<u64>,
    glyph_budget: Cell<u64>,
    // Cached SVG command lists own their device. Keep the cache alive
    // through its contexts to avoid a Device -> CommandList -> Device cycle.
    glyphs: RefCell<Weak<RefCell<text::Strikes>>>,
    effects: RefCell<Weak<effects::Graph>>,
    priority: Cell<RenderingPriority>,
    admission: Cell<u64>,
    factory: Factory,
    device: dxgi::Device,
    limit: u32,
}

#[derive(Clone)]
pub struct Device(Rc<Resources>);

impl Factory {
    pub fn create_device(&self, device: &dxgi::Device, renderer: &impl Renderer) -> Result<Device> {
        device.check_renderer(renderer).map_err(device_error)?;
        Ok(Device(Rc::new(Resources {
            budget: Cell::new(256 * 1024 * 1024),
            glyph_budget: Cell::new(24 << 20),
            glyphs: Default::default(),
            effects: Default::default(),
            priority: Cell::default(),
            admission: Cell::default(),
            factory: self.clone(),
            device: device.clone(),
            limit: renderer.device_limits().texture_2d,
        })))
    }
}
impl Device {
    pub fn maximum_color_glyph_cache_memory(&self) -> u64 {
        self.0.glyph_budget.get()
    }
    pub fn set_maximum_color_glyph_cache_memory(&self, bytes: u64) {
        self.0.glyph_budget.set(bytes);
        if let Some(cache) = self.0.glyphs.borrow().upgrade() {
            cache.borrow_mut().set_budget(bytes);
        }
    }
    pub fn clear_color_glyph_cache(&self) {
        if let Some(cache) = self.0.glyphs.borrow().upgrade() {
            cache.borrow_mut().clear();
        }
    }
    pub(super) fn color_glyph_cache(&self) -> Rc<RefCell<text::Strikes>> {
        let mut slot = self.0.glyphs.borrow_mut();
        if let Some(cache) = slot.upgrade() {
            return cache;
        }
        let mut cache = text::Strikes::default();
        cache.set_budget(self.maximum_color_glyph_cache_memory());
        let cache = Rc::new(RefCell::new(cache));
        *slot = Rc::downgrade(&cache);
        cache
    }
    pub(super) fn effect_budget(&self) -> &Cell<u64> {
        &self.0.budget
    }
    pub(super) fn effect_graph(&self) -> Rc<effects::Graph> {
        let mut graph = self.0.effects.borrow_mut();
        if let Some(graph) = graph.upgrade() {
            return graph;
        }
        let arena = Rc::new(effects::Graph::default());
        *graph = Rc::downgrade(&arena);
        arena
    }
    pub(super) fn admit(&self) -> (u64, RenderingPriority) {
        let ticket = self.0.admission.get();
        self.0.admission.set(ticket.wrapping_add(1));
        (ticket, self.rendering_priority())
    }
    pub fn rendering_priority(&self) -> RenderingPriority {
        self.0.priority.get()
    }
    pub fn set_rendering_priority(&self, priority: RenderingPriority) {
        self.0.priority.set(priority);
    }
    pub fn factory(&self) -> &Factory {
        &self.0.factory
    }
    pub fn dxgi_device(&self) -> &dxgi::Device {
        &self.0.device
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn maximum_bitmap_size(&self) -> u32 {
        self.0.limit
    }
    pub(super) fn check(&self, renderer: &impl Renderer) -> Result<()> {
        self.0.device.check_renderer(renderer).map_err(device_error)
    }
    pub(crate) async fn synchronize(
        &self,
        renderer: &mut impl Renderer,
        image: &Image,
    ) -> Result<()> {
        self.check(renderer)?;
        if !image.cpu_is_current() {
            self.dxgi_device()
                .loss()
                .while_live(renderer.synchronize_image(image))
                .await??;
        }
        self.check(renderer)
    }
    pub(super) fn check_size(&self, [w, h]: [u32; 2]) -> Result<()> {
        if w == 0 || h == 0 || w > self.0.limit || h > self.0.limit {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
    pub(super) fn validate(&self, device: &Self) -> Result<()> {
        if self.same_object(device) {
            Ok(())
        } else {
            Err(Error::WRONG_RESOURCE_DOMAIN)
        }
    }
    pub fn create_bitmap(
        &self,
        size: [u32; 2],
        format: PixelFormat,
        alpha: AlphaMode,
        dpi: Point,
        data: Option<(&[u8], u32)>,
    ) -> Result<Bitmap> {
        self.0
            .device
            .check_live()
            .map_err(|_| Error::RECREATE_TARGET)?;
        self.check_size(size)?;
        validate(format, alpha, dpi)?;
        let [w, h] = size;
        let image = if data.is_some() {
            Image::new(w, h, format)?
        } else {
            Image::gpu_surface(w, h, format)?
        };
        let bitmap = Bitmap(Rc::new(Storage {
            device: self.clone(),
            options: 0,
            color: None,
            backing: Backing::Image(image),
            alpha,
            dpi,
        }));
        if let Some((bytes, pitch)) = data {
            bitmap.copy_from_memory([0, 0, w, h], bytes, pitch)?;
        }
        Ok(bitmap)
    }
    pub(super) fn glyph_bitmap(&self, image: Image) -> Bitmap {
        Bitmap(Rc::new(Storage {
            device: self.clone(),
            options: 0,
            color: None,
            backing: Backing::Glyph(image),
            alpha: AlphaMode::Premultiplied,
            dpi: [96.; 2],
        }))
    }

    pub fn from_surface(
        &self,
        surface: dxgi::BackBuffer,
        alpha: AlphaMode,
        dpi: Point,
    ) -> Result<Bitmap> {
        if !self.0.device.same_device(surface.device()) {
            return Err(Error::WRONG_RESOURCE_DOMAIN);
        }
        if !surface.render_target()
            || !surface.is_writable()
            || surface.image().sample_count() != 1
            || surface.direct_queue().is_some()
        {
            return Err(Error::INVALID_TARGET);
        }
        self.import_surface(Box::new(surface), alpha, dpi)
    }

    pub(crate) fn import_surface(
        &self,
        surface: Box<dyn BitmapSurface>,
        alpha: AlphaMode,
        dpi: Point,
    ) -> Result<Bitmap> {
        self.surface_view(surface, alpha, dpi, false)
    }

    // Typed video planes are read-only inputs to an image source. Keep
    // their formats out of ordinary bitmap creation and render targets.
    pub(crate) fn import_video_plane(&self, surface: Box<dyn BitmapSurface>) -> Result<Bitmap> {
        self.surface_view(surface, AlphaMode::Premultiplied, [96.; 2], true)
    }

    fn surface_view(
        &self,
        surface: Box<dyn BitmapSurface>,
        alpha: AlphaMode,
        dpi: Point,
        video: bool,
    ) -> Result<Bitmap> {
        if !self.0.device.same_device(surface.device()) {
            return Err(Error::WRONG_RESOURCE_DOMAIN);
        }
        let image = surface.image();
        if image.sample_count() != 1 {
            return Err(Error::INVALID_TARGET);
        }
        self.check_size([image.width(), image.height()])?;
        if video {
            if !matches!(
                image.format(),
                PixelFormat::R8Unorm
                    | PixelFormat::Rg8Unorm
                    | PixelFormat::Typed(
                        graphics::TypedFormat::R8Unorm
                            | graphics::TypedFormat::Rg8Unorm
                            | graphics::TypedFormat::Rgba8Unorm
                    )
            ) {
                return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
            }
        } else {
            validate(image.format(), alpha, dpi)?;
        }
        Ok(Bitmap(Rc::new(Storage {
            device: self.clone(),
            options: 0,
            color: None,
            backing: Backing::Surface(surface),
            alpha,
            dpi,
        })))
    }
}

fn validate(format: PixelFormat, alpha: AlphaMode, dpi: Point) -> Result<()> {
    if !valid_dpi(dpi) {
        return Err(Error::INVALID_ARGUMENT);
    }
    if !alpha.supported(format) {
        return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaMode {
    Premultiplied,
    Ignore,
    Straight,
}
impl AlphaMode {
    pub(crate) fn supported(self, format: PixelFormat) -> bool {
        match format {
            PixelFormat::Argb8888 | PixelFormat::Abgr8888 => self != Self::Straight,
            PixelFormat::A8Unorm => self != Self::Ignore,
            _ => false,
        }
    }
}

/// Retain the native surface identity, including its device and subresource,
/// independently of any guest interface pointer or individual bitmap view.
pub(crate) trait BitmapSurface: std::any::Any {
    fn device(&self) -> &dxgi::Device;
    fn image(&self) -> &Image;
    fn video_format(&self) -> Option<graphics::VideoFormat> {
        None
    }
    fn cpu_readable(&self) -> bool {
        false
    }
    fn accessible(&self, _writing: bool) -> bool {
        true
    }
}
impl BitmapSurface for dxgi::BackBuffer {
    fn device(&self) -> &dxgi::Device {
        self.device()
    }
    fn image(&self) -> &Image {
        self.image()
    }
}

enum Backing {
    Image(Image),
    Glyph(Image),
    // Resolve the current storage every draw. Sequential swap chains can rotate it.
    Surface(Box<dyn BitmapSurface>),
}
struct Storage {
    device: Device,
    backing: Backing,
    options: u32,
    color: Option<ColorContext>,
    alpha: AlphaMode,
    dpi: Point,
}

#[derive(Clone)]
pub struct Bitmap(Rc<Storage>);
impl Bitmap {
    pub(crate) const TARGET: u32 = 1;
    pub(crate) const CANNOT_DRAW: u32 = 2;
    pub(crate) const CPU_READ: u32 = 4;
    const READBACK: u32 = Self::CPU_READ | Self::CANNOT_DRAW;

    pub(crate) fn readback(&self) -> Result<ReadbackBitmap> {
        if self.options() != Self::READBACK {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(ReadbackBitmap(self.clone()))
    }
    pub(crate) fn with_properties(
        mut self,
        options: u32,
        color: Option<ColorContext>,
    ) -> Result<Self> {
        if options & Self::CPU_READ != 0
            && (options != Self::READBACK
                || matches!(&self.0.backing, Backing::Surface(s) if !s.cpu_readable()))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(c) = &color {
            self.device().validate(c.device())?;
        }
        let storage = Rc::get_mut(&mut self.0).ok_or(Error::WRONG_STATE)?;
        storage.options = options;
        storage.color = color;
        Ok(self)
    }
    pub fn color_context(&self) -> Option<&ColorContext> {
        self.0.color.as_ref()
    }
    pub fn options(&self) -> u32 {
        self.0.options
    }
    pub(crate) fn weak_native(&self) -> Weak<dyn std::any::Any> {
        Rc::<Storage>::downgrade(&self.0)
    }

    pub(crate) fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn device(&self) -> &Device {
        &self.0.device
    }
    pub fn dpi(&self) -> Point {
        self.0.dpi
    }
    pub fn alpha_mode(&self) -> AlphaMode {
        self.0.alpha
    }
    pub fn pixel_format(&self) -> PixelFormat {
        self.image().format()
    }
    pub fn pixel_size(&self) -> [u32; 2] {
        [self.image().width(), self.image().height()]
    }
    pub fn size(&self) -> Point {
        let size = self.pixel_size();
        std::array::from_fn(|i| size[i] as f32 * 96. / self.dpi()[i])
    }
    /// Give a freshly created bitmap a native texture identity before publication.
    pub(crate) fn with_surface(
        mut self,
        wrap: impl FnOnce(Image) -> Box<dyn BitmapSurface>,
    ) -> Result<Self> {
        let storage = Rc::get_mut(&mut self.0).ok_or(Error::WRONG_STATE)?;
        let Backing::Image(image) = &storage.backing else {
            return Err(Error::WRONG_STATE);
        };
        let surface = wrap(image.clone());
        if image.id() != surface.image().id()
            || !storage.device.dxgi_device().same_device(surface.device())
        {
            return Err(Error::WRONG_RESOURCE_DOMAIN);
        }
        storage.backing = Backing::Surface(surface);
        Ok(self)
    }
    pub(super) fn video_format(&self) -> Option<graphics::VideoFormat> {
        match &self.0.backing {
            Backing::Surface(surface) => surface.video_format(),
            Backing::Image(_) | Backing::Glyph(_) => None,
        }
    }
    pub(crate) fn surface(&self) -> Option<&dyn std::any::Any> {
        match &self.0.backing {
            Backing::Surface(surface) => Some(surface.as_ref()),
            Backing::Image(_) | Backing::Glyph(_) => None,
        }
    }
    pub fn storage_id(&self) -> u64 {
        self.image().id()
    }
    pub(crate) fn image(&self) -> &Image {
        match &self.0.backing {
            Backing::Image(i) | Backing::Glyph(i) => i,
            Backing::Surface(d) => d.image(),
        }
    }
    pub(super) fn acquire(&self) -> Result<Writer> {
        self.writable()?;
        Ok(Writer {
            _owner: self.clone(),
            _lease: self.image().reserve_overlay(true)?,
            id: self.storage_id(),
        })
    }
    fn check_surface(&self, writing: bool) -> Result<()> {
        if let Backing::Surface(surface) = &self.0.backing
            && !surface.accessible(writing)
        {
            return Err(Error::WRONG_STATE);
        }
        Ok(())
    }
    pub(super) fn readable(&self) -> Result<()> {
        self.check_surface(false)?;
        self.image()
            .overlay_readers()
            .ok_or(Error::BITMAP_BOUND_AS_TARGET)
            .map(drop)
    }
    pub(super) fn reader(&self) -> Result<Reader> {
        self.readable()?;
        Ok(Reader {
            owner: self.clone(),
            _lease: self.image().reserve_overlay(false)?,
        })
    }
    pub(crate) fn is_glyph_image(&self) -> bool {
        matches!(self.0.backing, Backing::Glyph(_))
    }

    fn writable(&self) -> Result<()> {
        if self.is_glyph_image() {
            return Err(Error::INVALID_TARGET);
        }
        self.check_surface(true)?;
        match self.image().overlay_readers() {
            Some(0) => Ok(()),
            Some(_) => Err(Error::WRONG_STATE),
            None => Err(Error::BITMAP_BOUND_AS_TARGET),
        }
    }
    pub async fn read_pixels(&self, renderer: &mut impl Renderer) -> Result<Vec<u8>> {
        let _lease = self.reader()?;
        let image = self.image().clone();
        self.device().synchronize(renderer, &image).await?;
        Ok(image.try_read(<[u8]>::to_vec)?)
    }
    fn region(&self, [l, t, r, b]: [u32; 4]) -> Result<graphics::Rect> {
        let [w, h] = self.pixel_size();
        if l >= r || t >= b || r > w || b > h {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(graphics::Rect {
            left: l,
            top: t,
            right: r,
            bottom: b,
        })
    }
    pub fn copy_from_memory(&self, dst: [u32; 4], bytes: &[u8], pitch: u32) -> Result<()> {
        self.writable()?;
        let rect = self.region(dst)?;
        let pitch = pitch as usize;
        let bpp = self.pixel_format().bytes_per_pixel() as usize;
        let n = (rect.right - rect.left) as usize * bpp;
        let rows = (rect.bottom - rect.top) as usize;
        if pitch < n
            || (rows - 1)
                .checked_mul(pitch)
                .and_then(|v| v.checked_add(n))
                .is_none_or(|v| v > bytes.len())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let stride = self.image().pitch() as usize;
        // Replacing every pixel never needs a readback of the retired GPU revision.
        if rect == self.image().bounds() && stride == n {
            if pitch == n {
                return self
                    .image()
                    .replace_bytes(&bytes[..rows * n])
                    .map_err(Error::from);
            }
            if !self.image().cpu_is_current() {
                let mut packed = Vec::new();
                packed
                    .try_reserve_exact(rows * n)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for row in bytes.chunks(pitch).take(rows) {
                    packed.extend_from_slice(&row[..n]);
                }
                return self.image().replace_bytes(&packed).map_err(Error::from);
            }
        }
        let start = rect.top as usize * stride + rect.left as usize * bpp;
        self.image().write_region(rect, |data| {
            for y in 0..rows {
                data[start + y * stride..][..n].copy_from_slice(&bytes[y * pitch..][..n]);
            }
        })?;
        Ok(())
    }
    pub fn copy_from_bitmap(
        &self,
        renderer: &mut impl Renderer,
        dst: [u32; 2],
        source: &Bitmap,
        src: [u32; 4],
    ) -> Result<()> {
        let rect = self.copy_region(renderer, dst, source, src)?;
        // A mapped readback cannot participate in either side of a copy.
        if source.options() == Self::READBACK {
            source.writable()?;
        } else {
            source.readable()?;
        }
        self.copy_pixels(renderer, dst, source, rect)
    }
    pub fn copy_from_render_target(
        &self,
        renderer: &mut impl Renderer,
        dst: [u32; 2],
        source: &mut RenderTarget,
        src: [u32; 4],
    ) -> Result<()> {
        let bitmap = source.target().ok_or(Error::INVALID_TARGET)?;
        let rect = self.copy_region(renderer, dst, &bitmap, src)?;
        source.prepare_copy(renderer)?;
        self.copy_pixels(renderer, dst, &bitmap, rect)
    }
    fn copy_region(
        &self,
        renderer: &impl Renderer,
        [x, y]: [u32; 2],
        source: &Bitmap,
        src: [u32; 4],
    ) -> Result<graphics::Rect> {
        self.device().validate(source.device())?;
        self.device().check(renderer)?;
        let rect = source.region(src)?;
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        self.region([
            x,
            y,
            x.checked_add(w).ok_or(Error::INVALID_ARGUMENT)?,
            y.checked_add(h).ok_or(Error::INVALID_ARGUMENT)?,
        ])?;
        if source.pixel_format() != self.pixel_format() || source.alpha_mode() != self.alpha_mode()
        {
            return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
        }
        Ok(rect)
    }
    fn copy_pixels(
        &self,
        renderer: &mut impl Renderer,
        [x, y]: [u32; 2],
        source: &Bitmap,
        rect: graphics::Rect,
    ) -> Result<()> {
        self.writable()?;
        if self.storage_id() == source.storage_id() {
            let stage = Image::gpu_surface(
                rect.right - rect.left,
                rect.bottom - rect.top,
                self.pixel_format(),
            )?;
            renderer.copy_rect(source.image(), rect, &stage, 0, 0)?;
            renderer.copy_rect(&stage, stage.bounds(), self.image(), x, y)?;
        } else {
            renderer.copy_rect(source.image(), rect, self.image(), x, y)?;
        }
        Ok(())
    }
}

pub(super) struct Writer {
    _owner: Bitmap,
    _lease: graphics::OverlayLease,
    pub id: u64,
}
pub(super) struct Reader {
    owner: Bitmap,
    _lease: graphics::OverlayLease,
}

/// CPU_READ | CANNOT_DRAW. Only copy and read mapping operations can access
/// this allocation. A read grant cannot be rebound as a renderer source.
#[derive(Clone)]
pub struct ReadbackBitmap(Bitmap);

pub struct MappedBitmap(Reader);

impl Device {
    pub fn create_readback_bitmap(
        &self,
        size: [u32; 2],
        format: PixelFormat,
        alpha: AlphaMode,
        dpi: Point,
    ) -> Result<ReadbackBitmap> {
        self.create_bitmap(size, format, alpha, dpi, None)?
            .with_properties(Bitmap::READBACK, None)?
            .readback()
    }
}
impl ReadbackBitmap {
    pub fn pixel_size(&self) -> [u32; 2] {
        self.0.pixel_size()
    }
    pub fn copy_from_bitmap(
        &self,
        renderer: &mut impl Renderer,
        position: [u32; 2],
        source: &Bitmap,
        rect: [u32; 4],
    ) -> Result<()> {
        self.0.copy_from_bitmap(renderer, position, source, rect)
    }
    pub fn copy_from_render_target(
        &self,
        renderer: &mut impl Renderer,
        position: [u32; 2],
        source: &mut RenderTarget,
        rect: [u32; 4],
    ) -> Result<()> {
        self.0
            .copy_from_render_target(renderer, position, source, rect)
    }
    pub async fn map_read(&self, renderer: &mut impl Renderer) -> Result<MappedBitmap> {
        // Exclude competing maps before the first suspension. Canceling this
        // future releases the same grant as dropping a completed mapping.
        self.0.writable()?;
        let grant = MappedBitmap(self.0.reader()?);
        let image = self.0.image();
        self.0
            .device()
            .synchronize(renderer, image)
            .await
            .map_err(map_error)?;
        image.try_read(|_| ())?;
        Ok(grant)
    }
}
fn device_error(error: dxgi::Error) -> Error {
    if error == dxgi::Error::INVALID_CALL {
        Error::INVALID_ARGUMENT
    } else {
        Error::RECREATE_TARGET
    }
}
fn map_error(error: Error) -> Error {
    if error == Error::RECREATE_TARGET {
        Error::DEVICE_LOST
    } else {
        error
    }
}
impl MappedBitmap {
    pub fn pitch(&self) -> u32 {
        self.0.owner.image().pitch()
    }
    pub fn read<T>(&self, read: impl FnOnce(&[u8]) -> T) -> Result<T> {
        Ok(self.0.owner.image().try_read(read)?)
    }
    pub fn unmap(self) {}
}

#[test]
fn loss_or_dropped_future_releases_a_suspended_map() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    struct Stalled;
    impl Renderer for Stalled {
        fn clear(&mut self, _: graphics::Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: graphics::Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        async fn synchronize_image(&mut self, _: &Image) -> std::result::Result<(), RenderError> {
            std::future::pending().await
        }
    }
    let (_, d, _) = super::tests::setup();
    let staging = d
        .create_readback_bitmap(
            [4, 2],
            PixelFormat::Abgr8888,
            AlphaMode::Premultiplied,
            [96.; 2],
        )
        .unwrap();
    staging.0.image().mark_gpu_write();
    let mut gpu = Stalled;
    let mut cx = Context::from_waker(Waker::noop());
    let mut pending = Box::pin(staging.map_read(&mut gpu));
    assert!(pending.as_mut().poll(&mut cx).is_pending());
    assert_eq!(staging.0.writable(), Err(Error::WRONG_STATE));
    drop(pending);
    assert_eq!(staging.0.writable(), Ok(()));
    let mut pending = Box::pin(staging.map_read(&mut gpu));
    assert!(pending.as_mut().poll(&mut cx).is_pending());
    d.dxgi_device().loss().report();
    assert!(matches!(
        pending.as_mut().poll(&mut cx),
        Poll::Ready(Err(Error::DEVICE_LOST))
    ));
    assert_eq!(staging.0.writable(), Ok(()));
}
