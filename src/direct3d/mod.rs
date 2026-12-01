//! Direct3D Immediate Mode. A device keeps the public DirectDraw surface bound;
//! commands resolve that surface's current allocation when they are accepted.
mod state;
mod vertex;
use crate::directdraw::{self, Surface};
use crate::graphics::{Clear, DrawTopology, PixelFormat, Rect, RenderError, Renderer};
pub use state::BlockKind;
use state::{Block, Key, Values};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{cell::RefCell, rc::Rc};
pub use vertex::{
    FVF_LVERTEX, FVF_TLVERTEX, FVF_VERTEX, IDENTITY, Light, LightType, Material, Matrix, Stream,
    StridedVertices, VertexFormat, Viewport, ViewportProjection,
};

pub type Result<T> = std::result::Result<T, Direct3dError>;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Direct3dError(pub u32);
impl Direct3dError {
    pub const INVALID_PARAMETERS: Self = Self(0x8007_0057);
    pub const NO_INTERFACE: Self = Self(0x8000_4002);
    pub const UNSUPPORTED: Self = Self(0x8000_4001);
    pub const OUT_OF_MEMORY: Self = Self(0x8007_000e);
    pub const EXECUTE_LOCKED: Self = Self::legacy(714);
    pub const EXECUTE_NOT_LOCKED: Self = Self::legacy(715);
    pub const EXECUTE_FAILED: Self = Self::legacy(716);
    pub const INVALID_VIEWPORT: Self = Self::legacy(735);
    pub const INVALID_PRIMITIVE: Self = Self::legacy(736);
    pub const INVALID_VERTEX_TYPE: Self = Self::legacy(737);
    pub const IN_SCENE: Self = Self::legacy(760);
    pub const NOT_IN_SCENE: Self = Self::legacy(761);
    pub const IN_BEGIN: Self = Self::legacy(770);
    pub const NOT_IN_BEGIN: Self = Self::legacy(771);
    pub const INVALID_VERTEX: Self = Self::legacy(2048);
    pub const BUFFER_LOCKED: Self = Self::legacy(2062);
    pub const DEPTH_MISSING: Self = Self::legacy(2070);
    pub const STENCIL_MISSING: Self = Self::legacy(2071);
    pub const CONFLICTING_RENDER_STATE: Self = Self::legacy(2081);
    pub const INVALID_MATRIX: Self = Self::legacy(2084);
    pub const TOO_MANY_VERTICES: Self = Self::legacy(2085);
    const fn legacy(code: u32) -> Self {
        Self(0x8876_0000 | code)
    }
}
impl From<directdraw::Error> for Direct3dError {
    fn from(e: directdraw::Error) -> Self {
        Self(e.hresult() as u32)
    }
}
impl From<RenderError> for Direct3dError {
    fn from(e: RenderError) -> Self {
        match e {
            RenderError::InvalidCall => Self::INVALID_PARAMETERS,
            RenderError::Unsupported => Self::UNSUPPORTED,
            RenderError::DeviceLost => directdraw::Error::SurfaceLost.into(),
            RenderError::WouldBlock => directdraw::Error::WasStillDrawing.into(),
            RenderError::OutOfMemory => Self::OUT_OF_MEMORY,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    V1,
    V2,
    V3,
    V7,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive {
    Points,
    Lines,
    LineStrip,
    Triangles,
    TriangleStrip,
    TriangleFan,
}
impl Primitive {
    fn topology(self) -> DrawTopology {
        match self {
            Self::Points => DrawTopology::PointList,
            Self::Lines | Self::LineStrip => DrawTopology::LineList,
            _ => DrawTopology::TriangleList,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexType {
    Unlit,
    Lit,
    Transformed,
}
impl VertexType {
    fn fvf(self) -> u32 {
        match self {
            Self::Unlit => FVF_VERTEX,
            Self::Lit => FVF_LVERTEX,
            Self::Transformed => FVF_TLVERTEX,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Statistics {
    pub draws: u64,
    pub points: u64,
    pub lines: u64,
    pub triangles: u64,
    pub processed_vertices: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClipStatus {
    pub flags: u32,
    pub status: u32,
    pub extent: [f32; 6],
}
fn token() -> Result<u32> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Direct3dError::OUT_OF_MEMORY)
}

#[derive(Clone)]
pub struct ViewportObject {
    id: u32,
    data: Rc<RefCell<ViewportData>>,
}
struct ViewportData {
    owner: Option<u32>,
    viewport: Viewport,
    background: Option<u32>,
    lights: Vec<(u32, Light)>,
}
impl ViewportObject {
    pub fn new(viewport: Viewport) -> Result<Self> {
        viewport.validate()?;
        Ok(Self {
            id: token()?,
            data: Rc::new(RefCell::new(ViewportData {
                owner: None,
                viewport,
                background: None,
                lights: Vec::new(),
            })),
        })
    }
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn get(&self) -> Viewport {
        self.data.borrow().viewport
    }
    pub fn set(&self, viewport: Viewport) -> Result<()> {
        viewport.validate()?;
        self.data.borrow_mut().viewport = viewport;
        Ok(())
    }
    pub fn set_background(&self, material: Option<u32>) {
        self.data.borrow_mut().background = material
    }
    pub fn attach_light(&self, light: Light) -> Result<u32> {
        light.validate()?;
        let id = token()?;
        self.data.borrow_mut().lights.push((id, light));
        Ok(id)
    }
    pub fn remove_light(&self, id: u32) -> Result<()> {
        let mut v = self.data.borrow_mut();
        let i = v
            .lights
            .iter()
            .position(|x| x.0 == id)
            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
        v.lights.remove(i);
        Ok(())
    }
}
