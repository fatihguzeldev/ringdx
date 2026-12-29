//! Explicit Direct3D queues on a single renderer.
mod commands;
mod compute;
mod descriptors;
mod device;
mod draw;
mod execution;
pub(crate) mod features;
pub(crate) mod feedback;
mod fence;
mod indirect;
pub(crate) mod interop;
mod queries;
mod queue;
mod resources;
pub(crate) mod root;
mod state;
pub(crate) mod texture;
mod tiled;

use crate::{dxgi, graphics::RenderError};
pub(crate) use commands::{
    Barriers, BufferRegion, Decoded, FeedbackRegion, Fill, ResourceHandle, TextureClear,
};
pub use commands::{CommandAllocator, CommandList};
pub use compute::{ComputePipeline, ComputeTable};
pub use descriptors::ShaderTable;
pub use device::{Device, Devices};
pub(crate) use draw::pass;
pub(crate) use draw::{
    Attachment, AttachmentRange, Bound, BufferTargetRange, Element, OutputState,
};
pub use draw::{BufferRenderTarget, GraphicsPipeline, GraphicsTable, ShaderSet};
pub use features::Qualification;
pub use fence::Fence;
pub use indirect::{CommandSignature, IndirectInput, IndirectOperation};
pub use queries::{QueryHeap, QueryHeapType, QueryType};
pub use queue::CommandQueue;
pub use resources::{Buffer, BufferHeap, BufferLease, HeapType, MappedBuffer};
pub(crate) use state::{BackBufferState, enhanced};
pub use state::{ResourceState, Transition};
pub use texture::{Texture, TextureHeap};
pub use tiled::{Reserved, TileHeap};

pub(crate) const CREATE_NOT_RESIDENT: u32 = 0x800;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueType {
    Direct,
    Compute,
    Copy,
    Bundle,
    VideoProcess,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(pub u32);
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const INVALID_ARGUMENT: Self = Self(dxgi::Error::INVALID_ARGUMENT.0);
    pub const INVALID_CALL: Self = Self(dxgi::Error::INVALID_CALL.0);
    pub const UNSUPPORTED: Self = Self(dxgi::Error::UNSUPPORTED.0);
    pub const DEVICE_REMOVED: Self = Self(dxgi::Error::DEVICE_REMOVED.0);
    pub const OUT_OF_MEMORY: Self = Self(dxgi::Error::OUT_OF_MEMORY.0);
    pub const WAS_STILL_DRAWING: Self = Self(dxgi::Error::WAS_STILL_DRAWING.0);
    pub const NO_INTERFACE: Self = Self(0x8000_4002);
    pub const FAIL: Self = Self(0x8000_4005);
}

impl From<dxgi::Error> for Error {
    fn from(error: dxgi::Error) -> Self {
        Self(error.0)
    }
}

impl From<Error> for dxgi::Error {
    fn from(error: Error) -> Self {
        Self(error.0)
    }
}

impl From<RenderError> for Error {
    fn from(error: RenderError) -> Self {
        dxgi::Error::from(error).into()
    }
}
