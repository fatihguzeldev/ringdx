use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Handle(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    V1,
    V2,
    V3,
    V4,
    V7,
}

impl Version {
    pub fn uses_extended_desc(self) -> bool {
        matches!(self, Self::V4 | Self::V7)
    }

    pub fn factory_surface_version(self) -> Self {
        if self.uses_extended_desc() {
            self
        } else {
            Self::V1
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "version", rename_all = "snake_case")]
pub enum Interface {
    Unknown,
    DirectDraw(Version),
    Surface(Version),
    Palette,
    Clipper,
    GammaControl,
    ColorControl,
    Direct3D(Version),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub handle: Handle,
    pub interface: Interface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    AlreadyInitialized,
    CannotAttachSurface,
    CannotDetachSurface,
    CantCreateDc,
    CantDuplicate,
    CantLockSurface,
    CantClip,
    ClipListUsesWindow,
    ColorKeyNotSet,
    DcAlreadyCreated,
    DeviceDoesNotOwnSurface,
    Expired,
    ImplicitlyCreated,
    InvalidCaps,
    InvalidClipList,
    InvalidDirectDrawGuid,
    InvalidMode,
    InvalidObject,
    InvalidParams,
    InvalidPixelFormat,
    InvalidPosition,
    InvalidRect,
    InvalidSurfaceType,
    LockedSurfaces,
    MoreData,
    NewMode,
    NoAggregation,
    NoAlphaHardware,
    NoClipList,
    NoCooperativeLevel,
    NoDc,
    NoExclusiveMode,
    NoInterface,
    NoOverlayDestination,
    NoPalette,
    NoRasterOpHardware,
    NoWindow,
    NoZBufferHardware,
    NotAttached,
    NotFlippable,
    NotFound,
    NotInitialized,
    NotLocked,
    NotOverlaySurface,
    NotPageLocked,
    NotPalettized,
    OutOfMemory,
    OutOfVideoMemory,
    OverlayNotVisible,
    PrimaryExists,
    SurfaceAlreadyAttached,
    SurfaceBusy,
    SurfaceLost,
    TestFinished,
    Unsupported,
    UnsupportedFormat,
    VerticalBlankInProgress,
    WasStillDrawing,
    WrongMode,
}

impl Error {
    pub const fn hresult(self) -> u32 {
        const fn dd(code: u32) -> u32 {
            0x8876_0000 | code
        }
        match self {
            Self::AlreadyInitialized => dd(5),
            Self::CannotAttachSurface => dd(10),
            Self::CannotDetachSurface => dd(20),
            Self::CantCreateDc => dd(585),
            Self::CantDuplicate => dd(583),
            Self::CantLockSurface => dd(435),
            Self::CantClip => dd(574),
            Self::ClipListUsesWindow => dd(567),
            Self::ColorKeyNotSet => dd(400),
            Self::DcAlreadyCreated => dd(620),
            Self::DeviceDoesNotOwnSurface => dd(699),
            Self::Expired => dd(691),
            Self::ImplicitlyCreated => dd(588),
            Self::InvalidCaps => dd(100),
            Self::InvalidClipList => dd(110),
            Self::InvalidDirectDrawGuid => dd(561),
            Self::InvalidMode => dd(120),
            Self::InvalidObject => dd(130),
            Self::InvalidParams => 0x8007_0057,
            Self::InvalidPixelFormat => dd(145),
            Self::InvalidPosition => dd(579),
            Self::InvalidRect => dd(150),
            Self::InvalidSurfaceType => dd(592),
            Self::LockedSurfaces => dd(160),
            Self::MoreData => dd(690),
            Self::NewMode => dd(693),
            Self::NoAggregation => 0x8004_0110,
            Self::NoAlphaHardware => dd(180),
            Self::NoClipList => dd(205),
            Self::NoCooperativeLevel => dd(212),
            Self::NoDc => dd(586),
            Self::NoExclusiveMode => dd(225),
            Self::NoInterface => 0x8000_4002,
            Self::NoOverlayDestination => dd(578),
            Self::NoPalette => dd(572),
            Self::NoRasterOpHardware => dd(280),
            Self::NoWindow => dd(569),
            Self::NoZBufferHardware => dd(340),
            Self::NotAttached => dd(460),
            Self::NotFlippable => dd(582),
            Self::NotFound => dd(255),
            Self::NotInitialized => 0x8004_01f0,
            Self::NotLocked => dd(584),
            Self::NotOverlaySurface => dd(580),
            Self::NotPageLocked => dd(680),
            Self::NotPalettized => dd(589),
            Self::OutOfMemory => 0x8007_000e,
            Self::OutOfVideoMemory => dd(380),
            Self::OverlayNotVisible => dd(577),
            Self::PrimaryExists => dd(564),
            Self::SurfaceAlreadyAttached => dd(410),
            Self::SurfaceBusy => dd(430),
            Self::SurfaceLost => dd(450),
            Self::TestFinished => dd(692),
            Self::Unsupported => 0x8000_4001,
            Self::UnsupportedFormat => dd(510),
            Self::VerticalBlankInProgress => dd(537),
            Self::WasStillDrawing => dd(540),
            Self::WrongMode => dd(587),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?} ({:#010x})", self.hresult())
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub mod caps {
    pub const BACK_BUFFER: u32 = 0x4;
    pub const COMPLEX: u32 = 0x8;
    pub const FLIP: u32 = 0x10;
    pub const FRONT_BUFFER: u32 = 0x20;
    pub const OFFSCREEN_PLAIN: u32 = 0x40;
    pub const OVERLAY: u32 = 0x80;
    pub const PRIMARY: u32 = 0x200;
    pub const SYSTEM_MEMORY: u32 = 0x800;
    pub const TEXTURE: u32 = 0x1000;
    pub const DEVICE_3D: u32 = 0x2000;
    pub const VIDEO_MEMORY: u32 = 0x4000;
    pub const VISIBLE: u32 = 0x8000;
    pub const WRITE_ONLY: u32 = 0x1_0000;
    pub const DEPTH: u32 = 0x2_0000;
    pub const OWN_DC: u32 = 0x4_0000;
    pub const MODE_X: u32 = 0x20_0000;
    pub const MIPMAP: u32 = 0x40_0000;
    pub const ALLOC_ON_LOAD: u32 = 0x400_0000;
    pub const LOCAL_VIDEO_MEMORY: u32 = 0x1000_0000;
    pub const NONLOCAL_VIDEO_MEMORY: u32 = 0x2000_0000;
    pub const STANDARD_VGA_MODE: u32 = 0x4000_0000;

    pub const KNOWN_CREATE: u32 = BACK_BUFFER
        | COMPLEX
        | FLIP
        | FRONT_BUFFER
        | OFFSCREEN_PLAIN
        | OVERLAY
        | PRIMARY
        | SYSTEM_MEMORY
        | TEXTURE
        | DEVICE_3D
        | VIDEO_MEMORY
        | WRITE_ONLY
        | DEPTH
        | OWN_DC
        | MIPMAP
        | ALLOC_ON_LOAD
        | LOCAL_VIDEO_MEMORY;
}

pub mod caps2 {
    pub const DYNAMIC: u32 = 0x4;
    pub const STATIC: u32 = 0x8;
    pub const TEXTURE_MANAGE: u32 = 0x10;
    pub const OPAQUE: u32 = 0x80;
    pub const CUBEMAP: u32 = 0x200;
    pub const CUBEMAP_FACES: u32 = 0xfc00;
    pub const MIP_SUBLEVEL: u32 = 0x1_0000;
    pub const D3D_TEXTURE_MANAGE: u32 = 0x2_0000;
    pub const DO_NOT_PERSIST: u32 = 0x4_0000;
    pub const NOT_USER_LOCKABLE: u32 = 0x40_0000;
    pub const DISCARD_BACK_BUFFER: u32 = 0x1000_0000;
    pub const ENABLE_ALPHA_CHANNEL: u32 = 0x2000_0000;

    pub const KNOWN_CREATE: u32 = DYNAMIC
        | STATIC
        | TEXTURE_MANAGE
        | OPAQUE
        | D3D_TEXTURE_MANAGE
        | DO_NOT_PERSIST
        | NOT_USER_LOCKABLE
        | DISCARD_BACK_BUFFER
        | ENABLE_ALPHA_CHANNEL;
}

pub mod cooperative {
    pub const FULLSCREEN: u32 = 0x1;
    pub const ALLOW_REBOOT: u32 = 0x2;
    pub const NO_WINDOW_CHANGES: u32 = 0x4;
    pub const NORMAL: u32 = 0x8;
    pub const EXCLUSIVE: u32 = 0x10;
    pub const ALLOW_MODE_X: u32 = 0x40;
    pub const SET_FOCUS_WINDOW: u32 = 0x80;
    pub const SET_DEVICE_WINDOW: u32 = 0x100;
    pub const CREATE_DEVICE_WINDOW: u32 = 0x200;
    pub const MULTITHREADED: u32 = 0x400;
    pub const FPU_SETUP: u32 = 0x800;
    pub const FPU_PRESERVE: u32 = 0x1000;
    pub const ALL: u32 = FULLSCREEN
        | ALLOW_REBOOT
        | NO_WINDOW_CHANGES
        | NORMAL
        | EXCLUSIVE
        | ALLOW_MODE_X
        | SET_FOCUS_WINDOW
        | SET_DEVICE_WINDOW
        | CREATE_DEVICE_WINDOW
        | MULTITHREADED
        | FPU_SETUP
        | FPU_PRESERVE;
}

pub mod lock_flags {
    pub const WAIT: u32 = 0x1;
    pub const READ_ONLY: u32 = 0x10;
    pub const WRITE_ONLY: u32 = 0x20;
    pub const NO_SYS_LOCK: u32 = 0x800;
    pub const DO_NOT_WAIT: u32 = 0x4000;
    pub const NO_DIRTY_UPDATE: u32 = 0x1_0000;
    pub const ALL: u32 = WAIT | READ_ONLY | WRITE_ONLY | NO_SYS_LOCK | DO_NOT_WAIT;
}

pub mod flip_flags {
    pub const WAIT: u32 = 0x1;
    pub const NO_VSYNC: u32 = 0x8;
    pub const DO_NOT_WAIT: u32 = 0x20;
    pub const INTERVAL_SHIFT: u32 = 24;
    pub const INTERVAL_MASK: u32 = 0x0700_0000;
    pub const ALL: u32 = WAIT | NO_VSYNC | DO_NOT_WAIT | INTERVAL_MASK;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub refresh_hz: u32,
}

impl DisplayMode {
    pub(crate) fn check(self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || !matches!(self.depth, 8 | 16 | 32)
            || self.refresh_hz == 0
        {
            return Err(Error::InvalidMode);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteEntry {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorKey {
    pub low: u32,
    pub high: u32,
}

impl ColorKey {
    pub(crate) fn check(self) -> Result<Self> {
        if self.low > self.high {
            return Err(Error::InvalidParams);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorKeyKind {
    SourceBlit,
    DestinationBlit,
    SourceOverlay,
    DestinationOverlay,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlitOp {
    #[default]
    Copy,
    Fill(u32),
    Blackness,
    Whiteness,
    RasterOp {
        code: u8,
        pattern: Option<u32>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlitEffects {
    #[serde(default)]
    pub operation: BlitOp,
    #[serde(default)]
    pub mirror_x: bool,
    #[serde(default)]
    pub mirror_y: bool,
    #[serde(default)]
    pub source_color_key: bool,
    #[serde(default)]
    pub destination_color_key: bool,
    pub source_override: Option<ColorKey>,
    pub destination_override: Option<ColorKey>,
    #[serde(default)]
    pub do_not_wait: bool,
}
