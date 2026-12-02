pub(crate) const MAX_EXECUTED_INSTRUCTIONS: u32 = 65_536;

pub mod dxbc;

mod layout;
pub use layout::{AttributeFormat, VertexField, VertexLayout};

/// Bytecode acceptance policy for the installed guest runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ShaderVersionPolicy {
    D3d8,
    D3d81,
    D3d9,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum ShaderStage {
    Vertex,
    Pixel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShaderFault {
    Invalid,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderError {
    pub byte_offset: usize,
    pub fault: ShaderFault,
    pub reason: &'static str,
}
impl ShaderError {
    fn invalid(byte_offset: usize, reason: &'static str) -> Self {
        Self {
            byte_offset,
            reason,
            fault: ShaderFault::Invalid,
        }
    }
    fn unsupported(byte_offset: usize, reason: &'static str) -> Self {
        Self {
            byte_offset,
            reason,
            fault: ShaderFault::Unsupported,
        }
    }
}
impl std::fmt::Display for ShaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.reason, self.byte_offset)
    }
}
impl std::error::Error for ShaderError {}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct ShaderUniforms {
    pub float: [[f32; 4]; 256],
    pub int: [[i32; 4]; 16],
    pub bool_: [[u32; 4]; 16],
}
impl Default for ShaderUniforms {
    fn default() -> Self {
        Self {
            float: [[0.; 4]; 256],
            int: [[0; 4]; 16],
            bool_: [[0; 4]; 16],
        }
    }
}
mod profile;
mod tokens;
pub use tokens::{SamplerDimension, ShaderModule};

mod instructions;
mod pipeline;
pub use pipeline::{InputSlot, PipelineShader, Rasterization, TextureSlot};

mod evaluate;
pub use evaluate::{ShaderVector, VertexValue};

mod attributes;

mod flow;

mod model_one;

mod fixed;
pub use fixed::{FixedLight, FixedStage, FixedUniforms};

mod sampling;

mod pixel_flow;
