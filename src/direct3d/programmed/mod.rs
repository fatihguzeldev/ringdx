//! Direct3D 8, 9 and 9Ex objects and their version-specific device rules.
use crate::graphics::{ImageError, RenderError};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Version {
    D3d8,
    D3d9,
    D3d9Ex,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(pub u32);
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub const FAIL: Self = Self(0x80004005);
    pub const WRONG_TEXTURE_FORMAT: Self = Self(0x88760818);
    pub const UNSUPPORTED_COLOR_OPERATION: Self = Self(0x88760819);
    pub const UNSUPPORTED_COLOR_ARG: Self = Self(0x8876081a);
    pub const UNSUPPORTED_ALPHA_OPERATION: Self = Self(0x8876081b);
    pub const UNSUPPORTED_ALPHA_ARG: Self = Self(0x8876081c);
    pub const CONFLICTING_TEXTURE_FILTER: Self = Self(0x8876081e);
    pub const CONFLICTING_RENDER_STATE: Self = Self(0x88760821);
    pub const UNSUPPORTED_TEXTURE_FILTER: Self = Self(0x88760822);
    pub const NOT_FOUND: Self = Self(0x88760866);
    pub const MORE_DATA: Self = Self(0x88760867);
    pub const INVALID_CALL: Self = Self(0x8876086c);
    pub const NOT_AVAILABLE: Self = Self(0x8876086a);
    pub const DEVICE_LOST: Self = Self(0x88760868);
    pub const DEVICE_NOT_RESET: Self = Self(0x88760869);
    pub const DEVICE_REMOVED: Self = Self(0x88760870);
    pub const DEVICE_HUNG: Self = Self(0x88760874);
    pub const OUT_OF_VIDEO_MEMORY: Self = Self(0x8876017c);
    pub const OUT_OF_MEMORY: Self = Self(0x8007000e);
    pub const PRESENT_STATISTICS_DISJOINT: Self = Self(0x88760884);
    pub const WAS_STILL_DRAWING: Self = Self(0x8876021c);
}
impl From<ImageError> for Error {
    fn from(value: ImageError) -> Self {
        match value {
            ImageError::InvalidLayout => Self::INVALID_CALL,
            ImageError::OutOfMemory => Self::OUT_OF_VIDEO_MEMORY,
            ImageError::ReadbackRequired | ImageError::Busy => Self::WAS_STILL_DRAWING,
        }
    }
}
impl From<RenderError> for Error {
    fn from(value: RenderError) -> Self {
        match value {
            RenderError::Unsupported => Self::NOT_AVAILABLE,
            RenderError::InvalidCall => Self::INVALID_CALL,
            RenderError::OutOfMemory => Self::OUT_OF_VIDEO_MEMORY,
            RenderError::DeviceLost => Self::DEVICE_LOST,
            RenderError::WouldBlock => Self::WAS_STILL_DRAWING,
        }
    }
}
fn new_id() -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Error::OUT_OF_MEMORY)
}

pub(crate) fn new_shared_token() -> Result<SharedToken> {
    u32::try_from(new_id()?)
        .map(|id| SharedToken(u64::from(id)))
        .map_err(|_| Error::OUT_OF_MEMORY)
}

// FVF identifiers always have bit zero clear. All generated D3D8 tokens share one
// monotonic namespace, so deleted or wrong-kind tokens cannot address a later object.
fn new_token8() -> Result<u32> {
    u32::try_from(new_id()?)
        .ok()
        .and_then(|id| id.checked_mul(2))
        .and_then(|id| id.checked_add(1))
        .ok_or(Error::OUT_OF_MEMORY)
}

pub mod abi;
mod caps;
pub mod com;
mod factory;
mod sampler;
pub use caps::DeviceLimits;
pub use factory::{
    AdapterContext, DeviceCreation, Factory, SdkProfile, direct3d_create8, direct3d_create9,
    direct3d_create9ex,
};
pub mod mono;
pub mod patch;
mod private_data;
mod resources;
pub use private_data::{GuestUnknown, PrivateValue, ResourcePrivateData};
pub use resources::{
    Buffer, BufferKind, LockFlags, Pool, Surface, SurfaceKind, Texture, TextureKind, Usage,
};
mod device;
mod state;
pub use device::{Device, DeviceStatus, PresentStatus, PresentationParameters, SwapEffect};

pub use state::{StateBlock, StateBlockKind, StreamBinding, TextureBinding};

pub(crate) mod interop;
mod memory;
mod sharing;
pub use memory::{Residency, ResourceRef, TextureCreate, VolumeBox, VolumeLock};
pub use sharing::{
    BufferCreate, SharedResources, SharedTextureCreate, SharedTextureDesc, SharedToken,
    SurfaceCreate,
};
mod query;
pub use query::{EventQuery, QueryIssue, QueryType, TimerQuery};
mod depth;
mod dirty;
mod surfaces_ex;
mod targets;
pub use surfaces_ex::{Surface9, SurfaceFormatEx};
mod transfers;
mod validation;

mod shader;
pub use shader::{Declaration, Shader};

mod draw;
mod raster;
pub use draw::{IndexedRange, Primitive};

mod present;
pub use present::{
    DisplayStats, PresentAttempt, PresentRequest, PresentWait, Presented, SwapChain,
};

mod process;

mod fixed;

mod replay;

mod palette;
pub use palette::TexturePalette;
