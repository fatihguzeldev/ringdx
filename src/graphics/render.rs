use super::Image;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct DrawVertex {
    pub clip_position: [f32; 4],
    pub color: [f32; 4],
    pub texcoord: [f32; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DrawTopology {
    PointList,
    LineList,
    #[default]
    TriangleList,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Compare {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    #[default]
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cull {
    #[default]
    None,
    Clockwise,
    CounterClockwise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlendFactor {
    Zero,
    One,
    SrcColor,
    InvSrcColor,
    SrcAlpha,
    InvSrcAlpha,
    DstAlpha,
    InvDstAlpha,
    DstColor,
    InvDstColor,
    SrcAlphaSat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DrawState {
    pub topology: DrawTopology,
    pub depth_test: Compare,
    pub depth_write: bool,
    pub cull: Cull,
    pub blend: Option<(BlendFactor, BlendFactor)>,
    pub alpha_test: Compare,
    pub alpha_ref: u8,
}

/// Resolved backing allocations, borrowed for the duration of an immediate draw.
pub struct Draw<'a> {
    pub target: &'a Image,
    pub depth: Option<&'a Image>,
    pub texture: Option<&'a Image>,
    pub vertices: &'a [DrawVertex],
    /// Empty for a non-indexed draw.
    pub indices: &'a [u32],
    pub state: DrawState,
}

pub struct Clear<'a> {
    pub target: &'a Image,
    pub depth: Option<&'a Image>,
    /// Empty to clear the entire attachment.
    pub rects: &'a [Rect],
    pub color: Option<[f32; 4]>,
    pub z: Option<f32>,
    pub stencil: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
    InvalidCall,
    Unsupported,
    DeviceLost,
    OutOfMemory,
    WouldBlock,
}

/// The API supplies validated, resolved state. Implementations can encode it
/// immediately or retain the necessary allocations until their GPU work retires.
pub trait Renderer {
    fn draw(&mut self, draw: Draw<'_>) -> Result<(), RenderError>;
    fn clear(&mut self, clear: Clear<'_>) -> Result<(), RenderError>;
    fn preload(&mut self, _image: &Image) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn evict(&mut self, _image: &Image) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn resolve_indexed(
        &mut self,
        _indices: &Image,
        _palette: &Image,
    ) -> Result<Image, RenderError> {
        Err(RenderError::Unsupported)
    }
    /// Copy one native-format rectangle without a CPU visibility boundary.
    fn copy_rect(
        &mut self,
        _source: &Image,
        _region: Rect,
        _dest: &Image,
        _x: u32,
        _y: u32,
    ) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
}
