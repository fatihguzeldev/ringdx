use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Buffer, PixelData, ProgramDraw, Rect, Texture};

pub type Palette = Arc<[[u8; 4]; 256]>;
pub type GammaRamp = Arc<[[u16; 3]; 256]>;

#[derive(Debug)]
pub enum Command {
    Upload {
        texture: Texture,
        rect: Rect,
        pixels: Arc<PixelData>,
    },
    UploadBuffer {
        buffer: Buffer,
        offset: u32,
        bytes: Vec<u8>,
    },
    CopyDepthStencil {
        source: Texture,
        target: Texture,
    },
    DepthUpload {
        target: Texture,
        rect: Rect,
        stencil: bool,
        values: Vec<u32>,
    },
    Fence,
    Timestamp(super::Timestamp),
    Blit(Blit),
    Scale(Scale),
    Clear(Clear),
    Draw(Draw),
    ProgramDraw(Box<ProgramDraw>),
    Preload(Texture),
    EvictManaged,
    Present(Present),
}

#[derive(Clone, Debug)]
pub struct Blit {
    pub source: Option<Texture>,
    pub target: Texture,
    pub source_rect: Rect,
    pub target_rect: Rect,
    pub clips: Vec<Rect>,
    pub source_palette: Option<Palette>,
    pub target_palette: Option<Palette>,
    pub source_key: Option<[u32; 2]>,
    pub target_key: Option<[u32; 2]>,
    pub fill: Option<u32>,
    pub rop: u8,
    pub mirror_x: bool,
    pub mirror_y: bool,
}

#[derive(Clone, Debug)]
pub struct Scale {
    pub source: Texture,
    pub target: Texture,
    pub source_rect: Rect,
    pub target_rect: Rect,
}

#[derive(Clone, Debug)]
pub struct Present {
    pub texture: Texture,
    pub palette: Option<Palette>,
    pub overlays: Vec<Blit>,
    pub gamma: Option<GammaRamp>,
    pub color_transform: Option<ColorTransform>,
}

#[derive(Clone, Copy, Debug)]
pub struct ColorTransform {
    pub matrix: [[f32; 3]; 3],
    pub offset: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct Clear {
    pub target: Option<Texture>,
    pub depth: Option<Texture>,
    pub rects: Vec<Rect>,
    pub color: Option<u32>,
    pub depth_value: Option<f32>,
    pub stencil_value: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Draw {
    pub target: Texture,
    pub depth: Option<Texture>,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub topology: Topology,
    pub stages: Vec<TextureStage>,
    pub state: RasterState,
}

#[repr(C)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertex {
    pub position: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub texcoords: [[f32; 4]; 8],
    pub fog: f32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Topology {
    PointList,
    LineList,
    TriangleList,
}

#[derive(Clone, Debug)]
pub struct TextureStage {
    pub texture: Option<Texture>,
    pub mipmaps: Vec<Texture>,
    pub palette: Option<Palette>,
    pub coordinate: u8,
    pub projected: bool,
    pub color_op: u32,
    pub color_args: [u32; 3],
    pub alpha_op: u32,
    pub alpha_args: [u32; 3],
    pub address_u: u32,
    pub address_v: u32,
    pub mag_filter: u32,
    pub min_filter: u32,
    pub mip_filter: u32,
    pub constant: u32,
    pub result_arg: u32,
    pub border_color: u32,
    pub bump_matrix: [f32; 4],
    pub bump_scale: f32,
    pub bump_offset: f32,
}

impl Default for TextureStage {
    fn default() -> Self {
        Self {
            texture: None,
            mipmaps: Vec::new(),
            palette: None,
            coordinate: 0,
            projected: false,
            color_op: 1,
            color_args: [1, 2, 1],
            alpha_op: 1,
            alpha_args: [1, 2, 1],
            address_u: 1,
            address_v: 1,
            mag_filter: 1,
            min_filter: 1,
            mip_filter: 0,
            constant: 0,
            result_arg: 1,
            border_color: 0,
            bump_matrix: [0.0; 4],
            bump_scale: 0.0,
            bump_offset: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct StencilState {
    pub fail: u32,
    pub depth_fail: u32,
    pub pass: u32,
    pub function: u32,
    pub reference: u32,
    pub read_mask: u32,
    pub write_mask: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AlphaTest {
    pub function: u32,
    pub reference: u8,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BlendState {
    pub source: u32,
    pub destination: u32,
    pub operation: u32,
}

#[derive(Clone, Debug)]
pub struct RasterState {
    pub viewport: Option<Viewport>,
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_func: u32,
    pub stencil: Option<StencilState>,
    pub alpha_test: Option<AlphaTest>,
    pub blend: Option<BlendState>,
    pub cull_mode: u32,
    pub fill_mode: u32,
    pub color_write_mask: u32,
    pub fog_color: u32,
    pub fog_enabled: bool,
    pub specular_enabled: bool,
    pub texture_factor: u32,
    pub dither: bool,
    pub depth_bias: i32,
}

impl Default for RasterState {
    fn default() -> Self {
        Self {
            viewport: None,
            depth_test: false,
            depth_write: false,
            depth_func: 4,
            stencil: None,
            alpha_test: None,
            blend: None,
            cull_mode: 1,
            fill_mode: 3,
            color_write_mask: 15,
            fog_color: 0,
            fog_enabled: false,
            specular_enabled: false,
            texture_factor: 0xffff_ffff,
            dither: false,
            depth_bias: 0,
        }
    }
}
