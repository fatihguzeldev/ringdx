#[path = "caller_memory.rs"]
mod caller_memory;
use caller_memory::CallerBacking;
pub use caller_memory::CallerImageMemory;
#[path = "image_lock.rs"]
mod image_lock;
use super::{
    CompressedFormat, Rect, TypedFormat, VideoFormat, VideoMemory, VideoReservation,
    memory::ImageBudget,
};
pub(crate) use image_lock::ImageMapping;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum PackedRgbFormat {
    R8G8B8G8Unorm = 68,
    G8R8G8B8Unorm = 69,
}

impl PackedRgbFormat {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn rgba_pair(self, [a, b, c, d]: [u8; 4]) -> [[u8; 4]; 2] {
        let [r, g0, g1, b] = match self {
            Self::R8G8B8G8Unorm => [a, b, d, c],
            Self::G8R8G8B8Unorm => [b, a, c, d],
        };
        [[r, g0, b, 255], [r, g1, b, 255]]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Index8,
    Rgb555,
    Rgb565,
    Bgr24,
    Xrgb8888,
    Argb8888,
    Abgr8888,
    Xrgb8888Srgb,
    Argb8888Srgb,
    Abgr8888Srgb,
    R8Unorm,
    Rg8Unorm,
    A8Unorm,
    Compressed(CompressedFormat),
    PackedRgb(PackedRgbFormat),
    Typed(TypedFormat),
    Video(VideoFormat),
    V8U8,
    L6V5U5,
    Z16Lockable,
    Z32FloatLockable,
    Z32Lockable,
    Stencil8Lockable,
    Z16,
    Z24S8,
    Z32Float,
    Z32FloatS8,
}

impl PixelFormat {
    /// Returns zero for block-encoded formats and video resource descriptors.
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Compressed(_) | Self::PackedRgb(_) | Self::Video(_) => 0,
            Self::Z32FloatS8 => 8,
            Self::Typed(format) => format.bytes_per_pixel(),
            Self::Index8 | Self::Stencil8Lockable | Self::R8Unorm | Self::A8Unorm => 1,
            Self::Rgb555
            | Self::Rgb565
            | Self::Rg8Unorm
            | Self::V8U8
            | Self::L6V5U5
            | Self::Z16
            | Self::Z16Lockable => 2,
            Self::Bgr24 => 3,
            Self::Xrgb8888
            | Self::Argb8888
            | Self::Abgr8888
            | Self::Xrgb8888Srgb
            | Self::Argb8888Srgb
            | Self::Abgr8888Srgb
            | Self::Z24S8
            | Self::Z32Float
            | Self::Z32FloatLockable
            | Self::Z32Lockable => 4,
        }
    }

    pub const fn block_extent(self) -> u32 {
        match self {
            Self::Compressed(_) => 4,
            Self::PackedRgb(_) => 2,
            _ => 1,
        }
    }

    const fn block_height(self) -> u32 {
        if matches!(self, Self::Compressed(_)) {
            4
        } else {
            1
        }
    }

    pub const fn block_bytes(self) -> u32 {
        match self {
            Self::Compressed(format) => format.block_bytes(),
            Self::PackedRgb(_) => 4,
            _ => self.bytes_per_pixel(),
        }
    }

    pub(crate) const fn row_bytes(self, width: u32) -> Option<u32> {
        if matches!(self, Self::Video(_)) {
            // Video resources allocate their physical planes as separate images.
            return None;
        }
        width
            .div_ceil(self.block_extent())
            .checked_mul(self.block_bytes())
    }

    pub(crate) const fn rows(self, height: u32) -> u32 {
        height.div_ceil(self.block_height())
    }

    pub(crate) fn bgra(self, pixel: &[u8], palette: &[u8]) -> Option<[u8; 4]> {
        Some(match self {
            Self::Index8 => {
                let at = usize::from(pixel[0]) * 4;
                palette.get(at..at + 4)?.try_into().ok()?
            }
            Self::Rgb555 | Self::Rgb565 => {
                let n = u32::from(u16::from_le_bytes([pixel[0], pixel[1]]));
                let g = if self == Self::Rgb565 { 6 } else { 5 };
                let component = |shift: u32, bits: u32| {
                    let mask = (1u32 << bits) - 1;
                    ((((n >> shift) & mask) * 255 + mask / 2) / mask) as u8
                };
                [component(0, 5), component(5, g), component(5 + g, 5), 255]
            }
            Self::Bgr24 | Self::Xrgb8888 | Self::Xrgb8888Srgb => {
                [pixel[0], pixel[1], pixel[2], 255]
            }
            Self::Argb8888 | Self::Argb8888Srgb => pixel.try_into().ok()?,
            Self::Abgr8888 | Self::Abgr8888Srgb => [pixel[2], pixel[1], pixel[0], pixel[3]],
            Self::R8Unorm => [0, 0, pixel[0], 255],
            Self::Rg8Unorm => [0, pixel[1], pixel[0], 255],
            Self::A8Unorm => [0, 0, 0, pixel[0]],
            _ => return None,
        })
    }

    pub const fn is_srgb(self) -> bool {
        match self {
            Self::Compressed(format) => format.is_srgb(),
            _ => matches!(
                self,
                Self::Xrgb8888Srgb | Self::Argb8888Srgb | Self::Abgr8888Srgb
            ),
        }
    }

    pub(crate) const fn rgba8_target(self) -> bool {
        matches!(
            self,
            Self::Argb8888
                | Self::Abgr8888
                | Self::Xrgb8888
                | Self::Argb8888Srgb
                | Self::Abgr8888Srgb
                | Self::Xrgb8888Srgb
                | Self::R8Unorm
                | Self::Rg8Unorm
                | Self::A8Unorm
        )
    }

    /// Present RGBA channels after decoding normalized 8-bit color views.
    pub(crate) fn unorm8_channels(self) -> Option<u8> {
        use CompressedFormat::*;
        Some(match self {
            Self::R8Unorm | Self::Compressed(Bc4Unorm) => 0x1,
            Self::Rg8Unorm | Self::Compressed(Bc5Unorm) => 0x3,
            Self::Xrgb8888 | Self::Xrgb8888Srgb => 0x7,
            Self::A8Unorm => 0x8,
            Self::Argb8888
            | Self::Argb8888Srgb
            | Self::Abgr8888
            | Self::Abgr8888Srgb
            | Self::Compressed(
                Bc1Unorm | Bc1UnormSrgb | Bc2Unorm | Bc2UnormSrgb | Bc3Unorm | Bc3UnormSrgb
                | Bc7Unorm | Bc7UnormSrgb,
            ) => 0xf,
            _ => return None,
        })
    }

    /// Missing channels are supplied by the selector. Keep the entire
    /// family's range available in shared sampler borders and load defaults.
    pub(crate) fn indexed_sampling(self) -> (Self, u8) {
        use TypedFormat::{Rgba8Snorm, Rgba8Unorm, Rgba16Snorm, Rgba16Unorm};
        // Mixed planes are decoded separately before sampling. Normalized
        // widths share border ranges, while signed and unsigned stay distinct.
        match self {
            Self::Typed(format) => {
                let (family, channels) = format.sampling_layout();
                let sampler = match family {
                    Rgba8Unorm | Rgba16Unorm => Self::Abgr8888,
                    Rgba16Snorm => Self::Typed(Rgba8Snorm),
                    _ => Self::Typed(family),
                };
                (sampler, channels)
            }
            Self::Compressed(CompressedFormat::Bc4Snorm) => (Self::Typed(Rgba8Snorm), 1),
            Self::Compressed(CompressedFormat::Bc5Snorm) => (Self::Typed(Rgba8Snorm), 3),
            Self::Compressed(CompressedFormat::Bc6hSf16) => {
                (Self::Typed(TypedFormat::Rgba16Float), 7)
            }
            Self::Compressed(CompressedFormat::Bc6hUf16) | Self::PackedRgb(_) => (self, 7),
            _ => self
                .unorm8_channels()
                .map_or((self, 0xf), |channels| (Self::Abgr8888, channels)),
        }
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn sampling_format(self, indexed: bool) -> Self {
        if indexed {
            self.indexed_sampling().0
        } else {
            self
        }
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn shares_indexed_sampling(self, other: Self) -> bool {
        self == other || self.sampling_format(true) == other.sampling_format(true)
    }

    pub const fn is_bump(self) -> bool {
        matches!(self, Self::V8U8 | Self::L6V5U5)
    }

    // Encode signed deltas affinely before WebGPU filters them. Decoding the
    // filtered value is linear, including across the sign bit and mip levels.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn bump_bgra(self, pixel: &[u8]) -> Option<[u8; 4]> {
        match self {
            Self::V8U8 => {
                let signed = |v: u8| ((v as i8).max(-127) as i16 + 127) as u8;
                Some([255, signed(pixel[1]), signed(pixel[0]), 255])
            }
            Self::L6V5U5 => {
                let texel = u16::from_le_bytes(*pixel.first_chunk::<2>()?);
                let signed = |v: u16| {
                    let v = ((v as i16 & 31) << 11) >> 11;
                    ((v.max(-15) + 15) * 8) as u8
                };
                Some([
                    ((texel >> 10) * 4) as u8,
                    signed(texel >> 5),
                    signed(texel),
                    255,
                ])
            }
            _ => None,
        }
    }
    /// Scalar comparison SRVs quantize the reference to this UNORM width.
    /// Floating-point views preserve the reference unchanged.
    pub(crate) fn comparison_unorm_bits(self) -> Option<u32> {
        match self {
            Self::Z16 | Self::Typed(TypedFormat::R16Unorm) => Some(16),
            Self::Z24S8 => Some(24),
            Self::Z32Float | Self::Z32FloatS8 | Self::Typed(TypedFormat::R32Float) => Some(0),
            _ => None,
        }
    }

    pub const fn is_depth(self) -> bool {
        self.attachment_depth() || self.lockable_plane()
    }
    pub const fn lockable_plane(self) -> bool {
        matches!(
            self,
            Self::Z16Lockable | Self::Z32FloatLockable | Self::Z32Lockable | Self::Stencil8Lockable
        )
    }
    pub const fn has_stencil(self) -> bool {
        matches!(self, Self::Z24S8 | Self::Z32FloatS8)
    }

    pub(crate) fn depth_color_compatible(self, other: Self) -> bool {
        use TypedFormat as F;
        let (depth, color) = if self.attachment_depth() {
            (self, other)
        } else {
            (other, self)
        };
        matches!(
            (depth, color),
            (
                Self::Z16,
                Self::Typed(F::R16Float | F::R16Unorm | F::R16Snorm | F::R16Uint | F::R16Sint)
            ) | (
                Self::Z32Float,
                Self::Typed(F::R32Float | F::R32Uint | F::R32Sint)
            )
        )
    }

    pub const fn attachment_depth(self) -> bool {
        matches!(
            self,
            Self::Z16 | Self::Z24S8 | Self::Z32Float | Self::Z32FloatS8
        )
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
pub struct Image(Rc<Storage>, Option<PixelFormat>);

#[derive(Clone, Debug)]
pub struct WeakImage(Weak<Storage>, Option<PixelFormat>);

impl WeakImage {
    pub(crate) fn is_live(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub fn upgrade(&self) -> Option<Image> {
        self.0.upgrade().map(|storage| Image(storage, self.1))
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn same_interpretation(&self, image: &Image) -> bool {
        self.1 == image.1
    }
}

/// A submitted overlay retains the concrete image. While recording, aliases
/// of this storage must also agree on which context may write to it.
pub(crate) struct OverlayLease(Image);
impl Drop for OverlayLease {
    fn drop(&mut self) {
        let count = &self.0.0.overlay_users;
        count.set((count.get() - 1).max(0));
    }
}

use super::memory::BackingCharge;

struct Storage {
    // -1 is the exclusive writer, nonnegative values count pending readers.
    overlay_users: Cell<i32>,
    caller: Option<Box<CallerBacking>>,
    budget: Option<ImageBudget>,
    id: u64,
    width: u32,
    height: u32,
    pitch: u32,
    format: PixelFormat,
    samples: u8,
    #[cfg(target_arch = "wasm32")]
    color_typeless: Cell<bool>,
    revision: Cell<u64>,
    #[cfg(any(target_arch = "wasm32", test))]
    dirty_since: Cell<u64>,
    dirty: Cell<Option<Rect>>,
    #[cfg(any(target_arch = "wasm32", test))]
    rows: RefCell<DirtyBands>,
    cpu_current: Cell<bool>,
    gpu_preferred: bool,
    charge: Cell<Option<BackingCharge>>,
    offered: Cell<bool>,
    zero_revision: Cell<u64>,
    leases: RefCell<Vec<super::Rect>>,
    bytes: RefCell<Vec<u8>>,
    tiled: Option<Box<super::tiled::TileImage>>,
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Default)]
struct DirtyBands {
    runs: Vec<Rect>,
    collapsed: bool,
}

#[cfg(any(target_arch = "wasm32", test))]
impl DirtyBands {
    // A row-ordered sprite list can leave most scanlines unmodified. Keep a
    // bounded set of upload bands and fall back to the envelope for unordered
    // or highly fragmented writes. Overlapping and adjacent rows share a band.
    fn add(&mut self, rect: Rect) {
        if self.collapsed {
            return;
        }
        let at_limit = self.runs.len() == 128;
        if let Some(last) = self.runs.last_mut() {
            if rect.top < last.top || (rect.top > last.bottom && at_limit) {
                self.collapsed = true;
                return;
            }
            if rect.top <= last.bottom {
                last.left = last.left.min(rect.left);
                last.right = last.right.max(rect.right);
                last.bottom = last.bottom.max(rect.bottom);
                return;
            }
        }
        if self.runs.try_reserve(1).is_ok() {
            self.runs.push(rect);
        } else {
            self.collapsed = true;
        }
    }
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("samples", &self.samples)
            .field("revision", &self.revision.get())
            .finish()
    }
}

pub(crate) struct ImageRegion {
    pub offset: usize,
    pub row_bytes: usize,
    pub rows: usize,
}

impl Image {
    pub fn new(width: u32, height: u32, format: PixelFormat) -> Result<Self, ImageError> {
        let pitch = format
            .row_bytes(width)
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
        let budget = ImageBudget::new(
            pool,
            u64::from(pitch) * u64::from(format.rows(height)),
            managed,
        )?;
        Self::allocate(width, height, format, pitch, Some(budget))
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn has_video_budget(&self) -> bool {
        self.0.budget.is_some()
    }
    pub(crate) fn bind_managed_priority(&self, value: Rc<Cell<u32>>) {
        if let Some(ImageBudget::Managed { priority, .. }) = &self.0.budget {
            let _ = priority.set(value);
        }
    }

    pub(crate) fn bind_managed_observer(
        &self,
        listener: &std::sync::Arc<impl super::ManagedObserver + 'static>,
    ) {
        if let Some(ImageBudget::Managed { observer, .. }) = &self.0.budget {
            let listener = std::sync::Arc::downgrade(listener);
            let _ = observer.set(listener);
        }
    }
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn record_upload(&self, bytes: u64) {
        if bytes != 0
            && let Some(ImageBudget::Managed { observer, .. }) = &self.0.budget
            && let Some(listener) = observer.get().and_then(std::sync::Weak::upgrade)
        {
            listener.uploaded(bytes);
        }
    }

    /// Select only enough clean, idle physical images to cover this upload.
    /// If no complete set exists, preserve the working set.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn eviction_candidates(&self, images: impl Iterator<Item = Image>) -> Vec<u64> {
        let Some(budget) = &self.0.budget else {
            return Vec::new();
        };
        let Some(mut needed) = budget.deficit() else {
            return Vec::new();
        };
        let mut candidates: Vec<_> = images
            .filter_map(|image| {
                if image.id() == self.id() || image.leased() || !image.cpu_is_current() {
                    return None;
                }
                let (priority, bytes) = budget.reclaimable(image.0.budget.as_ref()?)?;
                Some((priority, image.id(), bytes))
            })
            .collect();
        candidates.sort_unstable();
        candidates.dedup_by_key(|&mut (_, id, _)| id);
        let mut victims = Vec::new();
        for (_, id, bytes) in candidates {
            victims.push(id);
            if bytes >= needed {
                return victims;
            }
            needed -= bytes;
        }
        Vec::new()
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
        let row = format.row_bytes(width).ok_or(ImageError::InvalidLayout)?;
        if width == 0 || height == 0 || pitch < row {
            return Err(ImageError::InvalidLayout);
        }
        (pitch as usize)
            .checked_mul(format.rows(height) as usize)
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

    /// A newly allocated GPU resource has logically zeroed bytes until either side writes it.
    pub(crate) fn gpu_surface(
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<Self, ImageError> {
        Self::gpu_surface_with_samples(width, height, format, 1)
    }

    pub(crate) fn gpu_surface_with_samples(
        width: u32,
        height: u32,
        format: PixelFormat,
        samples: u32,
    ) -> Result<Self, ImageError> {
        if !matches!(samples, 1 | 2 | 4 | 8 | 16) || samples != 1 && format.block_extent() != 1 {
            return Err(ImageError::InvalidLayout);
        }
        let pitch = format
            .row_bytes(width)
            .and_then(|n| n.checked_next_multiple_of(4))
            .ok_or(ImageError::InvalidLayout)?;
        Self::byte_len(width, height, format, pitch)?;
        let mut image = Self::from_parts(width, height, format, pitch, Vec::new(), None)?;
        let storage = Rc::get_mut(&mut image.0).unwrap();
        storage.gpu_preferred = true;
        storage.samples = samples as u8;
        Ok(image)
    }

    pub(crate) fn can_attach_tiles(&self) -> bool {
        let storage = self.0.as_ref();
        Rc::strong_count(&self.0) == 1
            && storage.tiled.is_none()
            && storage.gpu_preferred
            && storage
                .bytes
                .try_borrow()
                .is_ok_and(|bytes| bytes.is_empty())
    }

    pub(crate) fn attach_tiles(
        &mut self,
        binding: super::tiled::TileImage,
    ) -> Result<(), ImageError> {
        let storage = Rc::get_mut(&mut self.0).ok_or(ImageError::Busy)?;
        if storage.tiled.is_some() || !storage.gpu_preferred || !storage.bytes.get_mut().is_empty()
        {
            return Err(ImageError::InvalidLayout);
        }
        storage.tiled = Some(Box::new(binding));
        storage.cpu_current.set(false);
        Ok(())
    }

    pub(crate) fn tiled_resource(&self) -> Option<&super::tiled::TileImage> {
        self.0.tiled.as_deref()
    }
    /// Materialize native storage only for a CPU access or a format's retained unused bits.
    fn ensure_native_storage(&self) -> Result<(), ImageError> {
        if let Some(backing) = &self.0.caller {
            return self.refresh_caller(backing);
        }
        if !self
            .0
            .bytes
            .try_borrow()
            .map_err(|_| ImageError::Busy)?
            .is_empty()
        {
            return Ok(());
        }
        let len = self.storage_len();
        let mut bytes = self
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        bytes
            .try_reserve_exact(len)
            .map_err(|_| ImageError::OutOfMemory)?;
        bytes.resize(len, 0);
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn zero_gpu_initialization(&self) -> bool {
        self.0.gpu_preferred
            && self.revision() == self.0.zero_revision.get()
            && matches!(
                self.format(),
                PixelFormat::Argb8888
                    | PixelFormat::Abgr8888
                    | PixelFormat::Argb8888Srgb
                    | PixelFormat::Abgr8888Srgb
                    | PixelFormat::A8Unorm
                    | PixelFormat::Typed(_)
                    | PixelFormat::Z16
                    | PixelFormat::Z24S8
                    | PixelFormat::Z32Float
                    | PixelFormat::Z32FloatS8
            )
    }

    /// Temporary palette resolutions start on the GPU and acquire CPU bytes on demand.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn gpu_color(width: u32, height: u32) -> Result<Self, ImageError> {
        let pitch = width.checked_mul(4).ok_or(ImageError::InvalidLayout)?;
        Self::byte_len(width, height, PixelFormat::Argb8888, pitch)?;
        let image = Self::from_parts(
            width,
            height,
            PixelFormat::Argb8888,
            pitch,
            Vec::new(),
            None,
        )?;
        image.0.cpu_current.set(false);
        Ok(image)
    }
    fn storage_len(&self) -> usize {
        self.pitch() as usize * self.format().rows(self.height()) as usize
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
        Ok(Self(
            Rc::new(Storage {
                overlay_users: Cell::default(),
                caller: None,
                budget,
                id,
                width,
                height,
                pitch,
                format,
                samples: 1,
                #[cfg(target_arch = "wasm32")]
                color_typeless: Cell::new(false),
                revision: Cell::new(0),
                #[cfg(any(target_arch = "wasm32", test))]
                dirty_since: Cell::new(0),
                dirty: Cell::new(None),
                #[cfg(any(target_arch = "wasm32", test))]
                rows: RefCell::default(),
                cpu_current: Cell::new(true),
                gpu_preferred: false,
                charge: Cell::new(None),
                offered: Cell::new(false),
                zero_revision: Cell::new(0),
                leases: RefCell::default(),
                bytes: RefCell::new(bytes),
                tiled: None,
            }),
            None,
        ))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn width(&self) -> u32 {
        if matches!(self.1, Some(PixelFormat::PackedRgb(_)))
            && self.0.format == PixelFormat::Typed(TypedFormat::Rgba8Uint)
        {
            self.0.width * 2
        } else {
            self.0.width
        }
    }
    pub fn height(&self) -> u32 {
        self.0.height
    }
    pub fn pitch(&self) -> u32 {
        self.0.pitch
    }
    pub fn format(&self) -> PixelFormat {
        self.1.unwrap_or(self.0.format)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn mark_color_typeless(&self) {
        self.0.color_typeless.set(true);
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn is_color_typeless(&self) -> bool {
        self.0.color_typeless.get()
    }

    pub(crate) fn reinterpret(&self, format: PixelFormat) -> Result<Self, ImageError> {
        let original = self.0.format;
        if original.block_extent() != format.block_extent()
            || original.block_height() != format.block_height()
            || original.block_bytes() != format.block_bytes()
            || original.is_depth() != format.is_depth()
        {
            return Err(ImageError::InvalidLayout);
        }
        Ok(Self(self.0.clone(), (original != format).then_some(format)))
    }

    pub(crate) fn reinterpret_video(&self, format: PixelFormat) -> Result<Self, ImageError> {
        if format == PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm)
            && self.0.format == PixelFormat::Typed(TypedFormat::Rgba8Uint)
        {
            self.0
                .width
                .checked_mul(2)
                .ok_or(ImageError::InvalidLayout)?;
            return Ok(Self(self.0.clone(), Some(format)));
        }
        self.reinterpret(format)
    }
    pub fn sample_count(&self) -> u32 {
        u32::from(self.0.samples)
    }
    pub fn revision(&self) -> u64 {
        self.caller_change();
        self.0.revision.get()
    }
    pub fn cpu_is_current(&self) -> bool {
        self.0.cpu_current.get()
    }
    pub fn downgrade(&self) -> WeakImage {
        WeakImage(Rc::downgrade(&self.0), self.1)
    }

    pub(crate) fn has_storage_aliases(&self) -> bool {
        self.storage_references() != 1
    }

    pub(crate) fn storage_references(&self) -> usize {
        Rc::strong_count(&self.0)
    }

    pub(crate) fn overlay_readers(&self) -> Option<u32> {
        self.0.overlay_users.get().try_into().ok()
    }
    pub(crate) fn reserve_overlay(&self, write: bool) -> Result<OverlayLease, ImageError> {
        let count = self.0.overlay_users.get();
        let next = match (count, write) {
            (0, true) => -1,
            (0.., false) => count.checked_add(1).ok_or(ImageError::Busy)?,
            _ => return Err(ImageError::Busy),
        };
        self.0.overlay_users.set(next);
        Ok(OverlayLease(self.clone()))
    }
    pub fn leased(&self) -> bool {
        self.is_offered() || !self.0.leases.borrow().is_empty()
    }

    pub(crate) fn set_charge(&self, charge: Option<crate::graphics::AllocationCharge>) {
        self.0
            .charge
            .set(charge.map(|_charge| BackingCharge::Dedicated { _charge }));
    }

    pub(crate) fn set_shared_charge(&self, lease: &Rc<super::AllocationCharge>) {
        self.0.charge.set(Some(BackingCharge::Shared {
            _lease: lease.clone(),
        }));
    }

    pub(crate) fn is_offered(&self) -> bool {
        self.0.offered.get()
    }

    pub(crate) fn set_offered(&self, offered: bool) {
        self.0.offered.set(offered);
    }

    pub(crate) fn restore_cpu_storage(&self) -> Result<(), ImageError> {
        self.ensure_native_storage()
    }

    pub(crate) fn reset_discarded_contents(&self) {
        *self.0.bytes.borrow_mut() = Vec::new();
        self.0.cpu_current.set(true);
        self.0.dirty.set(None);
        self.advance_revision();
        self.0.zero_revision.set(self.revision());
    }

    pub fn try_read<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Result<R, ImageError> {
        if self.leased() {
            return Err(ImageError::Busy);
        }
        if !self.cpu_is_current() {
            return Err(ImageError::ReadbackRequired);
        }
        self.ensure_native_storage()?;
        let bytes = self.0.bytes.try_borrow().map_err(|_| ImageError::Busy)?;
        Ok(f(&bytes))
    }

    pub fn try_write<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> Result<R, ImageError> {
        self.write_region(self.bounds(), f)
    }

    pub(crate) fn write_region<R>(
        &self,
        region: Rect,
        f: impl FnOnce(&mut [u8]) -> R,
    ) -> Result<R, ImageError> {
        if self.leased() {
            return Err(ImageError::Busy);
        }
        if !self.cpu_is_current() {
            return Err(ImageError::ReadbackRequired);
        }
        self.ensure_native_storage()?;
        let mut bytes = self
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        let result = f(&mut bytes);
        if self.0.caller.is_some() {
            let offset = self.region_layout(region)?.offset;
            self.publish_caller(region, &bytes[offset..])?;
        }
        self.cpu_write(region);
        Ok(result)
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
        if self.storage_len() != bytes.len() {
            return Err(ImageError::InvalidLayout);
        }
        if self.0.caller.is_some() {
            self.publish_caller(self.bounds(), bytes)?;
        } else if dst.is_empty() {
            dst.try_reserve_exact(bytes.len())
                .map_err(|_| ImageError::OutOfMemory)?;
            dst.extend_from_slice(bytes);
        } else {
            dst.copy_from_slice(bytes);
        }
        self.cpu_write(self.bounds());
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

    pub(crate) fn region_layout(&self, rect: Rect) -> Result<ImageRegion, ImageError> {
        let format = self.format();
        let width = format.block_extent();
        let height = format.block_height();
        if rect.left >= rect.right
            || rect.top >= rect.bottom
            || rect.right > self.width()
            || rect.bottom > self.height()
            || !rect.left.is_multiple_of(width)
            || !rect.top.is_multiple_of(height)
            || rect.right != self.width() && !rect.right.is_multiple_of(width)
            || rect.bottom != self.height() && !rect.bottom.is_multiple_of(height)
        {
            return Err(ImageError::InvalidLayout);
        }
        Ok(ImageRegion {
            offset: (rect.top / height) as usize * self.pitch() as usize
                + (rect.left / width) as usize * format.block_bytes() as usize,
            row_bytes: format
                .row_bytes(rect.right - rect.left)
                .ok_or(ImageError::InvalidLayout)? as usize,
            rows: format.rows(rect.bottom - rect.top) as usize,
        })
    }

    pub(crate) fn bounds(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: self.width(),
            bottom: self.height(),
        }
    }
    fn cpu_write(&self, rect: Rect) {
        self.0.dirty.set(Some(match self.0.dirty.get() {
            None => rect,
            Some(old) => Rect {
                left: old.left.min(rect.left),
                top: old.top.min(rect.top),
                right: old.right.max(rect.right),
                bottom: old.bottom.max(rect.bottom),
            },
        }));
        #[cfg(any(target_arch = "wasm32", test))]
        if matches!(
            self.format(),
            PixelFormat::Xrgb8888 | PixelFormat::Xrgb8888Srgb
        ) {
            let mut bands = self.0.rows.borrow_mut();
            if rect == self.bounds() {
                bands.collapsed = true;
            } else {
                bands.add(rect);
            }
        }
        self.advance_revision();
    }

    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn changed_region(&self, previous: Option<u64>) -> Rect {
        if previous.is_some_and(|r| r >= self.0.dirty_since.get()) {
            self.0.dirty.get().unwrap_or_else(|| self.bounds())
        } else {
            self.bounds()
        }
    }
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn upload_changes<E>(
        &self,
        previous: Option<u64>,
        mut transfer: impl FnMut(Rect) -> Result<u64, E>,
    ) -> Result<u64, E> {
        let region = self.changed_region(previous);
        let rows = self.0.rows.borrow();
        if previous.is_some_and(|r| r >= self.0.dirty_since.get())
            && !rows.collapsed
            && rows.runs.len() > 1
        {
            let area = |r: Rect| u64::from(r.right - r.left) * u64::from(r.bottom - r.top);
            let changed: u64 = rows.runs.iter().copied().map(area).sum();
            // Multiple queue writes must save at least half the transfer.
            if changed <= area(region) / 2 {
                return rows
                    .runs
                    .iter()
                    .try_fold(0, |n, r| transfer(*r).map(|v| n + v));
            }
        }
        transfer(region)
    }
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn uploaded(&self) {
        self.0.dirty_since.set(self.revision());
        self.0.dirty.set(None);
        let mut rows = self.0.rows.borrow_mut();
        rows.runs.clear();
        rows.collapsed = false;
    }
    fn advance_revision(&self) -> u64 {
        let revision = self
            .0
            .revision
            .get()
            .checked_add(1)
            .expect("exhausted image revisions");
        self.0.revision.set(revision);
        revision
    }

    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn mark_gpu_write(&self) -> u64 {
        // A nested draw may run during try_read. Retry discarding its shadow
        // on the next write after the reader releases the bytes.
        if self.0.gpu_preferred
            && let Ok(mut bytes) = self.0.bytes.try_borrow_mut()
            && !bytes.is_empty()
            && self.unused_bits().is_none()
            && self.format().row_bytes(self.width()) == Some(self.pitch())
        {
            *bytes = Vec::new();
        }
        // Consecutive GPU writes have no new CPU dirt to clear. Each still
        // invalidates older readbacks and other renderers' partial uploads.
        if !self.cpu_is_current() && self.0.caller.is_none() {
            let revision = self.advance_revision();
            self.0.dirty_since.set(revision);
            return revision;
        }
        self.0.cpu_current.set(false);
        let revision = self.advance_revision();
        self.uploaded();
        revision
    }

    #[cfg(any(target_arch = "wasm32", test))]
    fn unused_bits(&self) -> Option<(usize, u8)> {
        match self.format() {
            PixelFormat::Xrgb8888 | PixelFormat::Xrgb8888Srgb => Some((3, 255)),
            PixelFormat::Rgb555 => Some((1, 128)),
            _ => None,
        }
    }
    /// GPU color writes preserve native X bits held in the CPU shadow until
    /// a native-word blit needs its own GPU plane.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn unused_plane(&self) -> Result<Vec<u8>, ImageError> {
        let Some((offset, mask)) = self.unused_bits() else {
            return Ok(Vec::new());
        };
        self.ensure_native_storage()?;
        let bytes = self.0.bytes.try_borrow().map_err(|_| ImageError::Busy)?;
        let mut plane = Vec::new();
        plane
            .try_reserve_exact(self.width() as usize * self.height() as usize)
            .map_err(|_| ImageError::OutOfMemory)?;
        for row in bytes.chunks_exact(self.pitch() as usize) {
            plane.extend(
                row.chunks_exact(self.format().bytes_per_pixel() as usize)
                    .take(self.width() as usize)
                    .map(|word| word[offset] & mask),
            );
        }
        Ok(plane)
    }

    /// The RGB GPU allocation omits X bits. Preserve them alongside GPU-only
    /// color data so an exact native color key or later lock can observe them.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn copy_unused_bits(
        &self,
        source: &Image,
        region: super::Rect,
        x: u32,
        y: u32,
    ) -> Result<(), ImageError> {
        let Some((offset, mask)) = self.unused_bits() else {
            return Ok(());
        };
        self.ensure_native_storage()?;
        source.ensure_native_storage()?;
        let bpp = self.format().bytes_per_pixel() as usize;
        let w = (region.right - region.left) as usize;
        let h = (region.bottom - region.top) as usize;
        let from =
            region.top as usize * source.pitch() as usize + region.left as usize * bpp + offset;
        let to = y as usize * self.pitch() as usize + x as usize * bpp + offset;
        let mut dest = self
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        if self.id() == source.id() {
            for r in 0..h {
                let row = if y > region.top { h - r - 1 } else { r };
                for c in 0..w {
                    let col = if x > region.left { w - c - 1 } else { c };
                    let i = row * self.pitch() as usize + col * bpp;
                    dest[to + i] = (dest[to + i] & !mask) | (dest[from + i] & mask);
                }
            }
        } else {
            let src = source.0.bytes.try_borrow().map_err(|_| ImageError::Busy)?;
            for r in 0..h {
                let start = from + r * source.pitch() as usize;
                let dst = to + r * self.pitch() as usize;
                for i in (0..w * bpp).step_by(bpp) {
                    dest[dst + i] = (dest[dst + i] & !mask) | (src[start + i] & mask);
                }
            }
        }
        Ok(())
    }
    /// Install a completed transfer only while its original contents are current.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn accept_readback(&self, revision: u64, bytes: Vec<u8>) -> bool {
        self.accept_native_readback(revision, bytes, None)
    }

    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn accept_native_readback(
        &self,
        revision: u64,
        mut bytes: Vec<u8>,
        plane: Option<(&[u8], usize)>,
    ) -> bool {
        if self.revision() != revision || self.cpu_is_current() || self.leased() {
            return false;
        }
        if self.unused_bits().is_some() && self.ensure_native_storage().is_err() {
            return false;
        }
        let Ok(mut data) = self.0.bytes.try_borrow_mut() else {
            return false;
        };
        if bytes.len() != self.storage_len() {
            return false;
        }
        let pitch = self.pitch() as usize;
        let used = self
            .format()
            .row_bytes(self.width())
            .expect("validated layout") as usize;
        let unused = self.unused_bits();
        if used < pitch || unused.is_some() {
            if let Some((values, stride)) = plane
                && (stride < self.width() as usize
                    || values.len() / stride < self.height() as usize)
            {
                return false;
            }
            for (y, (dest, old)) in bytes
                .chunks_exact_mut(pitch)
                .zip(data.chunks_exact(pitch))
                .enumerate()
            {
                dest[used..].copy_from_slice(&old[used..]);
                if let Some((offset, mask)) = unused {
                    for (x, i) in (offset..used)
                        .step_by(self.format().bytes_per_pixel() as usize)
                        .enumerate()
                    {
                        let value = plane.map_or(old[i], |(values, stride)| values[y * stride + x]);
                        dest[i] = (dest[i] & !mask) | (value & mask);
                    }
                }
            }
        }
        if self.publish_caller(self.bounds(), &bytes).is_err() {
            return false;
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
    fn indexed_packed_colors_share_only_matching_border_ranges() {
        use CompressedFormat::{Bc6hSf16, Bc6hUf16};
        use PixelFormat::{Abgr8888, Compressed, Typed};
        use TypedFormat::*;
        for (format, channels) in [
            (Rgb10A2Unorm, 15),
            (Bgr565Unorm, 7),
            (Bgra5551Unorm, 15),
            (Bgra4444Unorm, 15),
            (Bgra8Unorm, 15),
            (Bgrx8Unorm, 7),
        ] {
            assert_eq!(Typed(format).indexed_sampling(), (Abgr8888, channels));
        }
        for format in [Rgb10A2Uint, Rgb10A2XrBias, Rg11B10Float, Rgb9E5Float] {
            assert!(!Typed(format).shares_indexed_sampling(Abgr8888));
        }
        assert_eq!(
            Compressed(Bc6hSf16).indexed_sampling(),
            (Typed(Rgba16Float), 7)
        );
        assert!(!Compressed(Bc6hUf16).shares_indexed_sampling(Typed(Rgba16Float)));
        assert_eq!(Compressed(Bc6hUf16).indexed_sampling().1, 7);
    }

    #[test]
    fn indexed_typed_families_preserve_sampler_ranges() {
        use PixelFormat::Typed;
        use TypedFormat::*;
        let groups = [
            [R8Sint, Rg8Sint, Rgba8Sint],
            [R8Uint, Rg8Uint, Rgba8Uint],
            [R16Sint, Rg16Sint, Rgba16Sint],
            [R16Uint, Rg16Uint, Rgba16Uint],
            [R16Float, Rg16Float, Rgba16Float],
            [R32Sint, Rg32Sint, Rgba32Sint],
            [R32Uint, Rg32Uint, Rgba32Uint],
            [R32Float, Rg32Float, Rgba32Float],
        ];
        for [r, rg, rgba] in groups {
            for (view, channels) in [(r, 1), (rg, 3), (rgba, 15)] {
                assert_eq!(Typed(view).indexed_sampling(), (Typed(rgba), channels));
                assert_eq!(Typed(view).sampling_format(false), Typed(view));
                for [other, _, _] in groups {
                    assert_eq!(
                        Typed(view).shares_indexed_sampling(Typed(other)),
                        other == r
                    );
                }
            }
        }
        for (unsigned, signed, channels) in [
            (R8Unorm, R8Snorm, 1),
            (Rg8Unorm, Rg8Snorm, 3),
            (Rgba8Unorm, Rgba8Snorm, 15),
            (R16Unorm, R16Snorm, 1),
            (Rg16Unorm, Rg16Snorm, 3),
            (Rgba16Unorm, Rgba16Snorm, 15),
        ] {
            assert_eq!(
                Typed(unsigned).indexed_sampling(),
                (PixelFormat::Abgr8888, channels)
            );
            assert_eq!(
                Typed(signed).indexed_sampling(),
                (Typed(Rgba8Snorm), channels)
            );
            assert!(!Typed(signed).shares_indexed_sampling(Typed(unsigned)));
            assert!(!Typed(signed).shares_indexed_sampling(Typed(R16Float)));
        }
        for (rgb, rgba) in [
            (Rgb32Uint, Rgba32Uint),
            (Rgb32Sint, Rgba32Sint),
            (Rgb32Float, Rgba32Float),
        ] {
            assert_eq!(Typed(rgb).indexed_sampling(), (Typed(rgba), 7));
        }
    }

    #[test]
    fn a_renderer_that_missed_a_partial_upload_refreshes_the_whole_image() {
        let image = Image::gpu_color(8, 8).unwrap();
        assert!(image.0.bytes.borrow().is_empty());
        assert!(image.accept_readback(image.revision(), vec![0; 8 * 8 * 4]));
        let r = Rect {
            left: 2,
            top: 1,
            right: 4,
            bottom: 3,
        };
        let initial = image.revision();
        image.uploaded();
        image.lock_region(r, false).unwrap().commit().unwrap();
        assert_eq!(image.changed_region(Some(initial)), r);
        let last = image.revision();
        image.uploaded();
        image.lock_region(r, false).unwrap().commit().unwrap();
        assert_eq!(image.changed_region(Some(initial)), image.bounds());
        assert_eq!(image.changed_region(Some(last)), r);
        let first_draw = image.mark_gpu_write();
        let second_draw = image.mark_gpu_write();
        assert!(image.accept_readback(second_draw, vec![7; 8 * 8 * 4]));
        image.lock_region(r, false).unwrap().commit().unwrap();
        assert_eq!(image.changed_region(Some(first_draw)), image.bounds());
        assert_eq!(image.changed_region(Some(second_draw)), r);
    }
    #[test]
    fn row_ordered_xrgb_updates_preserve_sparse_coverage_and_stale_renderers() {
        let image = Image::new(32, 512, PixelFormat::Xrgb8888).unwrap();
        let rect = |left, top, right, bottom| Rect {
            left,
            top,
            right,
            bottom,
        };
        let collect = |revision| {
            let mut regions = Vec::new();
            image
                .upload_changes(revision, |r| {
                    regions.push(r);
                    Ok::<_, ()>(1)
                })
                .unwrap();
            regions
        };
        let old = image.revision();
        image.uploaded();
        for r in [rect(0, 0, 4, 2), rect(16, 0, 20, 2), rect(0, 10, 20, 12)] {
            image.write_region(r, |_| ()).unwrap();
        }
        assert_eq!(collect(Some(old)), [rect(0, 0, 20, 2), rect(0, 10, 20, 12)]);
        assert_eq!(collect(None), [image.bounds()]);
        let recent = image.revision();
        image.uploaded();
        for y in [16, 32, 4] {
            image.write_region(rect(1, y, 5, y + 1), |_| ()).unwrap();
        }
        assert_eq!(collect(Some(old)), [image.bounds()]);
        assert_eq!(collect(Some(recent)), [rect(1, 4, 5, 33)]);
        let previous = image.revision();
        image.uploaded();
        for n in 0..129 {
            image
                .write_region(rect(8, n * 3, 12, n * 3 + 1), |_| ())
                .unwrap();
        }
        assert_eq!(collect(Some(previous)), [rect(8, 0, 12, 385)]);
    }
    #[test]
    fn a_gpu_write_releases_the_shadow_after_a_nested_cpu_read() {
        let image = Image::gpu_surface(8, 8, PixelFormat::Argb8888).unwrap();
        image.try_read(|_| image.mark_gpu_write()).unwrap();
        assert!(!image.0.bytes.borrow().is_empty());
        image.mark_gpu_write();
        assert!(image.0.bytes.borrow().is_empty());
    }
    #[test]
    fn stale_readbacks_never_overwrite_a_newer_producer() {
        let image = Image::new(1, 1, PixelFormat::Bgr24).unwrap();
        let alias = image.clone();
        assert_eq!(image.pitch(), 4);
        let full = crate::graphics::Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        };
        let lease = image.lock_region(full, false).unwrap();
        assert!(matches!(
            alias.lock_region(full, false),
            Err(ImageError::Busy)
        ));
        assert_eq!(alias.try_read(|_| ()), Err(ImageError::Busy));
        assert_eq!(alias.try_write(|_| ()), Err(ImageError::Busy));
        drop(lease);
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
