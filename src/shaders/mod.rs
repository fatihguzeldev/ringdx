//! Validation and lowering for the Direct3D 8 and 9 shader token formats.

mod combiner;
pub(crate) use combiner::CombinerStage;
mod declaration;
mod decode;
mod legacy;
mod lower;
mod subroutines;
mod vertex;

use std::fmt;

pub(crate) use declaration::PatchMethod;
pub use declaration::{Semantic, SemanticUsage, VertexDeclaration, VertexElement, VertexFormat};
pub use decode::Shader;
pub use lower::{Attribute, LinkedProgram, OCCLUSION_TARGET, Sampler};
pub(crate) use vertex::VertexResult;

/// Uniform byte layout used by each translated stage, independent of device state.
pub const FLOAT_CONSTANTS: usize = 256;
pub const INTEGER_CONSTANTS: usize = 16;
pub const BOOLEAN_CONSTANTS: usize = 16;
pub const CONSTANT_BLOCK_BYTES: usize =
    16 * (FLOAT_CONSTANTS + INTEGER_CONSTANTS + BOOLEAN_CONSTANTS + 2 * 8);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Api {
    D3d8,
    D3d9,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Stage {
    Vertex,
    Pixel,
}

impl Stage {
    pub(crate) fn opaque_mask_override(self) -> &'static str {
        match self {
            Self::Vertex => "vs_opaque_samplers",
            Self::Pixel => "ps_opaque_samplers",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TextureDimension {
    D2,
    Cube,
    D3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorKind {
    Invalid(&'static str),
    Unsupported(&'static str),
    Opcode(u16),
    Link(&'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderError {
    byte_offset: usize,
    kind: ErrorKind,
}

impl ShaderError {
    fn invalid(byte_offset: usize, reason: &'static str) -> Self {
        Self {
            byte_offset,
            kind: ErrorKind::Invalid(reason),
        }
    }

    fn unsupported(byte_offset: usize, reason: &'static str) -> Self {
        Self {
            byte_offset,
            kind: ErrorKind::Unsupported(reason),
        }
    }

    fn opcode(byte_offset: usize, opcode: u16) -> Self {
        Self {
            byte_offset,
            kind: ErrorKind::Opcode(opcode),
        }
    }

    fn link(reason: &'static str) -> Self {
        Self {
            byte_offset: 0,
            kind: ErrorKind::Link(reason),
        }
    }

    pub fn byte_offset(self) -> usize {
        self.byte_offset
    }

    pub fn kind(self) -> ErrorKind {
        self.kind
    }

    pub fn is_unsupported(self) -> bool {
        matches!(self.kind, ErrorKind::Unsupported(_) | ErrorKind::Opcode(_))
    }
}

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ErrorKind::Invalid(reason) => write!(
                f,
                "invalid shader data at byte {} ({reason})",
                self.byte_offset
            ),
            ErrorKind::Unsupported(reason) => write!(
                f,
                "unsupported shader feature at byte {} ({reason})",
                self.byte_offset
            ),
            ErrorKind::Opcode(opcode) => write!(
                f,
                "unsupported shader opcode {opcode:#06x} at byte {}",
                self.byte_offset
            ),
            ErrorKind::Link(reason) => write!(f, "shader link failed ({reason})"),
        }
    }
}

impl std::error::Error for ShaderError {}

fn words(bytes: &[u8], limit: usize) -> Result<Vec<u32>, ShaderError> {
    if !bytes.len().is_multiple_of(4) || bytes.len() / 4 > limit {
        return Err(ShaderError::invalid(0, "invalid token stream size"));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect())
}
