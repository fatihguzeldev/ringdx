use super::{ShaderError, ShaderStage};

mod container;
mod tokens;
mod wgsl;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Vertex,
    Pixel,
    Compute,
}

impl Stage {
    fn graphics(self) -> Option<ShaderStage> {
        match self {
            Self::Vertex => Some(ShaderStage::Vertex),
            Self::Pixel => Some(ShaderStage::Pixel),
            Self::Compute => None,
        }
    }
}

impl From<ShaderStage> for Stage {
    fn from(stage: ShaderStage) -> Self {
        match stage {
            ShaderStage::Vertex => Self::Vertex,
            ShaderStage::Pixel => Self::Pixel,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentType {
    Float,
    Uint,
    Sint,
}

pub type TextureComponent = ComponentType;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownlevelProfile {
    Level9_1,
    Level9_3,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SystemValue {
    Arbitrary,
    Position,
    Target,
    Depth,
    VertexId,
    InstanceId,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Input {
    pub semantic: String,
    pub semantic_index: u32,
    pub location: u32,
    pub component_type: ComponentType,
    pub mask: u8,
    pub system_value: SystemValue,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConstantBuffer {
    pub stage: ShaderStage,
    pub slot: u32,
    pub registers: u32,
}

pub const STORAGE_BOUNDS_BINDING: u32 = 150;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StorageKind {
    Raw,
    Structured { stride: u32 },
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StorageAccess {
    ReadOnly,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct StorageUse {
    pub slot: u32,
    pub access: StorageAccess,
    pub kind: StorageKind,
}

impl StorageUse {
    pub const fn bounds_index(self) -> u32 {
        match self.access {
            StorageAccess::ReadOnly => self.slot,
            StorageAccess::ReadWrite => 128 + self.slot,
        }
    }

    pub const fn binding(self) -> u32 {
        14 + self.bounds_index()
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ComputeConstantBuffer {
    pub slot: u32,
    pub registers: u32,
}

#[derive(Debug)]
pub struct ComputeShader {
    source: String,
    workgroup_size: [u32; 3],
    constants: Vec<ComputeConstantBuffer>,
    storage: Vec<StorageUse>,
}

impl ComputeShader {
    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        let container::Container {
            program,
            aon9,
            input,
            output,
        } = container::Container::parse(bytes)?;
        if aon9.is_some() || !input.is_empty() || !output.is_empty() {
            return Err(ShaderError::invalid(
                program.offset,
                "invalid DXBC compute interface",
            ));
        }
        let shader = Shader {
            stage: Stage::Compute,
            downlevel: None,
            program: tokens::Program::parse(program, Stage::Compute, &input, &output)?,
            input,
            output,
        };
        Ok(Self {
            source: wgsl::emit_compute(&shader),
            workgroup_size: shader.program.workgroup_size.unwrap(),
            constants: shader.program.constants,
            storage: shader.program.storage,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn workgroup_size(&self) -> [u32; 3] {
        self.workgroup_size
    }

    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.constants
    }

    pub fn storage_buffers(&self) -> &[StorageUse] {
        &self.storage
    }
}

pub const SAMPLED_RESOURCE_GROUP: u32 = 2;
pub const TEXTURE_LOAD_DEFAULTS_BINDING: u32 = 288;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TextureDimension {
    D2,
    D3,
    Cube,
}

impl TextureDimension {
    fn coordinate_mask(self) -> u8 {
        match self {
            Self::D2 => 3,
            Self::D3 | Self::Cube => 7,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TextureUse {
    pub stage: ShaderStage,
    pub slot: u32,
    pub dimension: TextureDimension,
    pub component: TextureComponent,
}

impl TextureUse {
    pub const SLOTS: usize = 128;

    pub const fn binding(self) -> u32 {
        resource_binding_base(self.stage) + self.slot
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SamplerUse {
    pub stage: ShaderStage,
    pub slot: u32,
}

impl SamplerUse {
    pub const SLOTS: usize = 16;

    pub const fn binding(self) -> u32 {
        resource_binding_base(self.stage) + TextureUse::SLOTS as u32 + self.slot
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SamplePair {
    pub stage: ShaderStage,
    pub texture_slot: u32,
    pub sampler_slot: u32,
}

const fn resource_binding_base(stage: ShaderStage) -> u32 {
    match stage {
        ShaderStage::Pixel => 0,
        ShaderStage::Vertex => (TextureUse::SLOTS + SamplerUse::SLOTS) as u32,
    }
}

#[derive(Debug)]
pub struct Shader {
    stage: Stage,
    downlevel: Option<DownlevelProfile>,
    input: Vec<Input>,
    output: Vec<Input>,
    program: tokens::Program,
}

impl Shader {
    pub fn parse(bytes: &[u8], stage: ShaderStage) -> Result<Self, ShaderError> {
        let container::Container {
            program,
            aon9,
            input,
            output,
        } = container::Container::parse(bytes)?;
        let program_offset = program.offset;
        let downlevel = aon9.map(|part| part.downlevel_profile(stage)).transpose()?;
        let program = tokens::Program::parse(program, stage.into(), &input, &output)?;
        if downlevel.is_some() && program.version != (4, 0) {
            return Err(ShaderError::invalid(
                program_offset,
                "Aon9 requires an SM4.0 program",
            ));
        }
        if downlevel.is_some()
            && (stage == ShaderStage::Vertex && !program.textures.is_empty()
                || input.iter().any(|param| {
                    param.system_value != SystemValue::Arbitrary
                        && program.input_read[param.location as usize] & param.mask != 0
                }))
        {
            return Err(ShaderError::unsupported(
                program_offset,
                "unsupported DXBC downlevel inputs",
            ));
        }
        for param in &input {
            let allowed = match (stage, param.system_value) {
                (_, SystemValue::Arbitrary) => true,
                (ShaderStage::Vertex, SystemValue::VertexId | SystemValue::InstanceId) => {
                    param.mask.count_ones() == 1 && param.component_type == ComponentType::Uint
                }
                (ShaderStage::Pixel, SystemValue::Position) => {
                    param.component_type == ComponentType::Float
                }
                _ => false,
            };
            if !allowed {
                return Err(ShaderError::unsupported(
                    program_offset,
                    "DXBC system input",
                ));
            }
        }
        if stage == ShaderStage::Vertex {
            for (index, param) in input.iter().enumerate() {
                if input[..index].iter().any(|other| {
                    other.location == param.location
                        || param.system_value != SystemValue::Arbitrary
                            && other.system_value == param.system_value
                }) {
                    return Err(ShaderError::unsupported(
                        program_offset,
                        "packed or repeated DXBC vertex input",
                    ));
                }
            }
        }
        for param in &output {
            let allowed = match (stage, param.system_value) {
                (ShaderStage::Vertex, SystemValue::Arbitrary) => true,
                (ShaderStage::Vertex, SystemValue::Position) => {
                    param.mask == 15
                        && param.component_type == ComponentType::Float
                        && param.semantic_index == 0
                }
                (ShaderStage::Pixel, SystemValue::Target) => {
                    param.component_type == ComponentType::Float
                        && param.location < 8
                        && param.semantic_index == param.location
                }
                (ShaderStage::Pixel, SystemValue::Depth) => {
                    param.component_type == ComponentType::Float
                        && param.mask == 1
                        && param.semantic_index == 0
                }
                _ => false,
            };
            if !allowed {
                return Err(ShaderError::unsupported(
                    program_offset,
                    "DXBC system output",
                ));
            }
        }
        Ok(Self {
            stage: stage.into(),
            downlevel,
            input,
            output,
            program,
        })
    }

    pub fn version(&self) -> (u8, u8) {
        self.program.version
    }

    pub fn downlevel_profile(&self) -> Option<DownlevelProfile> {
        self.downlevel
    }

    pub fn inputs(&self) -> &[Input] {
        &self.input
    }

    fn reads_system_value(&self, value: SystemValue) -> bool {
        self.input.iter().any(|input| {
            input.system_value == value
                && self.program.input_read[input.location as usize] & input.mask != 0
        })
    }
}

#[derive(Debug)]
pub struct Pipeline {
    source: String,
    constants: Vec<ConstantBuffer>,
    textures: Vec<TextureUse>,
    samplers: Vec<SamplerUse>,
    sample_pairs: Vec<SamplePair>,
    varying_count: u32,
    vertex_id: bool,
    instance_id: bool,
    uses_texture_load: bool,
    pixel_target_write_masks: [u8; 8],
    writes_depth: bool,
}

impl Pipeline {
    pub fn link_without_pixel(vertex: &Shader) -> Result<Self, ShaderError> {
        let pixel = Shader {
            stage: Stage::Pixel,
            downlevel: None,
            input: Vec::new(),
            output: Vec::new(),
            program: tokens::Program::default(),
        };
        Self::link(vertex, &pixel)
    }

    pub fn link(vertex: &Shader, pixel: &Shader) -> Result<Self, ShaderError> {
        if vertex.stage != Stage::Vertex || pixel.stage != Stage::Pixel {
            return Err(ShaderError::invalid(0, "incorrect DXBC pipeline stages"));
        }
        let vertex_id = vertex.reads_system_value(SystemValue::VertexId);
        let instance_id = vertex.reads_system_value(SystemValue::InstanceId);
        let uses_texture_load = vertex
            .program
            .instructions
            .iter()
            .chain(&pixel.program.instructions)
            .filter_map(tokens::Step::write)
            .any(|instruction| matches!(instruction.operation, tokens::Op::Load));
        let (source, varying_count) =
            wgsl::link(vertex, pixel, vertex_id || instance_id, uses_texture_load)?;
        let pixel_target_write_masks = pixel.program.declared_outputs[..8].try_into().unwrap();
        let constants = [vertex, pixel]
            .into_iter()
            .flat_map(|shader| {
                shader
                    .program
                    .constants
                    .iter()
                    .map(move |range| ConstantBuffer {
                        stage: shader.stage.graphics().unwrap(),
                        slot: range.slot,
                        registers: range.registers,
                    })
            })
            .collect();
        let textures = vertex
            .program
            .textures
            .iter()
            .chain(&pixel.program.textures)
            .copied()
            .collect();
        let samplers = vertex
            .program
            .samplers
            .iter()
            .chain(&pixel.program.samplers)
            .copied()
            .collect();
        let sample_pairs = vertex
            .program
            .sample_pairs
            .iter()
            .chain(&pixel.program.sample_pairs)
            .copied()
            .collect();
        Ok(Self {
            source,
            constants,
            textures,
            samplers,
            sample_pairs,
            varying_count,
            vertex_id,
            instance_id,
            uses_texture_load,
            pixel_target_write_masks,
            writes_depth: pixel.program.declared_depth,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn constant_buffers(&self) -> &[ConstantBuffer] {
        &self.constants
    }

    pub fn textures(&self) -> &[TextureUse] {
        &self.textures
    }

    pub fn samplers(&self) -> &[SamplerUse] {
        &self.samplers
    }

    pub fn sample_pairs(&self) -> &[SamplePair] {
        &self.sample_pairs
    }

    pub fn varying_count(&self) -> u32 {
        self.varying_count
    }

    pub fn uses_vertex_id(&self) -> bool {
        self.vertex_id
    }

    pub fn uses_instance_id(&self) -> bool {
        self.instance_id
    }

    pub fn uses_texture_load(&self) -> bool {
        self.uses_texture_load
    }

    pub fn pixel_target_mask(&self) -> u8 {
        self.pixel_target_write_masks
            .iter()
            .enumerate()
            .fold(0, |bits, (slot, &mask)| {
                bits | (u8::from(mask != 0) << slot)
            })
    }

    pub fn pixel_target_write_masks(&self) -> [u8; 8] {
        self.pixel_target_write_masks
    }

    pub fn writes_depth(&self) -> bool {
        self.writes_depth
    }
}
