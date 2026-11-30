use std::{ops::Range, sync::Arc};

use crate::shaders::{LinkedProgram, Stage};

use super::{Buffer, Occlusion, RasterState, Rect, Texture};

/// Immutable uniform snapshot. Layout matches the emitted wgsl uniform block.
#[repr(C)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
#[derive(Clone, Copy, Debug)]
pub struct ConstantBank {
    pub floats: [[f32; 4]; 256],
    pub integers: [[i32; 4]; 16],
    pub booleans: [[u32; 4]; 16],
    pub bump_stage: [[[f32; 4]; 2]; 8],
}

impl Default for ConstantBank {
    fn default() -> Self {
        Self {
            floats: [[0.0; 4]; 256],
            integers: [[0; 4]; 16],
            booleans: [[0; 4]; 16],
            bump_stage: [[[0.0; 4]; 2]; 8],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProgramStream {
    pub slot: u32,
    pub buffer: Buffer,
    pub offset: u32,
    pub stride: u32,
    pub per_instance: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IndexFormat {
    Uint16,
    Uint32,
}

impl IndexFormat {
    pub const fn bytes(self) -> u32 {
        match self {
            Self::Uint16 => 2,
            Self::Uint32 => 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProgramIndices {
    pub buffer: Buffer,
    pub offset: u32,
    pub format: IndexFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProgramTopology {
    PointList,
    LineList,
    LineStrip,
    TriangleList,
    TriangleStrip,
}

#[derive(Clone, Debug)]
pub struct ProgramTexture {
    pub srgb: bool,
    pub mono_kernel: Option<[u8; 2]>,
    pub stage: Stage,
    pub slot: u32,
    pub texture: Texture,
    /// Planes after the first, ordered by mip level then face or depth slice.
    pub mipmaps: Vec<Texture>,
    pub layers: u32,
    pub address_u: u32,
    pub address_v: u32,
    pub address_w: u32,
    pub mag_filter: u32,
    pub min_filter: u32,
    pub mip_filter: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct FogParameters {
    pub table: u32,
    pub vertex: u32,
    pub range: bool,
    pub start: f32,
    pub end: f32,
    pub density: f32,
}

impl Default for FogParameters {
    fn default() -> Self {
        Self {
            table: 0,
            vertex: 0,
            range: false,
            start: 0.,
            end: 1.,
            density: 1.,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DrawFog {
    pub parameters: FogParameters,
    pub world_view: [[f32; 4]; 4],
    pub w_based: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PointParameters {
    pub size: f32,
    pub min: f32,
    pub max: f32,
    pub sprite: bool,
    pub scale: bool,
    pub attenuation: [f32; 3],
}

impl PointParameters {
    pub const MAX_SIZE: f32 = 64.0;
}

impl Default for PointParameters {
    fn default() -> Self {
        Self {
            size: 1.,
            min: 1.,
            max: Self::MAX_SIZE,
            sprite: false,
            scale: false,
            attenuation: [1., 0., 0.],
        }
    }
}

/// Fully resolved GPU operation. The API owner checks bounds and publishes it atomically.
#[derive(Clone, Debug)]
pub struct ProgramDraw {
    pub srgb_write: bool,
    pub extra_write_masks: [u32; 3],
    pub alpha_blend: Option<super::BlendState>,
    pub blend_factor: u32,
    pub clip_planes: [[f32; 4]; 6],
    pub targets: Vec<Option<Texture>>,
    pub depth: Option<Texture>,
    pub program: Arc<LinkedProgram>,
    pub streams: Vec<ProgramStream>,
    pub indices: Option<ProgramIndices>,
    pub range: Range<u32>,
    pub base_vertex: i32,
    pub instances: u32,
    pub topology: ProgramTopology,
    pub state: RasterState,
    pub scissor: Option<Rect>,
    pub textures: Vec<ProgramTexture>,
    pub vertex_constants: Arc<ConstantBank>,
    pub pixel_constants: Arc<ConstantBank>,
    pub fog: Option<DrawFog>,
    pub points: Option<(PointParameters, [[f32; 4]; 4])>,
    pub lighting: Option<Arc<super::VertexLighting>>,
    pub fixed_transform: Option<Arc<[[f32; 4]; 4]>>,
    pub occlusion: Vec<Occlusion>,
}
