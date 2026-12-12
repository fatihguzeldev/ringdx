use crate::graphics::{ImageError, RenderError};

mod adapter;
pub use crate::graphics::{AllocationCharge, VideoMemoryInfo};
pub use adapter::{
    Adapter, AdapterClass, AdapterDesc, AdapterMetadata, AdapterRegistry, AdapterSnapshot, Device,
    Diagnostic, DriverInterface, Factory, NotificationTarget,
};

mod keyed;
pub(crate) use keyed::{KeyedOwner, KeyedState, KeyedWait};

mod fullscreen;
pub(crate) use fullscreen::FullscreenState;
pub use fullscreen::{DisplayMode, FrameStatistics, FullscreenLease, ModeChange};

mod capture;
pub(crate) use capture::{CaptureAcquire, CaptureSession};
pub use capture::{
    CaptureCursorShape, CaptureDesc, CaptureFrame, CaptureMove, CapturePoll, CaptureSource,
};
mod frame_latency;
pub use frame_latency::FrameLatencyEvent;
mod decode;
pub use decode::{DecodeBuffers, DecodeSwapChain, DecodedFrame};

mod monitor;
pub(crate) use monitor::{
    GAMMA_BYTES, GAMMA_POINTS, GammaControl, Monitor, OutputClaim, Scanout, closest_mode,
    matching_modes,
};
pub use monitor::{MonitorDesc, MonitorTarget};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub u32);

impl Error {
    pub const INVALID_CALL: Self = Self(0x887a0001);
    pub const NOT_FOUND: Self = Self(0x887a0002);
    pub const MORE_DATA: Self = Self(0x887a0003);
    pub const UNSUPPORTED: Self = Self(0x887a0004);
    pub const DEVICE_REMOVED: Self = Self(0x887a0005);
    pub const FRAME_STATISTICS_DISJOINT: Self = Self(0x887a000b);
    pub const DRIVER_INTERNAL_ERROR: Self = Self(0x887a0020);
    pub const NOT_CURRENTLY_AVAILABLE: Self = Self(0x887a0022);
    pub const ACCESS_LOST: Self = Self(0x887a0026);
    pub const WAIT_TIMEOUT: Self = Self(0x887a0027);
    pub const WAS_STILL_DRAWING: Self = Self(0x887a000a);
    pub const OUT_OF_MEMORY: Self = Self(0x8007000e);
    pub const INVALID_HANDLE: Self = Self(0x80070006);
    pub const NAME_ALREADY_EXISTS: Self = Self(0x887a002c);
    pub const INVALID_ARGUMENT: Self = Self(0x80070057);
}

impl From<RenderError> for Error {
    fn from(error: RenderError) -> Self {
        match error {
            RenderError::InvalidCall => Self::INVALID_CALL,
            RenderError::Unsupported => Self::UNSUPPORTED,
            RenderError::DeviceLost => Self::DEVICE_REMOVED,
            RenderError::OutOfMemory => Self::OUT_OF_MEMORY,
            RenderError::WouldBlock => Self::WAS_STILL_DRAWING,
        }
    }
}

impl From<ImageError> for Error {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::InvalidLayout => Self::INVALID_CALL,
            ImageError::OutOfMemory => Self::OUT_OF_MEMORY,
            ImageError::Busy | ImageError::ReadbackRequired => Self::WAS_STILL_DRAWING,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

mod swap_chain;
pub(crate) use swap_chain::SwapChainDetails;
pub use swap_chain::present::{
    PRESENT_DO_NOT_SEQUENCE, PRESENT_DO_NOT_WAIT, PRESENT_RESTART, PRESENT_RESTRICT_TO_OUTPUT,
    PRESENT_TEST, PresentParameters, PresentScroll, PresentStatus,
};
pub(crate) use swap_chain::{BASE_SWAP_CHAIN_FLAGS, FRAME_LATENCY_WAITABLE_OBJECT, GDI_COMPATIBLE};
pub use swap_chain::{
    BackBuffer, CoreWindowLease, OffscreenFrame, Output, ResizeBuffers, SwapChain, SwapChainDesc,
    SwapChainTarget, SwapEffect,
};
