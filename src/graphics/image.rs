use super::{VideoMemory, VideoReservation, memory::ImageBudget};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Index8,
    Rgb555,
    Rgb565,
    Bgr24,
    Xrgb8888,
    Argb8888,
    Z16,
    Z24S8,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Index8 => 1,
            Self::Rgb555 | Self::Rgb565 | Self::Z16 => 2,
            Self::Bgr24 => 3,
            Self::Xrgb8888 | Self::Argb8888 | Self::Z24S8 => 4,
        }
    }

    pub const fn is_depth(self) -> bool {
        matches!(self, Self::Z16 | Self::Z24S8)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    InvalidLayout,
    OutOfMemory,
    ReadbackRequired,
    Busy,
}

/// A particular storage allocation. A DirectDraw flip changes the surface's
/// reference to this object; it never changes the meaning of a retained image.
#[derive(Clone, Debug)]
pub struct Image(Rc<Storage>);

#[derive(Clone, Debug)]
pub struct WeakImage(Weak<Storage>);

impl WeakImage {
    pub fn upgrade(&self) -> Option<Image> {
        self.0.upgrade().map(Image)
    }
}

struct Storage {
    budget: Option<ImageBudget>,
    id: u64,
    width: u32,
    height: u32,
    pitch: u32,
    format: PixelFormat,
    revision: Cell<u64>,
    cpu_current: Cell<bool>,
    leased: Cell<bool>,
    bytes: RefCell<Vec<u8>>,
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("revision", &self.revision.get())
            .finish()
    }
}

impl Image {
    pub fn new(width: u32, height: u32, format: PixelFormat) -> Result<Self, ImageError> {
        let pitch = width
            .checked_mul(format.bytes_per_pixel())
            .and_then(|row| row.checked_next_multiple_of(4))
            .ok_or(ImageError::InvalidLayout)?;
        Self::with_pitch(width, height, format, pitch)
    }

    pub fn with_pitch(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
    ) -> Result<Self, ImageError> {
        Self::allocate(width, height, format, pitch, None)
    }

    pub(crate) fn with_video_memory(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
        pool: &VideoMemory,
        managed: bool,
    ) -> Result<Self, ImageError> {
        let budget = ImageBudget::new(pool, u64::from(pitch) * u64::from(height), managed)?;
        Self::allocate(width, height, format, pitch, Some(budget))
    }

    pub fn reserve_video_memory(&self) -> Result<Option<VideoReservation>, ImageError> {
        self.0.budget.as_ref().map(ImageBudget::reserve).transpose()
    }

    fn allocate(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
        budget: Option<ImageBudget>,
    ) -> Result<Self, ImageError> {
        let length = Self::byte_len(width, height, format, pitch)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| ImageError::OutOfMemory)?;
        bytes.resize(length, 0);
        Self::from_parts(width, height, format, pitch, bytes, budget)
    }

    fn byte_len(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
    ) -> Result<usize, ImageError> {
        let row = width
            .checked_mul(format.bytes_per_pixel())
            .ok_or(ImageError::InvalidLayout)?;
        if width == 0 || height == 0 || pitch < row {
            return Err(ImageError::InvalidLayout);
        }
        (pitch as usize)
            .checked_mul(height as usize)
            .ok_or(ImageError::InvalidLayout)
    }
    pub fn from_bytes(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
        bytes: Vec<u8>,
    ) -> Result<Self, ImageError> {
        if Self::byte_len(width, height, format, pitch)? != bytes.len() {
            return Err(ImageError::InvalidLayout);
        }
        Self::from_parts(width, height, format, pitch, bytes, None)
    }

    fn from_parts(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
        bytes: Vec<u8>,
        budget: Option<ImageBudget>,
    ) -> Result<Self, ImageError> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| ImageError::OutOfMemory)?;
        Ok(Self(Rc::new(Storage {
            budget,
            id,
            width,
            height,
            pitch,
            format,
            revision: Cell::new(0),
            cpu_current: Cell::new(true),
            leased: Cell::new(false),
            bytes: RefCell::new(bytes),
        })))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn width(&self) -> u32 {
        self.0.width
    }
    pub fn height(&self) -> u32 {
        self.0.height
    }
    pub fn pitch(&self) -> u32 {
        self.0.pitch
    }
    pub fn format(&self) -> PixelFormat {
        self.0.format
    }
    pub fn revision(&self) -> u64 {
        self.0.revision.get()
    }
    pub fn cpu_is_current(&self) -> bool {
        self.0.cpu_current.get()
    }
    pub fn downgrade(&self) -> WeakImage {
        WeakImage(Rc::downgrade(&self.0))
    }

    pub(crate) fn try_lease(&self) -> bool {
        self.0.bytes.try_borrow_mut().is_ok() && !self.0.leased.replace(true)
    }
    pub(crate) fn release_lease(&self) {
        self.0.leased.set(false);
    }
    pub fn leased(&self) -> bool {
        self.0.leased.get()
    }

    pub fn try_read<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Result<R, ImageError> {
        if self.leased() {
            return Err(ImageError::Busy);
        }
        if !self.cpu_is_current() {
            return Err(ImageError::ReadbackRequired);
        }
        let bytes = self.0.bytes.try_borrow().map_err(|_| ImageError::Busy)?;
        Ok(f(&bytes))
    }

    pub fn try_write<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> Result<R, ImageError> {
        if self.leased() {
            return Err(ImageError::Busy);
        }
        if !self.cpu_is_current() {
            return Err(ImageError::ReadbackRequired);
        }
        let mut bytes = self
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        self.advance_revision();
        Ok(f(&mut bytes))
    }

    /// Replace the complete native allocation, including pitch padding.
    pub fn replace_bytes(&self, bytes: &[u8]) -> Result<(), ImageError> {
        if self.leased() {
            return Err(ImageError::Busy);
        }
        let mut dst = self
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        if dst.len() != bytes.len() {
            return Err(ImageError::InvalidLayout);
        }
        dst.copy_from_slice(bytes);
        self.advance_revision();
        self.0.cpu_current.set(true);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn read<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        self.try_read(f)
            .expect("image CPU read must be synchronized")
    }

    #[cfg(test)]
    pub(crate) fn write<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> R {
        self.try_write(f)
            .expect("image CPU write must be synchronized")
    }

    fn advance_revision(&self) -> u64 {
        let revision = self
            .revision()
            .checked_add(1)
            .expect("exhausted image revisions");
        self.0.revision.set(revision);
        revision
    }

    pub(crate) fn mark_gpu_write(&self) -> u64 {
        self.0.cpu_current.set(false);
        self.advance_revision()
    }

    /// Install a completed transfer only while its original contents are current.
    pub(crate) fn accept_readback(&self, revision: u64, mut bytes: Vec<u8>) -> bool {
        if self.revision() != revision || self.cpu_is_current() {
            return false;
        }
        let Ok(mut data) = self.0.bytes.try_borrow_mut() else {
            return false;
        };
        if bytes.len() != data.len() {
            return false;
        }
        let pitch = self.pitch() as usize;
        let used = (self.width() * self.format().bytes_per_pixel()) as usize;
        if used < pitch {
            for (dest, old) in bytes.chunks_exact_mut(pitch).zip(data.chunks_exact(pitch)) {
                dest[used..].copy_from_slice(&old[used..]);
            }
        }
        *data = bytes;
        self.0.cpu_current.set(true);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_readbacks_never_overwrite_a_newer_producer() {
        let image = Image::new(1, 1, PixelFormat::Bgr24).unwrap();
        let alias = image.clone();
        assert_eq!(image.pitch(), 4);
        assert!(image.try_lease());
        assert!(!alias.try_lease());
        assert_eq!(alias.try_read(|_| ()), Err(ImageError::Busy));
        assert_eq!(alias.try_write(|_| ()), Err(ImageError::Busy));
        alias.release_lease();
        let first = image.mark_gpu_write();
        let next = alias.mark_gpu_write();
        assert_eq!(image.try_read(|_| ()), Err(ImageError::ReadbackRequired));
        assert!(!alias.accept_readback(first, vec![1; 4]));
        assert!(!alias.accept_readback(next, vec![2; 3]));
        assert!(alias.accept_readback(next, vec![2; 4]));
        assert_eq!(image.try_read(|p| p[3]), Ok(0));
        let previous = image.mark_gpu_write();
        assert_eq!(image.replace_bytes(&[4; 3]), Err(ImageError::InvalidLayout));
        assert_eq!(image.revision(), previous);
        image.replace_bytes(&[3; 4]).unwrap();
        assert!(!image.accept_readback(previous, vec![9; 4]));
        image.write(|p| p[0] = 3);
        assert!(!image.accept_readback(next, vec![2; 4]));
        assert_eq!(image.read(|p| p[0]), 3);
    }
}
