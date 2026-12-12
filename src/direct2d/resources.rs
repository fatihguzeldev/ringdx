use super::*;
use crate::{
    dxgi,
    graphics::{self, Image, ImageError, PixelFormat, RenderError, Renderer},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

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
    priority: Cell<RenderingPriority>,
    factory: Factory,
    device: dxgi::Device,
    limit: u32,
    writers: RefCell<HashSet<u64>>,
    readers: RefCell<HashMap<u64, usize>>,
}

#[derive(Clone)]
pub struct Device(Rc<Resources>);

impl Factory {
    pub fn create_device(&self, device: &dxgi::Device, renderer: &impl Renderer) -> Result<Device> {
        device.check_renderer(renderer).map_err(device_error)?;
        Ok(Device(Rc::new(Resources {
            priority: Cell::default(),
            factory: self.clone(),
            device: device.clone(),
            limit: renderer.device_limits().texture_2d,
            writers: RefCell::default(),
            readers: RefCell::default(),
        })))
    }
}
impl Device {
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
    async fn synchronize(&self, renderer: &mut impl Renderer, image: &Image) -> Result<()> {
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
        validate(format, dpi)?;
        let [w, h] = size;
        let image = if data.is_some() {
            Image::new(w, h, format)?
        } else {
            Image::gpu_surface(w, h, format)?
        };
        let bitmap = Bitmap(Rc::new(Storage {
            device: self.clone(),
            backing: Backing::Image(image),
            alpha,
            dpi,
        }));
        if let Some((bytes, pitch)) = data {
            bitmap.copy_from_memory([0, 0, w, h], bytes, pitch)?;
        }
        Ok(bitmap)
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
        self.check_size(surface.extent())?;
        validate(surface.image().format(), dpi)?;
        Ok(Bitmap(Rc::new(Storage {
            device: self.clone(),
            backing: Backing::Dxgi(surface),
            alpha,
            dpi,
        })))
    }
}

fn validate(format: PixelFormat, dpi: Point) -> Result<()> {
    if !valid_dpi(dpi) {
        return Err(Error::INVALID_ARGUMENT);
    }
    if !matches!(format, PixelFormat::Argb8888 | PixelFormat::Abgr8888) {
        return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaMode {
    Premultiplied,
    Ignore,
}

enum Backing {
    Image(Image),
    // Resolve the current storage every draw. Sequential swap chains can rotate it.
    Dxgi(dxgi::BackBuffer),
}
struct Storage {
    device: Device,
    backing: Backing,
    alpha: AlphaMode,
    dpi: Point,
}

#[derive(Clone)]
pub struct Bitmap(Rc<Storage>);
impl Bitmap {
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
    pub fn storage_id(&self) -> u64 {
        self.image().id()
    }
    pub(super) fn image(&self) -> &Image {
        match &self.0.backing {
            Backing::Image(i) => i,
            Backing::Dxgi(d) => d.image(),
        }
    }
    pub(super) fn acquire(&self) -> Result<Writer> {
        let id = self.storage_id();
        let device = self.device();
        self.writable()?;
        if !device.0.writers.borrow_mut().insert(id) {
            return Err(Error::BITMAP_BOUND_AS_TARGET);
        }
        Ok(Writer {
            owner: self.clone(),
            id,
        })
    }
    pub(super) fn readable(&self) -> Result<()> {
        if self
            .device()
            .0
            .writers
            .borrow()
            .contains(&self.storage_id())
        {
            return Err(Error::BITMAP_BOUND_AS_TARGET);
        }
        Ok(())
    }
    pub(super) fn reader(&self) -> Result<Reader> {
        self.readable()?;
        let id = self.storage_id();
        *self.device().0.readers.borrow_mut().entry(id).or_default() += 1;
        Ok(Reader {
            owner: self.clone(),
            id,
        })
    }
    fn writable(&self) -> Result<()> {
        self.readable()?;
        if self
            .device()
            .0
            .readers
            .borrow()
            .contains_key(&self.storage_id())
        {
            return Err(Error::WRONG_STATE);
        }
        Ok(())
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
        let n = (rect.right - rect.left) as usize * 4;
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
        let start = rect.top as usize * stride + rect.left as usize * 4;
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
        [x, y]: [u32; 2],
        source: &Bitmap,
        src: [u32; 4],
    ) -> Result<()> {
        self.device().validate(source.device())?;
        self.device().check(renderer)?;
        self.writable()?;
        source.readable()?;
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
        if self.storage_id() == source.storage_id() {
            let stage = Image::gpu_surface(w, h, self.pixel_format())?;
            renderer.copy_rect(source.image(), rect, &stage, 0, 0)?;
            renderer.copy_rect(&stage, stage.bounds(), self.image(), x, y)?;
        } else {
            renderer.copy_rect(source.image(), rect, self.image(), x, y)?;
        }
        Ok(())
    }
}

pub(super) struct Writer {
    owner: Bitmap,
    pub id: u64,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.owner.device().0.writers.borrow_mut().remove(&self.id);
    }
}

pub(super) struct Reader {
    owner: Bitmap,
    id: u64,
}
impl Drop for Reader {
    fn drop(&mut self) {
        let mut readers = self.owner.device().0.readers.borrow_mut();
        let count = readers.get_mut(&self.id).unwrap();
        *count -= 1;
        if *count == 0 {
            readers.remove(&self.id);
        }
    }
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
        self.create_bitmap(size, format, alpha, dpi, None)
            .map(ReadbackBitmap)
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
