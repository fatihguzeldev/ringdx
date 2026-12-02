use super::{
    ComputeConstantBuffer, Input, Shader, ShaderError, Stage, SystemValue,
    container::Container,
    tokens::{AttributeRange, Program, register_count},
    wgsl,
};

pub const DOMAIN_CONSTANT_BINDING_BASE: u32 = 5;
pub const DOMAIN_WORKGROUP_SIZE: u32 = 64;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TessellationDomain {
    Isoline,
    Triangle,
    Quad,
}

impl TessellationDomain {
    pub(super) fn decode(kind: u32, at: usize) -> Result<Self, ShaderError> {
        match kind {
            1 => Ok(Self::Isoline),
            2 => Ok(Self::Triangle),
            3 => Ok(Self::Quad),
            _ => Err(ShaderError::invalid(at, "DXBC tessellation domain")),
        }
    }

    pub const fn coordinates(self) -> u8 {
        match self {
            Self::Isoline | Self::Quad => 2,
            Self::Triangle => 3,
        }
    }

    pub(super) fn factor_system(self, factor: u32) -> Option<(SystemValue, u32)> {
        use SystemValue::{InsideTessFactor, TessFactor};
        match (self, factor) {
            (Self::Quad, 11..=14) => Some((TessFactor, factor - 11)),
            (Self::Quad, 15..=16) => Some((InsideTessFactor, factor - 15)),
            (Self::Triangle, 17..=19) => Some((TessFactor, factor - 17)),
            (Self::Triangle, 20) => Some((InsideTessFactor, 0)),
            (Self::Isoline, 21..=22) => Some((TessFactor, 22 - factor)),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct DomainDeclarations {
    pub shape: Option<TessellationDomain>,
    pub control_points: Option<u32>,
    pub position_mask: u8,
    pub patch_masks: [u8; 32],
    pub patch_reads: [u8; 32],
    pub patch_ranges: [Option<AttributeRange>; 32],
    pub relative_patch: bool,
}

#[derive(Debug)]
pub struct DomainShader {
    shader: Shader,
    patch: Vec<Input>,
    source: String,
}

impl DomainShader {
    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        let Container {
            program,
            aon9,
            input,
            output,
            patch,
        } = Container::parse(bytes)?;
        if aon9.is_some()
            || input.iter().chain(&output).any(|param| {
                !matches!(
                    param.system_value,
                    SystemValue::Arbitrary | SystemValue::Position
                )
            })
            || patch.iter().any(|param| {
                !matches!(
                    param.system_value,
                    SystemValue::Arbitrary
                        | SystemValue::TessFactor
                        | SystemValue::InsideTessFactor
                )
            })
        {
            return Err(ShaderError::unsupported(
                program.offset,
                "DXBC domain stage interface",
            ));
        }
        let shader = Shader {
            stage: Stage::Domain,
            downlevel: None,
            program: Program::parse(program, Stage::Domain, &input, &output, &patch)?,
            input,
            output,
        };
        let source = wgsl::emit_domain(&shader);
        Ok(Self {
            shader,
            patch,
            source,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn domain(&self) -> TessellationDomain {
        self.shader.program.domain.shape.unwrap()
    }

    pub fn control_point_count(&self) -> u32 {
        self.shader.program.domain.control_points.unwrap()
    }

    pub fn control_points(&self) -> &[Input] {
        &self.shader.input
    }

    pub fn patch_constants(&self) -> &[Input] {
        &self.patch
    }

    pub fn outputs(&self) -> &[Input] {
        &self.shader.output
    }

    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.shader.program.constants
    }

    pub fn control_register_count(&self) -> u32 {
        register_count(&self.shader.program.input_masks)
    }

    pub fn patch_register_count(&self) -> u32 {
        register_count(&self.shader.program.domain.patch_masks)
    }

    pub fn output_register_count(&self) -> u32 {
        register_count(&self.shader.program.declared_outputs)
    }

    pub fn control_read_masks(&self) -> &[u8] {
        &self.shader.program.input_read[..self.control_register_count() as usize]
    }

    pub fn patch_read_masks(&self) -> &[u8] {
        &self.shader.program.domain.patch_reads[..self.patch_register_count() as usize]
    }
}
