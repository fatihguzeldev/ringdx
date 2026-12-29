use super::{
    ComputeConstantBuffer, Input, Shader, ShaderError, Stage, SystemValue,
    container::Container,
    tokens::{AttributeRange, Program, register_count},
    wgsl,
};

pub const DOMAIN_CONSTANT_BINDING_BASE: u32 = 5;
pub const DOMAIN_WORKGROUP_SIZE: u32 = 64;
pub const HULL_CONSTANT_BINDING_BASE: u32 = 4;
pub const HULL_WORKGROUP_SIZE: u32 = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HullPhaseKind {
    ControlPoint,
    Fork,
    Join,
}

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

    fn factor_counts(self) -> [u32; 2] {
        match self {
            Self::Isoline => [2, 0],
            Self::Triangle => [3, 1],
            Self::Quad => [4, 2],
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

#[derive(Clone, Debug, Default)]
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
    pub(crate) fn uses_waves(&self) -> bool {
        self.shader.uses_waves()
    }

    pub fn uses_tiled_feedback(&self) -> bool {
        self.shader.uses_tiled_feedback()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        Self::parse_with_bindings(bytes, super::BindingModel::Registers)
    }

    pub(crate) fn parse_with_bindings(
        bytes: &[u8],
        model: super::BindingModel,
    ) -> Result<Self, ShaderError> {
        let Container {
            program,
            aon9,
            input,
            output,
            patch,
        } = Container::parse(bytes)?;
        if aon9.is_some()
            || input
                .iter()
                .chain(
                    output
                        .iter()
                        .filter(|param| !param.system_value.routes_rasterizer()),
                )
                .any(|param| {
                    !matches!(
                        param.system_value,
                        SystemValue::Arbitrary
                            | SystemValue::Position
                            | SystemValue::ClipDistance
                            | SystemValue::CullDistance
                    )
                })
            || output.iter().any(|param| {
                param.system_value.routes_rasterizer()
                    && !super::valid_rasterizer_route(param, &output)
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
        let mut shader = Shader {
            stage: Stage::Domain,
            downlevel: None,
            program: Program::parse(program, Stage::Domain, &input, &output, &patch, model)?,
            input,
            output,
        };
        shader
            .program
            .storage
            .sort_by_key(|buffer| buffer.access == super::StorageAccess::ReadWrite);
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

    pub fn storage_buffers(&self) -> &[super::StorageUse] {
        let storage = &self.shader.program.storage;
        &storage
            [..storage.partition_point(|buffer| buffer.access == super::StorageAccess::ReadOnly)]
    }

    pub(crate) fn uav_shader(&self) -> Option<&Shader> {
        self.has_unordered_access().then_some(&self.shader)
    }

    pub(crate) fn has_unordered_access(&self) -> bool {
        self.shader.has_unordered_access()
    }

    pub(crate) fn requires_unordered_access(&self) -> bool {
        self.shader.requires_unordered_access()
    }

    pub fn sampled_resources(&self) -> super::SampledResources<'_> {
        self.shader.sampled_resources()
    }

    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.shader.program.constants
    }

    pub fn uses_primitive_id(&self) -> bool {
        self.shader.program.geometry.read_ids[0]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TessellationPartitioning {
    Integer,
    Pow2,
    FractionalOdd,
    FractionalEven,
}

#[cfg(target_arch = "wasm32")]
impl TessellationPartitioning {
    pub(crate) fn shader_word(self) -> u32 {
        match self {
            Self::Integer => 0,
            Self::Pow2 => 1,
            Self::FractionalOdd => 2,
            Self::FractionalEven => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TessellationOutput {
    Points,
    Lines,
    TrianglesClockwise,
    TrianglesCounterClockwise,
}

#[cfg(target_arch = "wasm32")]
impl TessellationOutput {
    pub(crate) fn shader_word(self) -> u32 {
        match self {
            Self::Points => 0,
            Self::Lines => 1,
            Self::TrianglesClockwise => 2,
            Self::TrianglesCounterClockwise => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HullLayout {
    pub domain: TessellationDomain,
    pub partitioning: TessellationPartitioning,
    pub output: TessellationOutput,
    pub input_control_points: u32,
    pub output_control_points: u32,
    pub maximum_tessellation_factor: f32,
}

#[derive(Debug)]
pub struct HullShader {
    layout: HullLayout,
    inputs: Vec<Input>,
    outputs: Vec<Input>,
    patch: Vec<Input>,
    read_masks: [u8; 32],
    sizes: [u32; 3],
    constants: Vec<ComputeConstantBuffer>,
    phases: Vec<(HullPhaseKind, u32)>,
    source: String,
    textures: Vec<super::TextureUse>,
    samplers: Vec<super::SamplerUse>,
    sample_pairs: Vec<super::SamplePair>,
    uses_texture_load: bool,
    uses_tiled_feedback: bool,
    uses_waves: bool,
    storage: Vec<super::StorageUse>,
    uavs: Vec<super::StorageUse>,
    uav_counters: Vec<super::CounterUse>,
    pub(crate) buffer_uav_data_mask: u64,
    pub(crate) writes_uavs: bool,
    texture_uavs: Vec<super::StorageTextureUse>,
    global_uav_fence: bool,
    #[cfg(target_arch = "wasm32")]
    demand: DemandHull,
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
struct DemandHull {
    phases: Vec<HullPhase>,
    passthrough: bool,
    factors: Option<[u32; 6]>,
}

#[derive(Debug)]
pub(super) struct HullPhase {
    pub shader: Shader,
    pub instances: u32,
}

const MAX_HULL_PHASES: usize = 64;

impl HullShader {
    pub(crate) fn uses_waves(&self) -> bool {
        self.uses_waves
    }

    pub fn uses_tiled_feedback(&self) -> bool {
        self.uses_tiled_feedback
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        Self::parse_with_bindings(bytes, super::BindingModel::Registers)
    }

    pub(crate) fn parse_with_bindings(
        bytes: &[u8],
        model: super::BindingModel,
    ) -> Result<Self, ShaderError> {
        use super::tokens::{LiteralBank, PhaseSignatures, instruction_length};

        let Container {
            program,
            aon9,
            input,
            output,
            patch,
        } = Container::parse(bytes)?;
        if aon9.is_some()
            || !program.bytes.len().is_multiple_of(4)
            || input.iter().chain(&output).any(|param| {
                !matches!(
                    param.system_value,
                    SystemValue::Arbitrary
                        | SystemValue::Position
                        | SystemValue::ClipDistance
                        | SystemValue::CullDistance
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
            return Err(ShaderError::invalid(
                program.offset,
                "DXBC hull stage interface",
            ));
        }
        let words: Vec<_> = program
            .bytes
            .chunks_exact(4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
            .collect();
        let [0x0003_0050, size, 0x0100_0071, ..] = words.as_slice() else {
            return Err(ShaderError::invalid(
                program.offset,
                "DXBC hull program header",
            ));
        };
        if *size as usize != words.len() {
            return Err(ShaderError::invalid(
                program.offset,
                "DXBC hull program length",
            ));
        }
        let mut declarations = HullPrelude::default();
        let mut prefix = Vec::new();
        let mut phases: Vec<(HullPhaseKind, usize, usize)> = Vec::new();
        let mut position = 3;
        let mut instructions = 0;
        while position < words.len() {
            instructions += 1;
            if instructions > 65_536 {
                return Err(ShaderError::unsupported(
                    program.offset + position * 4,
                    "DXBC hull instruction count",
                ));
            }
            let start = position;
            let at = program.offset + start * 4;
            let token = words[start];
            let length = instruction_length(&words, start)
                .ok_or_else(|| ShaderError::invalid(at, "DXBC hull instruction length"))?;
            position += length;
            match token & 2047 {
                code @ 114..=116 => {
                    if token != 0x0100_0000 | code || phases.len() >= MAX_HULL_PHASES {
                        return Err(ShaderError::unsupported(
                            at,
                            "DXBC hull phase token or count",
                        ));
                    }
                    let kind = match code {
                        114 => HullPhaseKind::ControlPoint,
                        115 => HullPhaseKind::Fork,
                        _ => HullPhaseKind::Join,
                    };
                    if let Some((previous, _, end)) = phases.last_mut() {
                        if kind == HullPhaseKind::ControlPoint
                            || *previous == HullPhaseKind::Join && kind == HullPhaseKind::Fork
                        {
                            return Err(ShaderError::invalid(at, "DXBC hull phase order"));
                        }
                        *end = start;
                    }
                    phases.push((kind, position, words.len()));
                }
                _ if phases.is_empty() => {
                    let instruction = &words[start..position];
                    if !declarations.accept(instruction, at)? {
                        prefix.extend_from_slice(instruction);
                    }
                }
                _ => {}
            }
        }
        let layout = declarations.finish(program.offset)?;
        if !phases
            .iter()
            .any(|(kind, _, _)| *kind != HullPhaseKind::ControlPoint)
        {
            return Err(ShaderError::invalid(
                program.offset,
                "DXBC hull missing patch phases",
            ));
        }
        let control_phase = phases[0].0 == HullPhaseKind::ControlPoint;
        if layout.output_control_points == 0 && (control_phase || !output.is_empty()) {
            return Err(ShaderError::invalid(
                program.offset,
                "DXBC hull declares control-point output without output points",
            ));
        }
        let passthrough = !control_phase && layout.output_control_points != 0;
        if passthrough
            && (layout.input_control_points != layout.output_control_points || input != output)
        {
            return Err(ShaderError::unsupported(
                program.offset,
                "DXBC hull passthrough control signature",
            ));
        }
        let mut read_masks = [0u8; 32];
        let mut constants = Vec::<ComputeConstantBuffer>::new();
        let mut compiled = Vec::new();
        let mut patch_declared = [0u8; 32];
        for (kind, start, end) in phases {
            let produced = if kind == HullPhaseKind::ControlPoint {
                &output
            } else {
                &patch
            };
            let mut code = prefix.clone();
            code.extend_from_slice(&words[start..end]);
            let at = program.offset + (start - prefix.len()) * 4;
            let parsed = Program::parse_hull_phase(
                &code,
                at,
                kind,
                layout.domain,
                model,
                PhaseSignatures {
                    geometry_output: None,
                    input: &input,
                    output: produced,
                    patch: &patch,
                    control_output: &output,
                },
            )?;
            if parsed.indexed_input.rows.iter().any(|&rows| {
                rows > layout.input_control_points
                    || rows != 0
                        && kind == HullPhaseKind::ControlPoint
                        && rows != layout.input_control_points
            }) || parsed
                .control_output
                .rows
                .iter()
                .any(|&rows| rows > layout.output_control_points)
            {
                return Err(ShaderError::invalid(
                    at,
                    "DXBC hull control-point row count",
                ));
            }
            for (slot, mask) in parsed.input_read.iter().enumerate() {
                read_masks[slot] |= mask;
            }
            if kind != HullPhaseKind::ControlPoint {
                for (mask, declared) in patch_declared.iter_mut().zip(parsed.declared_outputs) {
                    *mask |= declared;
                }
            }
            for &buffer in &parsed.constants {
                if !constants.contains(&buffer) {
                    if constants.iter().any(|other| other.slot == buffer.slot) {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC hull constant slot size mismatch",
                        ));
                    }
                    constants.push(buffer);
                }
            }
            compiled.push(HullPhase {
                instances: if kind == HullPhaseKind::ControlPoint {
                    layout.output_control_points
                } else {
                    parsed.hull.phase_instances.unwrap_or(1)
                },
                shader: Shader {
                    stage: Stage::Hull(kind),
                    downlevel: None,
                    program: parsed,
                    input: Vec::new(),
                    output: Vec::new(),
                },
            });
        }
        for bank in LiteralBank::ALL {
            let mut tables = compiled
                .iter()
                .map(|phase| &phase.shader.program.literal_buffers[bank.index()])
                .filter(|table| !table.is_empty());
            if let Some(table) = tables.next()
                && tables.any(|other| other != table)
            {
                return Err(ShaderError::invalid(
                    program.offset,
                    "inconsistent DXBC hull literal buffer",
                ));
            }
        }
        let expected = layout.domain.factor_counts();
        let mut seen = [0u32; 2];
        for param in &patch {
            let kind = match param.system_value {
                SystemValue::TessFactor => 0,
                SystemValue::InsideTessFactor => 1,
                _ => continue,
            };
            if param.semantic_index >= expected[kind]
                || param.component_type != super::ComponentType::Float
                || param.mask.count_ones() != 1
                || patch_declared[param.location as usize] & param.mask == 0
            {
                return Err(ShaderError::invalid(
                    program.offset,
                    "invalid DXBC patch factor signature",
                ));
            }
            let bit = 1 << param.semantic_index;
            if seen[kind] & bit != 0 {
                return Err(ShaderError::invalid(
                    program.offset,
                    "duplicate DXBC patch factor",
                ));
            }
            seen[kind] |= bit;
        }
        if seen != expected.map(|count| (1 << count) - 1) {
            return Err(ShaderError::invalid(
                program.offset,
                "missing DXBC patch factor",
            ));
        }
        if passthrough {
            for param in &input {
                read_masks[param.location as usize] |= param.mask;
            }
        }
        constants.sort_unstable_by_key(|buffer| buffer.slot);
        let mut signature_masks = [[0; 32]; 3];
        for (masks, signature) in signature_masks.iter_mut().zip([&input, &output, &patch]) {
            for param in signature {
                masks[param.location as usize] |= param.mask;
            }
        }
        let sizes = signature_masks.map(|masks| register_count(&masks));
        let mut textures = std::collections::BTreeMap::new();
        let mut storage = std::collections::BTreeMap::new();
        let mut samplers = std::collections::BTreeMap::new();
        let mut pairs = std::collections::BTreeMap::new();
        let mut uses_texture_load = false;
        for phase in &compiled {
            let resources = phase.shader.sampled_resources();
            for &texture in resources.textures {
                let previous = textures.entry(texture.slot).or_insert(texture);
                let comparable = super::TextureUse {
                    dimensions: previous.dimensions,
                    feedback_only: previous.feedback_only,
                    feedback_uavs: previous.feedback_uavs,
                    ..texture
                };
                if *previous != comparable {
                    return Err(ShaderError::invalid(
                        program.offset,
                        "inconsistent DXBC hull phase resource",
                    ));
                }
                previous.dimensions |= texture.dimensions;
                previous.feedback_only &= texture.feedback_only;
                previous.feedback_uavs |= texture.feedback_uavs;
            }
            for &buffer in &phase.shader.program.storage {
                if storage
                    .insert(buffer.bounds_index(), buffer)
                    .is_some_and(|previous| previous != buffer)
                {
                    return Err(ShaderError::invalid(
                        program.offset,
                        "inconsistent DXBC hull phase buffer resource",
                    ));
                }
            }
            for &sampler in resources.samplers {
                let previous = samplers.entry(sampler.slot).or_insert(sampler);
                if previous.comparison != sampler.comparison || previous.indexed != sampler.indexed
                {
                    return Err(ShaderError::invalid(
                        program.offset,
                        "inconsistent DXBC hull phase sampler",
                    ));
                }
                previous.native |= sampler.native;
                previous.manual |= sampler.manual;
            }
            for &pair in resources.pairs {
                let previous = pairs
                    .entry((pair.texture_slot, pair.sampler_slot))
                    .or_insert(pair);
                previous.filters |= pair.filters;
                previous.gather |= pair.gather;
            }
            uses_texture_load |= resources.uses_texture_load;
        }
        if storage.values().any(|buffer| {
            buffer.access == super::StorageAccess::ReadOnly && textures.contains_key(&buffer.slot)
        }) {
            return Err(ShaderError::invalid(
                program.offset,
                "inconsistent DXBC hull phase resource kind",
            ));
        }
        let (storage, uavs): (Vec<_>, Vec<_>) = storage
            .into_values()
            .partition(|buffer| buffer.access == super::StorageAccess::ReadOnly);
        let writes_uavs = compiled
            .iter()
            .any(|phase| phase.shader.uav_write_mask() != 0);
        let buffer_uav_data_mask = compiled
            .iter()
            .fold(0, |mask, phase| mask | phase.shader.buffer_uav_data_mask());
        let uav_counters = super::merge_graphics_uav_counters(
            compiled
                .iter()
                .flat_map(|phase| phase.shader.unordered_access_counters())
                .copied(),
        )?;
        let texture_uavs = super::merge_graphics_texture_uavs(
            compiled
                .iter()
                .flat_map(|phase| phase.shader.texture_uavs())
                .copied(),
            &uavs,
        )?;
        let global_uav_fence = compiled
            .iter()
            .any(|phase| phase.shader.has_global_uav_fence());
        let uses_waves = compiled.iter().any(|phase| phase.shader.uses_waves());
        let uses_tiled_feedback = compiled
            .iter()
            .any(|phase| phase.shader.uses_tiled_feedback());
        let source = wgsl::emit_hull(
            layout,
            &compiled,
            constants.clone(),
            &storage,
            sizes,
            passthrough,
        );
        let phases = compiled
            .iter()
            .map(|phase| {
                let Stage::Hull(kind) = phase.shader.stage else {
                    unreachable!()
                };
                (kind, phase.instances)
            })
            .collect();
        #[cfg(target_arch = "wasm32")]
        let demand = DemandHull {
            factors: if constants.is_empty()
                && storage.is_empty()
                && uavs.is_empty()
                && texture_uavs.is_empty()
                && textures.is_empty()
                && samplers.is_empty()
                && !uses_texture_load
            {
                wgsl::tessellation_demand::invariant_factors(&compiled, &patch)
            } else {
                None
            },
            phases: compiled,
            passthrough,
        };
        Ok(Self {
            layout,
            inputs: input,
            outputs: output,
            patch,
            read_masks,
            sizes,
            constants,
            phases,
            source,
            textures: textures.into_values().collect(),
            samplers: samplers.into_values().collect(),
            sample_pairs: pairs.into_values().collect(),
            uses_texture_load,
            uses_tiled_feedback,
            uses_waves,
            storage,
            uavs,
            uav_counters,
            buffer_uav_data_mask,
            writes_uavs,
            texture_uavs,
            global_uav_fence,
            #[cfg(target_arch = "wasm32")]
            demand,
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn link_demand(
        &self,
        vertex: &Shader,
        domain: &DomainShader,
        pixel: Option<&Shader>,
    ) -> Result<Option<wgsl::tessellation_demand::DemandTessellation>, ShaderError> {
        if self.uses_waves || domain.uses_waves() || vertex.uses_waves() {
            return Ok(None);
        }
        let demand = &self.demand;
        let Some(factors) = demand.factors else {
            return Ok(None);
        };
        wgsl::tessellation_demand::link(
            vertex,
            &domain.shader,
            pixel,
            self.layout,
            self.sizes,
            (&demand.phases, demand.passthrough, factors),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn supports_resident(&self, vertex: &Shader, domain: &DomainShader) -> bool {
        !self.uses_waves
            && !domain.uses_waves()
            && wgsl::tessellation_resident::supports(self.layout, vertex, &domain.shader)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn uav_shaders(&self) -> impl Iterator<Item = &Shader> {
        self.demand
            .phases
            .iter()
            .map(|phase| &phase.shader)
            .filter(|shader| shader.has_unordered_access())
    }

    pub(crate) fn uav_counters(&self) -> &[super::CounterUse] {
        &self.uav_counters
    }

    pub(crate) fn buffer_uavs(&self) -> &[super::StorageUse] {
        &self.uavs
    }

    pub(crate) fn texture_uavs(&self) -> &[super::StorageTextureUse] {
        &self.texture_uavs
    }

    pub(crate) fn has_unordered_access(&self) -> bool {
        !self.uavs.is_empty() || !self.texture_uavs.is_empty()
    }

    pub(crate) fn requires_unordered_access(&self) -> bool {
        self.has_unordered_access() || self.global_uav_fence
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn resident_uses_pool(&self) -> bool {
        wgsl::tessellation_resident::uses_pool(self.layout)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn link_resident(
        &self,
        vertex: &Shader,
        domain: &DomainShader,
        pixel: Option<&Shader>,
        (buffer_arena, stage_buffers): (super::PixelBufferArena, [super::PixelBufferArena; 3]),
        coalesced_constants: u32,
        geometry: Option<(
            &super::GeometryShader,
            crate::graphics::modern::InputTopology,
            u8,
            super::PixelBufferArena,
        )>,
    ) -> Result<Option<(String, String)>, ShaderError> {
        let demand = &self.demand;
        if !self.supports_resident(vertex, domain) {
            return Ok(None);
        }
        Ok(Some(wgsl::tessellation_resident::link(
            vertex,
            &domain.shader,
            pixel,
            wgsl::tessellation_resident::Patch {
                layout: self.layout,
                sizes: self.sizes,
                phases: &demand.phases,
                passthrough: demand.passthrough,
                factors: &self.patch,
                constants: &self.constants,
                buffers: &self.storage,
            },
            (buffer_arena, stage_buffers, coalesced_constants),
            geometry
                .map(|(shader, topology, stream, mode)| (&shader.shader, topology, stream, mode)),
            wgsl::tessellation_resident::Execution::Raster,
        )))
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn link_resident_capture(
        &self,
        vertex: &Shader,
        domain: &DomainShader,
        geometry: Option<&super::GeometryShader>,
        topology: crate::graphics::modern::InputTopology,
        fetch_vertex: bool,
    ) -> Option<String> {
        let demand = &self.demand;
        wgsl::tessellation_resident::link_capture(
            vertex,
            &domain.shader,
            wgsl::tessellation_resident::Patch {
                layout: self.layout,
                sizes: self.sizes,
                phases: &demand.phases,
                passthrough: demand.passthrough,
                factors: &self.patch,
                constants: &self.constants,
                buffers: &self.storage,
            },
            geometry.map(|shader| (&shader.shader, topology)),
            fetch_vertex,
        )
    }

    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn storage_buffers(&self) -> &[super::StorageUse] {
        &self.storage
    }

    pub fn sampled_resources(&self) -> super::SampledResources<'_> {
        super::SampledResources {
            textures: &self.textures,
            samplers: &self.samplers,
            pairs: &self.sample_pairs,
            uses_texture_load: self.uses_texture_load,
        }
    }

    pub fn layout(&self) -> HullLayout {
        self.layout
    }
    pub fn inputs(&self) -> &[Input] {
        &self.inputs
    }
    pub fn control_points(&self) -> &[Input] {
        &self.outputs
    }
    pub fn patch_constants(&self) -> &[Input] {
        &self.patch
    }
    pub fn input_read_masks(&self) -> &[u8] {
        &self.read_masks[..self.sizes[0] as usize]
    }
    pub fn register_counts(&self) -> [u32; 3] {
        self.sizes
    }
    pub fn phases(&self) -> &[(HullPhaseKind, u32)] {
        &self.phases
    }
    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.constants
    }

    pub(crate) fn link_vertex(&self, vertex: &Shader) -> Result<(), ShaderError> {
        if !matches_signature(vertex.outputs(), self.inputs(), self.input_read_masks()) {
            return Err(ShaderError::invalid(
                0,
                "DXBC vertex and hull stage signature mismatch",
            ));
        }
        Ok(())
    }

    pub fn link_domain(&self, domain: &DomainShader) -> Result<(), ShaderError> {
        if self.layout.domain != domain.domain()
            || self.layout.output_control_points != domain.control_point_count()
            || !matches_signature(
                &self.outputs,
                domain.control_points(),
                domain.control_read_masks(),
            )
            || !matches_signature(
                &self.patch,
                domain.patch_constants(),
                domain.patch_read_masks(),
            )
        {
            return Err(ShaderError::invalid(
                0,
                "DXBC hull and domain interfaces differ",
            ));
        }
        Ok(())
    }
}

fn matches_signature(producer: &[Input], consumer: &[Input], reads: &[u8]) -> bool {
    consumer.iter().all(|param| {
        let required = if matches!(
            param.system_value,
            SystemValue::TessFactor | SystemValue::InsideTessFactor
        ) {
            param.mask
        } else {
            reads.get(param.location as usize).copied().unwrap_or(0) & param.mask
        };
        required == 0
            || producer.iter().any(|output| {
                output.location == param.location
                    && output.mask & required == required
                    && output.component_type == param.component_type
                    && output.system_value == param.system_value
                    && output.semantic_index == param.semantic_index
                    && param.semantic.eq_ignore_ascii_case(&output.semantic)
            })
    })
}

#[derive(Default)]
struct HullPrelude {
    domain: Option<TessellationDomain>,
    partitioning: Option<TessellationPartitioning>,
    output: Option<TessellationOutput>,
    inputs: Option<u32>,
    controls: Option<u32>,
    maximum: Option<f32>,
}

impl HullPrelude {
    fn accept(&mut self, instruction: &[u32], at: usize) -> Result<bool, ShaderError> {
        use TessellationOutput::*;
        use TessellationPartitioning::*;
        let token = instruction[0];
        let code = token & 2047;
        let controls = token >> 11 & 8191;
        let invalid = || ShaderError::invalid(at, "invalid DXBC hull global declaration");
        if matches!(code, 88..=90 | 156..=158 | 161..=162) {
            return Ok(false);
        }
        if token >> 31 != 0 || instruction.len() != 1 + usize::from(code == 152) {
            return Err(invalid());
        }
        let duplicate = match code {
            147 if (1..=32).contains(&controls) => self.inputs.replace(controls).is_some(),
            148 if controls <= 32 => self.controls.replace(controls).is_some(),
            149 => self
                .domain
                .replace(TessellationDomain::decode(controls, at)?)
                .is_some(),
            150 => self
                .partitioning
                .replace(match controls {
                    1 => Integer,
                    2 => Pow2,
                    3 => FractionalOdd,
                    4 => FractionalEven,
                    _ => return Err(invalid()),
                })
                .is_some(),
            151 => self
                .output
                .replace(match controls {
                    1 => Points,
                    2 => Lines,
                    3 => TrianglesClockwise,
                    4 => TrianglesCounterClockwise,
                    _ => return Err(invalid()),
                })
                .is_some(),
            152 if controls == 0 => {
                let maximum = f32::from_bits(instruction[1]);
                if !(1.0..=64.0).contains(&maximum) {
                    return Err(invalid());
                }
                self.maximum.replace(maximum).is_some()
            }
            106 => return Ok(false),
            _ => return Err(invalid()),
        };
        if duplicate {
            return Err(invalid());
        }
        Ok(true)
    }

    fn finish(self, at: usize) -> Result<HullLayout, ShaderError> {
        let (
            Some(domain),
            Some(partitioning),
            Some(output),
            Some(input_control_points),
            Some(output_control_points),
        ) = (
            self.domain,
            self.partitioning,
            self.output,
            self.inputs,
            self.controls,
        )
        else {
            return Err(ShaderError::invalid(
                at,
                "missing DXBC hull stage declarations",
            ));
        };
        Ok(HullLayout {
            domain,
            partitioning,
            output,
            input_control_points,
            output_control_points,
            maximum_tessellation_factor: self.maximum.unwrap_or(64.0),
        })
    }
}
