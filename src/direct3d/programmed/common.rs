use std::fmt;

use serde::{Deserialize, Serialize};

use crate::graphics::{GraphicsError, PixelFormat, Texture};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Handle(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    D3d8,
    D3d9,
    D3d9Ex,
}

impl Version {
    pub(crate) fn is_ex(self) -> bool {
        self == Self::D3d9Ex
    }
}

#[derive(Clone, Debug)]
pub enum Error {
    Hresult(u32),
    Readback { texture: Texture },
    WaitForGpu { through: u64 },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const INVALID_CALL: Self = Self::Hresult(0x8876_086c);
    pub const WRONG_TEXTURE_FORMAT: Self = Self::Hresult(0x8876_0818);
    pub const CONFLICTING_RENDER_STATE: Self = Self::Hresult(0x8876_0821);
    pub const UNSUPPORTED_TEXTURE_FILTER: Self = Self::Hresult(0x8876_0822);
    pub const NOT_AVAILABLE: Self = Self::Hresult(0x8876_086a);
    pub const DEVICE_LOST: Self = Self::Hresult(0x8876_0868);
    pub const DEVICE_NOT_RESET: Self = Self::Hresult(0x8876_0869);
    pub const DEVICE_REMOVED: Self = Self::Hresult(0x8876_0870);
    pub const DEVICE_HUNG: Self = Self::Hresult(0x8876_0874);
    pub const OUT_OF_VIDEO_MEMORY: Self = Self::Hresult(0x8876_017c);
    pub const WAS_STILL_DRAWING: Self = Self::Hresult(0x8876_021c);
    pub const DRIVER_INTERNAL_ERROR: Self = Self::Hresult(0x8876_0827);
    pub const NO_INTERFACE: Self = Self::Hresult(0x8000_4002);

    pub const fn hresult(&self) -> u32 {
        match self {
            Self::Hresult(value) => *value,
            Self::Readback { .. } => 0x8000_4005,
            Self::WaitForGpu { .. } => 0x8876_021c,
        }
    }
}

impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Hresult(a), Self::Hresult(b)) => a == b,
            (Self::Readback { texture: a }, Self::Readback { texture: b }) => a == b,
            (Self::WaitForGpu { through: a }, Self::WaitForGpu { through: b }) => a == b,
            _ => false,
        }
    }
}

impl Eq for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hresult(code) => write!(f, "Direct3D device call returned {code:#010x}"),
            Self::Readback { .. } => f.write_str("the requested surface requires GPU readback"),
            Self::WaitForGpu { through } => write!(f, "wait for GPU submission {through}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<GraphicsError> for Error {
    fn from(error: GraphicsError) -> Self {
        match error {
            GraphicsError::OutOfMemory => Self::OUT_OF_VIDEO_MEMORY,
            _ => Self::INVALID_CALL,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pool {
    Default,
    Managed,
    SystemMem,
    Scratch,
}

impl Pool {
    pub(crate) fn gpu_visible(self) -> bool {
        matches!(self, Self::Default | Self::Managed)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Usage(pub u32);

impl Usage {
    pub const RENDER_TARGET: u32 = 1;
    pub const DEPTH_STENCIL: u32 = 2;
    pub const WRITE_ONLY: u32 = 8;
    pub const SOFTWARE_PROCESSING: u32 = 16;
    pub const RT_PATCHES: u32 = 128;
    pub const DYNAMIC: u32 = 512;
    pub const TEXT_API: u32 = 0x1000_0000;
    pub const QUERY_SRGB_READ: u32 = 0x10000;
    pub const QUERY_SRGB_WRITE: u32 = 0x40000;
    pub const AUTO_GEN_MIP_MAP: u32 = 1024;

    pub fn has(self, flag: u32) -> bool {
        self.0 & flag != 0
    }

    pub(crate) fn validate_image(self, pool: Pool, format: PixelFormat) -> Result<()> {
        if format.is_lockable_plane() {
            return if self.0 == 0 && matches!(pool, Pool::SystemMem | Pool::Default) {
                Ok(())
            } else {
                Err(Error::INVALID_CALL)
            };
        }
        let implemented =
            Self::RENDER_TARGET | Self::DEPTH_STENCIL | Self::DYNAMIC | Self::TEXT_API;
        if self.0 & !implemented != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        if self.has(Self::TEXT_API) && (pool != Pool::Default || format != PixelFormat::A1)
            || self.has(Self::DEPTH_STENCIL) != format.is_depth()
            || self.has(Self::RENDER_TARGET | Self::DEPTH_STENCIL) && pool != Pool::Default
            || self.has(Self::DYNAMIC) && pool != Pool::Default
            || self.has(Self::RENDER_TARGET) && self.has(Self::DEPTH_STENCIL)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub(crate) fn validate_buffer(self, pool: Pool) -> Result<()> {
        let implemented = Self::WRITE_ONLY
            | Self::SOFTWARE_PROCESSING
            | Self::DYNAMIC
            | Self::TEXT_API
            | Self::RT_PATCHES;
        if self.0 & !implemented != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        if self.has(Self::DYNAMIC) && pool != Pool::Default || pool == Pool::Scratch {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LockFlags(pub u32);

impl LockFlags {
    pub const READ_ONLY: u32 = 0x10;
    pub const NO_SYSTEM_LOCK: u32 = 0x0800;
    pub const NO_OVERWRITE: u32 = 0x1000;
    pub const DISCARD: u32 = 0x2000;
    pub const DO_NOT_WAIT: u32 = 0x4000;
    pub const NO_DIRTY_UPDATE: u32 = 0x8000;

    pub fn has(self, flag: u32) -> bool {
        self.0 & flag != 0
    }

    pub(crate) fn validate(self, kind: LockKind, pool: Pool, usage: Usage) -> Result<()> {
        let common = Self::READ_ONLY | Self::NO_SYSTEM_LOCK | Self::DO_NOT_WAIT | Self::DISCARD;
        let supported = common
            | match kind {
                LockKind::Image => Self::NO_DIRTY_UPDATE,
                LockKind::Buffer => Self::NO_OVERWRITE,
            };
        if self.0 & !supported != 0
            || self.has(Self::READ_ONLY) && self.has(Self::DISCARD | Self::NO_OVERWRITE)
            || self.has(Self::DISCARD) && self.has(Self::NO_OVERWRITE)
            || self.has(Self::READ_ONLY) && usage.has(Usage::WRITE_ONLY)
            || self.has(Self::DISCARD | Self::NO_OVERWRITE)
                && (pool != Pool::Default || !usage.has(Usage::DYNAMIC))
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LockKind {
    Image,
    Buffer,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwapEffect {
    #[default]
    Discard,
    Flip,
    Copy,
    CopyVsync,
    FlipEx,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Presentation {
    #[serde(default)]
    pub flags: u32,
    #[serde(default)]
    pub device_window: Option<Handle>,
    #[serde(default)]
    pub refresh_hz: u32,
    #[serde(default)]
    pub sample_count: u32,
    #[serde(default)]
    pub sample_quality: u32,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    #[serde(default = "one")]
    pub back_buffer_count: u32,
    #[serde(default = "windowed")]
    pub windowed: bool,
    #[serde(default)]
    pub interval: u32,
    #[serde(default)]
    pub swap_effect: SwapEffect,
    #[serde(default)]
    pub depth: Option<PixelFormat>,
}

const fn one() -> u32 {
    1
}

const fn windowed() -> bool {
    true
}

pub(super) fn supports_samples(format: PixelFormat, count: u32) -> bool {
    count == 1 && format != PixelFormat::A1
        || count == 4
            && (super::draw::program_color(format)
                || format.is_depth() && !format.is_lockable_plane())
}

impl SwapEffect {
    pub(crate) fn copies(self) -> bool {
        matches!(self, Self::Copy | Self::CopyVsync)
    }
}

impl Presentation {
    pub(crate) const LOCKABLE_BACKBUFFER: u32 = 1;

    pub(crate) fn validate(mut self, version: Version, max_extent: u32) -> Result<Self> {
        self.sample_count = self.sample_count.max(1);
        let supported_flags = match version {
            Version::D3d8 => Self::LOCKABLE_BACKBUFFER,
            Version::D3d9 => 0x17, // LOCKABLE_BACKBUFFER, DISCARD_DEPTHSTENCIL, DEVICECLIP and VIDEO.
            Version::D3d9Ex => 0x37, // The virtual output also supports identity NOAUTOROTATE.
        };
        if self.flags & !supported_flags != 0
            || !self.windowed && !matches!(self.refresh_hz, 0 | 60)
        {
            return Err(Error::NOT_AVAILABLE);
        }
        if self.windowed && self.refresh_hz != 0
            || self.flags & Self::LOCKABLE_BACKBUFFER != 0
                && (self.sample_count != 1 || self.swap_effect == SwapEffect::FlipEx)
            || self.swap_effect == SwapEffect::CopyVsync && version != Version::D3d8
        {
            return Err(Error::INVALID_CALL);
        }
        if !supports_samples(self.format, self.sample_count) || self.sample_quality != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        if self.sample_count > 1 && self.swap_effect != SwapEffect::Discard {
            return Err(Error::INVALID_CALL);
        }
        self.back_buffer_count = self.back_buffer_count.max(1);
        let max_count = if version.is_ex() { 30 } else { 3 };
        if self.width == 0
            || self.height == 0
            || self.width > max_extent
            || self.height > max_extent
            || self.back_buffer_count > max_count
            || self.windowed && matches!(self.interval, 2 | 4 | 8)
            || self.swap_effect.copies() && self.back_buffer_count != 1
            || self.swap_effect == SwapEffect::FlipEx && (!version.is_ex() || !self.windowed)
            || self
                .depth
                .is_some_and(|format| !format.is_depth() || format.is_lockable_plane())
        {
            return Err(Error::INVALID_CALL);
        }
        if !matches!(
            self.format,
            PixelFormat::Xrgb8888
                | PixelFormat::Argb8888
                | PixelFormat::Rgba8888
                | PixelFormat::Rgb565
                | PixelFormat::Rgb555
                | PixelFormat::Argb1555
        ) || !matches!(self.interval, 0 | 1 | 2 | 4 | 8 | 0x80000000)
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceStatus {
    Operational,
    Lost,
    NotReset,
    Removed,
    Hung,
}

impl DeviceStatus {
    pub fn check(self) -> Result<()> {
        match self {
            Self::Operational => Ok(()),
            Self::Lost => Err(Error::DEVICE_LOST),
            Self::NotReset => Err(Error::DEVICE_NOT_RESET),
            Self::Removed => Err(Error::DEVICE_REMOVED),
            Self::Hung => Err(Error::DEVICE_HUNG),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexType {
    Uint16,
    Uint32,
}

impl IndexType {
    pub(crate) fn size(self) -> u32 {
        match self {
            Self::Uint16 => 2,
            Self::Uint32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Primitive {
    PointList,
    LineList,
    LineStrip,
    TriangleList,
    TriangleStrip,
    TriangleFan,
}

impl Primitive {
    pub(crate) fn element_count(self, primitives: u32) -> Result<u32> {
        if primitives == 0 {
            return Ok(0);
        }
        match self {
            Self::PointList => Some(primitives),
            Self::LineList => primitives.checked_mul(2),
            Self::LineStrip => primitives.checked_add(1),
            Self::TriangleList => primitives.checked_mul(3),
            Self::TriangleStrip | Self::TriangleFan => primitives.checked_add(2),
        }
        .ok_or(Error::INVALID_CALL)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceViewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub min_depth: f32,
    #[serde(default = "depth_one")]
    pub max_depth: f32,
}

const fn depth_one() -> f32 {
    1.0
}

impl DeviceViewport {
    pub(crate) fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
            min_depth: 0.0,
            max_depth: 1.0,
        }
    }

    pub(crate) fn validate(self, width: u32, height: u32) -> Result<Self> {
        if self.width == 0
            || self.height == 0
            || self
                .x
                .checked_add(self.width)
                .is_none_or(|right| right > width)
            || self
                .y
                .checked_add(self.height)
                .is_none_or(|bottom| bottom > height)
            || !(0.0..=1.0).contains(&self.min_depth)
            || !(self.min_depth..=1.0).contains(&self.max_depth)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(self)
    }
}
