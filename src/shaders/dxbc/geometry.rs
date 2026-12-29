use super::{
    ComputeConstantBuffer, Input, Shader, ShaderError, Stage, SystemValue,
    tokens::{Program, register_count},
    wgsl,
};

pub const GEOMETRY_WORKGROUP_SIZE: u32 = 64;
pub const GEOMETRY_CONSTANT_BINDING_BASE: u32 = 5;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GeometryInput {
    Point,
    Line,
    Triangle,
    LineAdjacency,
    TriangleAdjacency,
    Patch(u8),
}

impl GeometryInput {
    pub(super) fn decode(primitive: u32, major: u8, at: usize) -> Result<Self, ShaderError> {
        Ok(match primitive {
            1 => Self::Point,
            2 => Self::Line,
            3 => Self::Triangle,
            6 => Self::LineAdjacency,
            7 => Self::TriangleAdjacency,
            patch @ 8..=39 if major >= 5 => Self::Patch((patch - 7) as u8),
            _ => return Err(ShaderError::invalid(at, "DXBC geometry input primitive")),
        })
    }

    pub const fn vertices(self) -> u32 {
        match self {
            Self::Point => 1,
            Self::Line => 2,
            Self::Triangle => 3,
            Self::LineAdjacency => 4,
            Self::TriangleAdjacency => 6,
            Self::Patch(points) => points as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GeometryOutput {
    PointList,
    LineStrip,
    TriangleStrip,
}

#[derive(Clone, Debug, Default)]
pub(super) struct GeometryDeclarations {
    pub input: Option<GeometryInput>,
    pub outputs: [Option<GeometryOutput>; 4],
    pub max_vertices: Option<u32>,
    pub instances: Option<u32>,
    pub declared_ids: [bool; 2],
    pub read_ids: [bool; 2],
}

pub(crate) enum StreamOutputSource {
    Geometry,
    Producer {
        outputs: Vec<Input>,
        model: Option<(u8, u8)>,
    },
}

impl StreamOutputSource {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        let parts = super::container::Parts::parse(bytes)?;
        let model = if let Some((program, _)) = parts.program {
            let token = program.word(0)?;
            let declared_words = program.word(4)? as usize;
            if !program.bytes.len().is_multiple_of(4) || declared_words != program.bytes.len() / 4 {
                return Err(ShaderError::invalid(
                    program.offset + 4,
                    "DXBC program length mismatch",
                ));
            }
            let stage = token >> 16;
            let model = (((token >> 4) & 15) as u8, (token & 15) as u8);
            if token & 0xff00 != 0
                || !matches!((stage, model), (1 | 2, (4, 0 | 1) | (5, 0)) | (4, (5, 0)))
            {
                return Err(ShaderError::unsupported(
                    program.offset,
                    "DXBC stream output stage or model",
                ));
            }
            if stage == 2 {
                return Ok(Self::Geometry);
            }
            Some(model)
        } else {
            None
        };
        Ok(Self::Producer {
            outputs: parts.output_signature()?,
            model,
        })
    }
}

#[derive(Debug)]
pub struct GeometryShader {
    pub(super) shader: Shader,
    source: String,
    streams: [Vec<Input>; 4],
}

impl GeometryShader {
    pub(crate) fn uses_waves(&self) -> bool {
        self.shader.uses_waves()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        Self::parse_with_bindings(bytes, super::BindingModel::Registers)
    }

    pub(crate) fn parse_with_bindings(
        bytes: &[u8],
        model: super::BindingModel,
    ) -> Result<Self, ShaderError> {
        let parts = super::container::Parts::parse(bytes)?;
        let (program, _) = parts
            .program
            .ok_or_else(|| ShaderError::unsupported(0, "no tokenized DXBC program"))?;
        if parts.aon9.is_some() {
            return Err(ShaderError::invalid(
                program.offset,
                "invalid DXBC geometry profile",
            ));
        }
        let input = parts.input_signature()?;
        let streams = parts.outputs(true)?;
        if input.iter().any(|param| {
            !matches!(
                param.system_value,
                SystemValue::Arbitrary
                    | SystemValue::Position
                    | SystemValue::ClipDistance
                    | SystemValue::CullDistance
                    | SystemValue::PrimitiveId
                    | SystemValue::GeometryInstanceId
            )
        }) || streams
            .iter()
            .flatten()
            .any(|param| match param.system_value {
                SystemValue::Arbitrary
                | SystemValue::Position
                | SystemValue::ClipDistance
                | SystemValue::CullDistance => false,
                SystemValue::ViewportArrayIndex
                | SystemValue::RenderTargetArrayIndex
                | SystemValue::PrimitiveId => {
                    param.mask.count_ones() != 1
                        || param.component_type != super::ComponentType::Uint
                        || param.semantic_index != 0
                }
                _ => true,
            })
        {
            return Err(ShaderError::unsupported(
                program.offset,
                "DXBC geometry system semantic",
            ));
        }
        let mut program = Program::parse_geometry(program, &input, &streams, model)?;
        program
            .storage
            .sort_by_key(|usage| usage.access == super::StorageAccess::ReadWrite);
        let shader = Shader {
            stage: Stage::Geometry,
            downlevel: None,
            program,
            input,
            output: Vec::new(),
        };
        let source = wgsl::emit_geometry(&shader);
        Ok(Self {
            shader,
            source,
            streams,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn link_demand(
        &self,
        vertex: &Shader,
        pixel: Option<&Shader>,
        topology: crate::graphics::modern::InputTopology,
    ) -> Result<Option<(String, u32, u32)>, ShaderError> {
        wgsl::geometry_demand::link(vertex, &self.shader, self.outputs(), pixel, topology)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn passthrough_capture_demand(
        vertex: &Shader,
        topology: crate::graphics::modern::InputTopology,
        fetch: bool,
    ) -> Option<String> {
        wgsl::geometry_demand::passthrough_stream_output(vertex, topology, fetch)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn capture_demand(
        &self,
        vertex: &Shader,
        topology: crate::graphics::modern::InputTopology,
        fetch: bool,
    ) -> Option<String> {
        wgsl::geometry_demand::stream_output(vertex, &self.shader, topology, fetch)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn supports_resident_raster(
        &self,
        vertex: &Shader,
        topology: crate::graphics::modern::InputTopology,
        stream: u8,
    ) -> bool {
        wgsl::geometry_demand::supports_resident_raster(vertex, &self.shader, topology, stream)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn supports_composed_raster(
        &self,
        topology: crate::graphics::modern::InputTopology,
        stream: u8,
    ) -> bool {
        wgsl::geometry_demand::supports_resident_geometry(&self.shader, topology, stream)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn resident_raster_words(&self, indexed: bool, adjacency_tail: bool) -> u32 {
        wgsl::geometry_demand::resident_raster_words(&self.shader, indexed && adjacency_tail)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn resident_raster_source(
        &self,
        vertex: &Shader,
        pixel: Option<&Shader>,
        (topology, indexed, stream): (crate::graphics::modern::InputTopology, bool, u8),
        buffers: ([super::PixelBufferArena; 3], u32),
    ) -> (String, String) {
        wgsl::geometry_demand::resident_raster(
            vertex,
            &self.shader,
            pixel,
            (topology, indexed, stream),
            buffers,
        )
    }

    pub fn inputs(&self) -> &[Input] {
        &self.shader.input
    }

    pub fn outputs(&self) -> &[Input] {
        self.stream_outputs(0)
    }

    pub fn uses_tiled_feedback(&self) -> bool {
        self.shader.uses_tiled_feedback()
    }

    pub fn version(&self) -> (u8, u8) {
        self.shader.program.version
    }

    pub(crate) fn requires_unordered_access(&self) -> bool {
        self.shader.requires_unordered_access()
    }

    pub(crate) fn uav_shader(&self) -> Option<&Shader> {
        self.shader.has_unordered_access().then_some(&self.shader)
    }

    pub fn storage_buffers(&self) -> &[super::StorageUse] {
        let storage = &self.shader.program.storage;
        &storage[..storage.partition_point(|usage| usage.access == super::StorageAccess::ReadOnly)]
    }

    pub fn sampled_resources(&self) -> super::SampledResources<'_> {
        self.shader.sampled_resources()
    }

    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.shader.program.constants
    }

    pub fn input_primitive(&self) -> GeometryInput {
        self.shader.program.geometry.input.unwrap()
    }

    pub fn output_topology(&self) -> GeometryOutput {
        *self
            .shader
            .program
            .geometry
            .outputs
            .iter()
            .flatten()
            .next()
            .unwrap()
    }

    pub fn stream_outputs(&self, stream: u8) -> &[Input] {
        self.streams
            .get(usize::from(stream))
            .map_or(&[], Vec::as_slice)
    }

    pub fn stream_topology(&self, stream: u8) -> Option<GeometryOutput> {
        self.shader
            .program
            .geometry
            .outputs
            .get(usize::from(stream))
            .copied()
            .flatten()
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

pub(super) fn input_register_count(program: &Program) -> u32 {
    register_count(&program.input_masks)
}

pub(super) fn output_register_count(program: &Program) -> u32 {
    register_count(&program.declared_outputs)
}
