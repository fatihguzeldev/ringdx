use super::{
    ComputeConstantBuffer, Input, Shader, ShaderError, Stage, SystemValue, container::Container,
    tokens::Program, wgsl,
};

pub const GEOMETRY_WORKGROUP_SIZE: u32 = 64;
pub const GEOMETRY_CONSTANT_BINDING_BASE: u32 = 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GeometryInput {
    Point,
    Line,
    Triangle,
    LineAdjacency,
    TriangleAdjacency,
}

impl GeometryInput {
    pub const fn vertices(self) -> u32 {
        match self {
            Self::Point => 1,
            Self::Line => 2,
            Self::Triangle => 3,
            Self::LineAdjacency => 4,
            Self::TriangleAdjacency => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GeometryOutput {
    PointList,
    LineStrip,
    TriangleStrip,
}

#[derive(Debug, Default)]
pub(super) struct GeometryDeclarations {
    pub input: Option<GeometryInput>,
    pub output: Option<GeometryOutput>,
    pub max_vertices: Option<u32>,
    pub instances: Option<u32>,
    pub input_rows: [u32; 32],
    pub attribute_ranges: [Option<AttributeRange>; 32],
    pub relative_input: bool,
    pub relative_attribute: bool,
    pub declared_ids: [bool; 2],
    pub read_ids: [bool; 2],
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AttributeRange {
    pub start: u32,
    pub end: u32,
    pub mask: u8,
}

#[derive(Debug)]
pub struct GeometryShader {
    shader: Shader,
    source: String,
}

impl GeometryShader {
    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        let Container {
            program,
            aon9,
            input,
            output,
        } = Container::parse(bytes)?;
        if aon9.is_some() {
            return Err(ShaderError::invalid(
                program.offset,
                "invalid DXBC geometry profile",
            ));
        }
        if input.iter().any(|param| {
            !matches!(
                param.system_value,
                SystemValue::Arbitrary
                    | SystemValue::Position
                    | SystemValue::PrimitiveId
                    | SystemValue::GeometryInstanceId
            )
        }) || output.iter().any(|param| {
            !matches!(
                param.system_value,
                SystemValue::Arbitrary | SystemValue::Position
            )
        }) {
            return Err(ShaderError::unsupported(
                program.offset,
                "DXBC geometry system semantic",
            ));
        }
        let shader = Shader {
            stage: Stage::Geometry,
            downlevel: None,
            program: Program::parse(program, Stage::Geometry, &input, &output)?,
            input,
            output,
        };
        let source = wgsl::emit_geometry(&shader);
        Ok(Self { shader, source })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn inputs(&self) -> &[Input] {
        &self.shader.input
    }

    pub fn outputs(&self) -> &[Input] {
        &self.shader.output
    }

    pub fn version(&self) -> (u8, u8) {
        self.shader.program.version
    }

    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.shader.program.constants
    }

    pub fn input_primitive(&self) -> GeometryInput {
        self.shader.program.geometry.input.unwrap()
    }

    pub fn output_topology(&self) -> GeometryOutput {
        self.shader.program.geometry.output.unwrap()
    }

    pub fn max_vertices(&self) -> u32 {
        self.shader.program.geometry.max_vertices.unwrap()
    }

    pub fn instances(&self) -> u32 {
        self.shader.program.geometry.instances.unwrap_or(1)
    }

    pub fn input_register_count(&self) -> u32 {
        input_register_count(&self.shader.program)
    }

    pub fn output_register_count(&self) -> u32 {
        output_register_count(&self.shader.program)
    }

    pub fn input_read_masks(&self) -> &[u8] {
        &self.shader.program.input_read[..self.input_register_count() as usize]
    }

    pub fn uses_primitive_id(&self) -> bool {
        self.shader.program.geometry.read_ids[0]
    }

    pub fn uses_instance_id(&self) -> bool {
        self.shader.program.geometry.read_ids[1]
    }
}

fn register_count(masks: &[u8; 32]) -> u32 {
    masks
        .iter()
        .rposition(|&mask| mask != 0)
        .map_or(0, |index| index as u32 + 1)
}

pub(super) fn input_register_count(program: &Program) -> u32 {
    register_count(&program.input_masks)
}

pub(super) fn output_register_count(program: &Program) -> u32 {
    register_count(&program.declared_outputs)
}
