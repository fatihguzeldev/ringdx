use std::{ops::Range, rc::Rc};

use super::{
    AddressMode, BlendFactor, Compare, Cull, Image, Rect, RenderError, SamplerState, StencilState,
};
use crate::shaders::{FixedUniforms, PipelineShader, ShaderUniforms};

pub type MatrixPalette = [[[f32; 4]; 4]; 256];

/// Geometry blending can bind a matrix palette. Ordinary draws share only the fixed-pass uniforms.
#[derive(Debug, Default)]
pub struct FixedBindings {
    pub uniforms: FixedUniforms,
    pub palette: Option<Rc<MatrixPalette>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Assembly {
    Points,
    Lines,
    LineStrip,
    Triangles,
    TriangleStrip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IndexWidth {
    U16,
    U32,
}

// Both rendering paths consume the same host snapshots and resident buffer ranges.
pub use super::modern::{
    BufferData, BufferMemory, IndexBuffer as Elements, VertexStream as Stream,
};

/// Geometry operations which require fetching records from a device-only allocation.
pub enum Gather {
    /// Interpolate one device field using (control index, value, du, dv)
    /// weights shared by every device field in the patch.
    Patch {
        weights: BufferMemory,
        output: BufferMemory,
        offset: u32,
        stride: u32,
        destination: u32,
        pitch: u32,
        format: crate::shaders::AttributeFormat,
        method: u8,
    },
    Indices {
        first: u32,
        count: u32,
        format: IndexWidth,
        valid: Range<u32>,
        base: i32,
        fan: bool,
    },
    Repeat {
        offset: u32,
        stride: u32,
        bytes: u32,
        count: u32,
        divisor: u32,
    },
}

/// Levels are consecutive, with each level's cube faces or volume slices contiguous.
#[derive(Clone, Debug)]
pub struct Samples {
    pub images: Vec<Image>,
    pub layers: u32,
    pub sampler: SamplerState,
    pub address_w: AddressMode,
    pub mipmapped: bool,
    pub options: SamplingOptions,
    pub srgb: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct SamplingOptions {
    /// Axes which mirror negative coordinates once, before clamping U/V/W.
    pub mirror_once: [bool; 3],
    pub border: [u8; 4],
    pub lod_bias: f32,
    pub first_mip: u8,
    pub max_anisotropy: u8,
}

impl Default for SamplingOptions {
    fn default() -> Self {
        Self {
            mirror_once: [false; 3],
            border: [0; 4],
            lod_bias: 0.,
            first_mip: 0,
            max_anisotropy: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlendOp {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Blend {
    pub source: BlendFactor,
    pub destination: BlendFactor,
    pub op: BlendOp,
}

impl Blend {
    pub(crate) fn uses_second_source(self) -> bool {
        self.source.uses_second_source() || self.destination.uses_second_source()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillMode {
    Points,
    Wireframe,
    #[default]
    Solid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub enum LogicOp {
    Clear,
    Set,
    Copy,
    CopyInverted,
    Noop,
    Invert,
    And,
    Nand,
    Or,
    Nor,
    Xor,
    Equiv,
    AndReverse,
    AndInverted,
    OrReverse,
    OrInverted,
}

impl LogicOp {
    pub(crate) fn from_raw(value: u32) -> Option<Self> {
        use LogicOp::*;
        [
            Clear,
            Set,
            Copy,
            CopyInverted,
            Noop,
            Invert,
            And,
            Nand,
            Or,
            Nor,
            Xor,
            Equiv,
            AndReverse,
            AndInverted,
            OrReverse,
            OrInverted,
        ]
        .get(value as usize)
        .copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Raster {
    pub fill: FillMode,
    pub last_pixel: bool,
    pub cull: Cull,
    pub depth_test: Compare,
    pub depth_write: bool,
    pub depth_bias: i32,
    pub stencil: Option<StencilState>,
    pub ccw_stencil: Option<StencilState>,
    /// RGB and alpha blend equations, applied to every active color attachment.
    pub blend: Option<[Blend; 2]>,
    pub logic_op: Option<LogicOp>,
    pub forced_sample_count: u32,
    pub conservative: ConservativeRasterizationMode,
    pub write_mask: [u8; 4],
    pub srgb_write: bool,
    pub sample_mask: u32,
}
impl Default for Raster {
    fn default() -> Self {
        Self {
            fill: FillMode::Solid,
            last_pixel: true,
            cull: Cull::None,
            depth_test: Compare::Always,
            depth_write: false,
            depth_bias: 0,
            stencil: None,
            ccw_stencil: None,
            blend: None,
            logic_op: None,
            forced_sample_count: 0,
            conservative: ConservativeRasterizationMode::Off,
            write_mask: [15; 4],
            srgb_write: false,
            sample_mask: u32::MAX,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ConservativeRasterizationMode {
    #[default]
    Off = 0,
    On = 1,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointSize {
    pub size: f32,
    pub min: f32,
    pub max: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub near: f32,
    pub far: f32,
}

/// The device resolves its bindings at the draw call. The backend retains the resources needed by queued GPU commands.
pub struct Draw<'a> {
    pub colors: &'a [Option<Image>],
    pub depth: Option<&'a Image>,
    pub shader: &'a Rc<PipelineShader>,
    pub registers: [&'a Rc<ShaderUniforms>; 2],
    pub fixed: Option<&'a Rc<FixedBindings>>,
    pub streams: &'a [Stream],
    pub indices: Option<&'a Elements>,
    pub primitive: Assembly,
    pub range: Range<u32>,
    pub base_vertex: i32,
    pub instances: u32,
    /// Same order as the linked shader's texture inputs.
    pub textures: &'a [Samples],
    pub raster: Raster,
    pub viewport: Option<Viewport>,
    pub points: Option<PointSize>,
    pub scissor: Option<Rect>,
    pub stencil_reference: u32,
    pub blend_constant: Option<u32>,
}

mod prepared;
pub use prepared::PreparedDraw;

pub trait Backend {
    fn gather(&mut self, _input: &BufferMemory, _op: Gather) -> Result<BufferMemory, RenderError> {
        Err(RenderError::Unsupported)
    }

    fn draw(&mut self, draw: &Draw<'_>) -> Result<(), RenderError>;

    fn draw_prepared(
        &mut self,
        prepared: &Rc<PreparedDraw>,
        range: Range<u32>,
        registers: [&Rc<ShaderUniforms>; 2],
    ) -> Result<(), RenderError> {
        self.draw(&prepared.packet(range, registers))
    }

    /// Caller-supplied geometry is a snapshot for this draw. Backends may stage it in the batch.
    fn draw_transient(&mut self, draw: &Draw<'_>) -> Result<(), RenderError> {
        self.draw(draw)
    }
}
