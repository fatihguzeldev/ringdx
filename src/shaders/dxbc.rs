use super::{ShaderError, ShaderStage};

mod checksum;
mod container;
mod dxil;
pub(crate) use dxil::{Amplification, Export, MeshInputs, MeshResource, MeshShader};
pub(crate) mod dispatch_roots;
mod geometry;
mod linkage;
mod tessellation;
mod tokens;
mod wave;
mod wgsl;
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) use wgsl::ResidentMesh;

pub(crate) use checksum::root_container;
pub(crate) use container::{MAX_CONTAINER_BYTES, root_signature};
pub(crate) use geometry::StreamOutputSource;
pub use geometry::{
    GEOMETRY_CONSTANT_BINDING_BASE, GEOMETRY_WORKGROUP_SIZE, GeometryInput, GeometryOutput,
    GeometryShader,
};
pub use linkage::{
    ClassBinding, ClassInstance, ClassLinkage, ClassOffsets, ClassType, read_class_linkage,
    specialize_class_linkage,
};
pub use tessellation::{
    DOMAIN_CONSTANT_BINDING_BASE, DOMAIN_WORKGROUP_SIZE, DomainShader, HULL_CONSTANT_BINDING_BASE,
    HULL_WORKGROUP_SIZE, HullLayout, HullPhaseKind, HullShader, TessellationDomain,
    TessellationOutput, TessellationPartitioning,
};
pub(crate) use tokens::sm51::{
    BindingRange, BufferArray, File as BindingFile, RegisterLink, Registers, registers,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Vertex,
    Pixel,
    Compute,
    Geometry,
    Domain,
    Hull(tessellation::HullPhaseKind),
}

impl Stage {
    fn resources(self) -> ResourceStage {
        match self {
            Self::Vertex => ResourceStage::Vertex,
            Self::Pixel => ResourceStage::Pixel,
            Self::Compute => ResourceStage::Compute,
            Self::Geometry => ResourceStage::Geometry,
            Self::Hull(_) => ResourceStage::Hull,
            Self::Domain => ResourceStage::Domain,
        }
    }

    fn graphics(self) -> Option<ShaderStage> {
        match self {
            Self::Vertex => Some(ShaderStage::Vertex),
            Self::Pixel => Some(ShaderStage::Pixel),
            Self::Compute | Self::Geometry | Self::Domain | Self::Hull(_) => None,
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
    ClipDistance,
    CullDistance,
    RenderTargetArrayIndex,
    ViewportArrayIndex,
    Target,
    Depth,
    DepthGreaterEqual,
    DepthLessEqual,
    StencilRef,
    VertexId,
    InstanceId,
    PrimitiveId,
    GeometryInstanceId,
    FrontFace,
    SampleIndex,
    Coverage,
    InnerCoverage,
    TessFactor,
    InsideTessFactor,
}

impl SystemValue {
    pub(crate) fn routes_rasterizer(self) -> bool {
        matches!(
            self,
            Self::RenderTargetArrayIndex | Self::ViewportArrayIndex
        )
    }

    pub(crate) fn is_clip_or_cull(self) -> bool {
        matches!(self, Self::ClipDistance | Self::CullDistance)
    }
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

fn valid_rasterizer_route(param: &Input, outputs: &[Input]) -> bool {
    param.mask.count_ones() == 1
        && param.semantic_index == 0
        && param.component_type == ComponentType::Uint
        && outputs
            .iter()
            .filter(|output| output.system_value == param.system_value)
            .count()
            == 1
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConstantBuffer {
    pub stage: ShaderStage,
    pub slot: u32,
    pub registers: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum PixelBufferArena {
    Direct,
    #[cfg(target_arch = "wasm32")]
    Linear,
    Paged,
}

pub(crate) const PIXEL_BUFFER_PAGES_BINDING: u32 = 589;
pub(crate) const SOFTWARE_CONSTANT_ARENA_BINDING: u32 = 7;
pub(crate) const SOFTWARE_VERTEX_CONSTANTS_BINDING: u32 = 9;
#[cfg(target_arch = "wasm32")]
pub(crate) const RESIDENT_TESSELLATION_CONSTANTS_BINDING: u32 = 11;
#[cfg(target_arch = "wasm32")]
pub(crate) const RESIDENT_STAGE_SRV_BASES: [u32; 3] = [600, 729, 858];
pub(crate) const PIXEL_UAV_BINDING_BASE: u32 = TEXTURE_LOAD_DEFAULTS_BINDING + 1;
pub(crate) const PIXEL_UAV_BOUNDS_BINDING: u32 = PIXEL_UAV_BINDING_BASE + 8;
pub(crate) const PIXEL_UAV_COUNTERS_BINDING: u32 = PIXEL_UAV_BOUNDS_BINDING + 1;
pub(crate) const PIXEL_STORAGE_TEXTURE_BASE: u32 = PIXEL_UAV_COUNTERS_BINDING + 1;

pub(crate) const fn raster_srv_binding(stage: usize, slot: u32) -> u32 {
    PIXEL_STORAGE_TEXTURE_BASE + 16 + stage as u32 * (BUFFER_SRV_SLOTS as u32 + 1) + slot
}
// Pixel buffer SRVs use the sampled page path when writable buffers are banked.
pub(crate) const PIXEL_UAV_ARENA_BASE: u32 = raster_srv_binding(1, 0);
const PIXEL_STORAGE_FALLBACK: &str = "\n// Direct3D pixel storage bindings\n";

pub const STORAGE_BOUNDS_BINDING: u32 = 150;
pub(crate) const EXTENDED_STAGE_SRV_GROUP: u32 = 1;
pub(crate) const EXTENDED_STAGE_SRV_ARENA: u32 = 152;
pub(crate) const BUFFER_SRV_PAGE_EDGE: u32 = 4096;
pub(crate) const BUFFER_SRV_SLOTS: usize = 128;
pub(crate) const LEGACY_UAV_SLOTS: usize = 8;
pub(crate) const UAV_SLOTS: usize = 64;
pub(crate) const COMPUTE_UAV_ARENA_BASE: u32 = 224;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct PackedUavs {
    pub banks: [u8; UAV_SLOTS],
    pub count: u8,
    pub tiled: u64,
    pub tiled_banks: u8,
}

impl PackedUavs {
    fn tiled_banks_for(self, slot: u32) -> u8 {
        if self.tiled & (1 << slot) != 0 {
            self.tiled_banks
        } else {
            0
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct ComputeStorageLayout<'a> {
    pub packed_srvs: bool,
    pub packed_constants: u32,
    pub paged: bool,
    pub ordered_atomics: bool,
    pub packed_uavs: Option<&'a PackedUavs>,
    pub formats: Option<&'a [Option<StorageTextureFormat>; UAV_SLOTS]>,
    pub atomic_groups: &'a AtomicTexturePages,
}

pub(crate) const fn pixel_uav_binding(slot: u32) -> u32 {
    if slot < LEGACY_UAV_SLOTS as u32 {
        PIXEL_UAV_BINDING_BASE + slot
    } else {
        920 + slot - LEGACY_UAV_SLOTS as u32
    }
}

pub(crate) const fn storage_texture_binding(base: u32, slot: u32) -> u32 {
    if base == PIXEL_STORAGE_TEXTURE_BASE && slot >= LEGACY_UAV_SLOTS as u32 {
        780 + slot - LEGACY_UAV_SLOTS as u32
    } else {
        base + slot
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) use wgsl::emit_expanded_uavs;
#[cfg(target_arch = "wasm32")]
pub(crate) use wgsl::{emit_capture_buffer_srvs, pack_stage_buffer_srvs};
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) const EXTENDED_STAGE_UAV_GROUP: u32 = 3;
pub const STORAGE_COUNTERS_BINDING: u32 = 151;
pub(crate) const COHERENT_GROUPS_BINDING: u32 = 154;

const CAPTURE_INPUT_SLOT: u32 = BUFFER_SRV_SLOTS as u32;
const CAPTURE_INPUT_BOUNDS: u32 = (BUFFER_SRV_SLOTS + UAV_SLOTS) as u32;
// A vertex shader may consume the entire guest UAV namespace. Keep
// register capture outside that namespace, just as for the input stream.
const CAPTURE_OUTPUT_SLOT: u32 = UAV_SLOTS as u32;
const CAPTURE_OUTPUT_BOUNDS: u32 = CAPTURE_INPUT_BOUNDS + 1;
const CAPTURE_OUTPUT_BINDING: u32 = 155;
pub(crate) const COMPUTE_BOUNDS_COUNT: usize = CAPTURE_OUTPUT_BOUNDS as usize + 1;
const CAPTURE_INPUT_BINDING: u32 = 153;
pub(crate) const CAPTURE_SRV_ARENA_BINDING: u32 = 152;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CounterMode {
    Append,
    Counter,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CounterUse {
    pub slot: u32,
    pub mode: CounterMode,
    pub increment: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StorageKind {
    Raw,
    /// A feedback UAV has no general-purpose read or write operations.
    Feedback {
        min_mip: bool,
        array: bool,
    },
    Structured {
        stride: u32,
    },
    Typed {
        component: TextureComponent,
        atomic: bool,
    },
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
            StorageAccess::ReadOnly if self.slot == CAPTURE_INPUT_SLOT => CAPTURE_INPUT_BOUNDS,
            StorageAccess::ReadOnly => self.slot,
            StorageAccess::ReadWrite if self.slot == CAPTURE_OUTPUT_SLOT => CAPTURE_OUTPUT_BOUNDS,
            StorageAccess::ReadWrite => BUFFER_SRV_SLOTS as u32 + self.slot,
        }
    }

    pub const fn binding(self) -> u32 {
        match self.bounds_index() {
            CAPTURE_INPUT_BOUNDS => CAPTURE_INPUT_BINDING,
            CAPTURE_OUTPUT_BOUNDS => CAPTURE_OUTPUT_BINDING,
            index if index >= (BUFFER_SRV_SLOTS + LEGACY_UAV_SLOTS) as u32 => {
                160 + index - (BUFFER_SRV_SLOTS + LEGACY_UAV_SLOTS) as u32
            }
            index => 14 + index,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ComputeConstantBuffer {
    pub slot: u32,
    pub registers: u32,
}

pub(crate) const STORAGE_TEXTURE_GROUP: u32 = 1;
pub(crate) const STORAGE_TEXTURE_ATOMIC_DATA_BASE: u32 = PIXEL_BUFFER_PAGES_BINDING + 1;
pub(crate) const STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS: usize = 128;
pub(crate) const STORAGE_TEXTURE_METADATA: u32 =
    STORAGE_TEXTURE_ATOMIC_DATA_BASE + STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS as u32;
pub(crate) type AtomicTexturePages = [Option<[u8; 2]>; UAV_SLOTS];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) enum StorageTextureFormat {
    Native(&'static str),
    OrderedAtomic(&'static str),
    Shared {
        format: &'static str,
        slot: u8,
        ordered: bool,
    },
    Packed(PackedTextureStore),
    Sparse(PackedTextureStore),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PackedTextureStore {
    pub kind: u32,
    pub widths: [u32; 4],
    pub channels: [u8; 4],
    pub bytes: u32,
}

impl PackedTextureStore {
    pub(crate) fn single_component_word(self) -> bool {
        self.bytes == 4 && self.widths == [32, 0, 0, 0] && self.channels[0] == 0
    }
}

pub(crate) fn atomic_texture_buffer_count(pages: &AtomicTexturePages) -> u32 {
    pages
        .iter()
        .flatten()
        .map(|&[first, count]| u32::from(first) + u32::from(count))
        .max()
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageTextureUse {
    pub slot: u32,
    pub dimension: TextureDimension,
    pub component: TextureComponent,
    pub read: bool,
    pub write: bool,
    pub(crate) dimensions: bool,
    atomic_ops: u16,
}

pub(crate) fn storage_texture_metadata_slots(bindings: &[StorageTextureUse]) -> usize {
    bindings
        .iter()
        .map(|binding| binding.slot as usize + 1)
        .max()
        .unwrap_or(0)
        .max(LEGACY_UAV_SLOTS)
}

impl StorageTextureUse {
    pub fn atomic(self) -> bool {
        self.atomic_ops != 0
    }

    pub(crate) fn dimensions_only(self) -> bool {
        self.dimensions && !self.read && !self.write && !self.atomic()
    }
}

#[derive(Debug)]
pub struct ComputeShader {
    roots: Option<Box<dispatch_roots::Specialization>>,
    uav_write_mask: u64,
    source: String,
    #[cfg(target_arch = "wasm32")]
    dispatch_stream: Option<[u32; 2]>,
    #[cfg(target_arch = "wasm32")]
    coherent_groups: bool,
    #[cfg(target_arch = "wasm32")]
    texture_fences: bool,
    #[cfg(target_arch = "wasm32")]
    buffer_srvs: ComputeBufferSrvs,
    #[cfg(target_arch = "wasm32")]
    storage_suffix: usize,
    #[cfg(target_arch = "wasm32")]
    compute_entry: Option<std::ops::Range<usize>>,
    #[cfg(any(test, target_arch = "wasm32"))]
    variant_program: Option<Box<Shader>>,
    storage_textures: Vec<StorageTextureUse>,
    workgroup_size: [u32; 3],
    workgroup_storage_bytes: u32,
    constants: Vec<ComputeConstantBuffer>,
    storage: Vec<StorageUse>,
    counters: Vec<CounterUse>,
    textures: Vec<TextureUse>,
    samplers: Vec<SamplerUse>,
    pairs: Vec<SamplePair>,
    uses_texture_load: bool,
    uses_tiled_feedback: bool,
    #[cfg(any(test, target_arch = "wasm32"))]
    indirect_write: Option<tokens::indirect_writes::IndirectWrite>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
struct ComputeBufferSrvs {
    source: std::ops::Range<usize>,
    first: usize,
    count: usize,
    stage: Stage,
}

impl ComputeShader {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn uav_write_mask(&self) -> u64 {
        self.uav_write_mask
    }

    // AS and MS lowering also writes internal payloads, vertices and counts.
    // Only writes to relocated guest descriptors need ALLOW_UAV_WRITES.
    pub(crate) fn writes_mesh_uavs(&self, resources: &[MeshResource]) -> bool {
        resources
            .iter()
            .any(|r| r.file == BindingFile::Uav && self.uav_write_mask & (1u64 << r.slot) != 0)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn uses_texture_metadata(&self) -> bool {
        self.uses_texture_load || !self.textures.is_empty()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ShaderError> {
        Self::parse_compute(bytes, None, BindingModel::Registers)
    }

    #[cfg(test)]
    pub(crate) fn parse_linked(bytes: &[u8]) -> Result<Self, ShaderError> {
        Self::parse_compute(bytes, None, BindingModel::Linked)
    }

    /// Add two read-only views for the argument records and their GPU-written count.
    pub(crate) fn dispatch_stream(
        bytes: &[u8],
        stride: u32,
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        if stride < 12 || !stride.is_multiple_of(4) {
            return Err(ShaderError::invalid(0, "invalid dispatch stride"));
        }
        Self::parse_compute(bytes, Some(stride), model)
    }

    pub(crate) fn parse_with_bindings(
        bytes: &[u8],
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        Self::parse_compute(bytes, None, model)
    }

    fn parse_compute(
        bytes: &[u8],
        stream_stride: Option<u32>,
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        let container::Container {
            program,
            aon9,
            input,
            output,
            ..
        } = container::Container::parse(bytes)?;
        if aon9.is_some() || !input.is_empty() || !output.is_empty() {
            return Err(ShaderError::invalid(
                program.offset,
                "invalid DXBC compute interface",
            ));
        }
        Self::from_program(program, stream_stride, model)
    }

    fn from_program(
        program: container::Chunk<'_>,
        stream_stride: Option<u32>,
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        let input = Vec::new();
        let output = Vec::new();
        let mut shader = Shader {
            stage: Stage::Compute,
            downlevel: None,
            program: tokens::Program::parse(program, Stage::Compute, &input, &output, &[], model)?,
            input,
            output,
        };
        let dispatch_stream = if let Some(stride) = stream_stride {
            let storage = &mut shader.program.storage;
            let mut free = (0..BUFFER_SRV_SLOTS as u32).filter(|slot| {
                !storage
                    .iter()
                    .any(|s| s.access == StorageAccess::ReadOnly && s.slot == *slot)
            });
            let (Some(records), Some(count)) = (free.next(), free.next()) else {
                return Err(ShaderError::unsupported(
                    0,
                    "dispatch stream requires two free buffer SRVs",
                ));
            };
            let operands = [
                StorageUse {
                    slot: records,
                    access: StorageAccess::ReadOnly,
                    kind: StorageKind::Structured { stride },
                },
                StorageUse {
                    slot: count,
                    access: StorageAccess::ReadOnly,
                    kind: StorageKind::Raw,
                },
            ];
            storage.extend(operands);
            Some(operands.map(StorageUse::binding))
        } else {
            None
        };
        let (mut source, _srv_source, _compute_entry) =
            wgsl::emit_compute(&shader, false, None, dispatch_stream);
        #[cfg(target_arch = "wasm32")]
        let storage_suffix = source.len();
        wgsl::emit_storage_textures(
            &mut source,
            &shader.program.storage_textures,
            &[None; UAV_SLOTS],
            &[None; UAV_SLOTS],
            [STORAGE_TEXTURE_GROUP, 0],
        );
        Ok(Self {
            source,
            roots: None,
            #[cfg(target_arch = "wasm32")]
            dispatch_stream,
            #[cfg(target_arch = "wasm32")]
            coherent_groups: dispatch_stream.is_none() && shader.program.needs_coherent_groups(),
            #[cfg(target_arch = "wasm32")]
            texture_fences: shader.program.has_storage_textures()
                && shader
                    .program
                    .instructions
                    .iter()
                    .any(|step| matches!(step, tokens::Step::Barrier { storage: true, .. })),
            #[cfg(target_arch = "wasm32")]
            buffer_srvs: ComputeBufferSrvs {
                source: _srv_source,
                first: 0,
                count: shader
                    .program
                    .storage
                    .iter()
                    .filter(|buffer| buffer.access == StorageAccess::ReadOnly)
                    .count(),
                stage: Stage::Compute,
            },
            #[cfg(target_arch = "wasm32")]
            storage_suffix,
            #[cfg(target_arch = "wasm32")]
            compute_entry: _compute_entry,
            #[cfg(any(test, target_arch = "wasm32"))]
            variant_program: ((shader.program.workgroup_size != Some([1; 3])
                && shader
                    .program
                    .storage_textures
                    .iter()
                    .any(|usage| usage.atomic()))
                || shader
                    .program
                    .storage
                    .iter()
                    .any(|storage| storage.access == StorageAccess::ReadWrite))
            .then(|| Box::new(shader.clone())),
            workgroup_size: shader.program.workgroup_size.unwrap(),
            uses_texture_load: shader.uses_texture_load(),
            uses_tiled_feedback: shader.uses_tiled_feedback(),
            workgroup_storage_bytes: (shader.program.shared_words
                + shader.program.fence_scratch_words())
                * 4
                + 16 * u32::from(dispatch_stream.is_some()),
            #[cfg(any(test, target_arch = "wasm32"))]
            indirect_write: dispatch_stream
                .is_none()
                .then(|| tokens::indirect_writes::IndirectWrite::analyze(&shader.program))
                .flatten(),
            uav_write_mask: shader.uav_write_mask(),
            storage_textures: shader.program.storage_textures,
            constants: shader.program.constants,
            storage: shader.program.storage,
            counters: shader.program.counters,
            textures: shader.program.textures,
            samplers: shader.program.samplers,
            pairs: shader.program.sample_pairs,
        })
    }

    pub fn source(&self) -> &str {
        self.roots.as_ref().map_or(&self.source, |r| &r.source)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn buffer_srv_count(&self) -> usize {
        self.buffer_srvs.count
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn buffer_srvs(&self) -> impl Iterator<Item = StorageUse> + '_ {
        self.storage[self.buffer_srvs.first..]
            .iter()
            .copied()
            .filter(|buffer| buffer.access == StorageAccess::ReadOnly)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn buffer_uavs(&self) -> impl Iterator<Item = StorageUse> + Clone + '_ {
        self.storage[self.buffer_srvs.first..]
            .iter()
            .copied()
            .filter(|buffer| buffer.access == StorageAccess::ReadWrite)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn physical_storage(
        &self,
        packed_srvs: bool,
        packed_uavs: bool,
    ) -> impl Iterator<Item = StorageUse> + '_ {
        self.storage
            .iter()
            .copied()
            .enumerate()
            .filter_map(move |(index, buffer)| {
                let packed = index >= self.buffer_srvs.first
                    && match buffer.access {
                        StorageAccess::ReadOnly => packed_srvs,
                        StorageAccess::ReadWrite => packed_uavs,
                    };
                (!packed).then_some(buffer)
            })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn source_with_storage(&self, layout: ComputeStorageLayout<'_>) -> String {
        let ComputeStorageLayout {
            packed_srvs,
            packed_constants,
            paged,
            ordered_atomics,
            packed_uavs,
            formats,
            atomic_groups,
        } = layout;
        let variant = self
            .variant_program
            .as_deref()
            .filter(|_| ordered_atomics || packed_uavs.is_some())
            .map(|shader| {
                if shader.stage == Stage::Vertex {
                    let (source, range) = wgsl::emit_vertex_capture(
                        shader,
                        self.storage[0],
                        self.storage[1],
                        packed_uavs,
                    );
                    (source, range, None)
                } else {
                    wgsl::emit_compute(shader, ordered_atomics, packed_uavs, self.dispatch_stream)
                }
            });
        let (shader_body, srv_range, entry) = match &variant {
            Some((body, srv, entry)) => (body.as_str(), srv, entry),
            None => {
                let end = if formats.is_some() {
                    self.storage_suffix
                } else {
                    self.source.len()
                };
                (
                    &self.source[..end],
                    &self.buffer_srvs.source,
                    &self.compute_entry,
                )
            }
        };
        let mut source = String::with_capacity(shader_body.len());
        let mut start = 0;
        if packed_srvs {
            source.push_str(&shader_body[..srv_range.start]);
            wgsl::emit_compute_buffer_arena(
                &mut source,
                self.buffer_srvs.stage,
                self.buffer_srvs(),
                paged,
            );
            start = srv_range.end;
        }
        if ordered_atomics && let Some(entry) = entry {
            source.push_str(&shader_body[start..entry.start]);
            source.push_str(wgsl::ORDERED_COMPUTE_GROUP);
            source.push_str(&shader_body[entry.end..]);
            wgsl::emit_ordered_compute_entry(
                &mut source,
                self.workgroup_size,
                self.workgroup_storage_bytes != 0,
                true,
            );
        } else {
            source.push_str(&shader_body[start..]);
        }
        if let Some(formats) = formats {
            wgsl::emit_storage_textures(
                &mut source,
                &self.storage_textures,
                formats,
                atomic_groups,
                [STORAGE_TEXTURE_GROUP, 0],
            );
        }
        if let Some(roots) = &self.roots {
            source = roots.layout.lower(self, source);
        }
        if packed_constants != 0 {
            source = wgsl::pack_compute_constants(
                source,
                self.buffer_srvs.stage,
                &self.constants,
                packed_constants,
                packed_srvs,
                paged,
            );
        }
        source
    }

    pub fn storage_textures(&self) -> &[StorageTextureUse] {
        &self.storage_textures
    }

    pub fn workgroup_size(&self) -> [u32; 3] {
        self.workgroup_size
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn needs_coherent_groups(&self) -> bool {
        self.coherent_groups
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn needs_texture_fences(&self) -> bool {
        self.texture_fences
    }

    pub fn workgroup_storage_bytes(&self) -> u32 {
        self.workgroup_storage_bytes
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn ordered_workgroup_storage_bytes(&self) -> Option<u32> {
        if self.workgroup_size == [1; 3] {
            Some(self.workgroup_storage_bytes)
        } else {
            self.variant_program
                .as_deref()
                .filter(|shader| shader.stage == Stage::Compute)
                .map(wgsl::ordered_compute_storage_bytes)
        }
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn indirect_writes(
        &self,
        slot: u32,
        groups: [u32; 3],
        view_offset: u32,
        size: u32,
    ) -> Option<impl Iterator<Item = (u32, u32)> + '_> {
        let write = self
            .indirect_write
            .as_ref()
            .filter(|write| write.slot == slot)?;
        let [x, y, z] = self.workgroup_size;
        write.words(
            [
                groups[0].checked_mul(x)?,
                groups[1].checked_mul(y)?,
                groups[2].checked_mul(z)?,
            ],
            view_offset,
            size,
        )
    }

    pub fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.constants
    }

    pub fn storage_buffers(&self) -> &[StorageUse] {
        &self.storage
    }

    pub fn counters(&self) -> &[CounterUse] {
        &self.counters
    }
    pub fn textures(&self) -> &[TextureUse] {
        &self.textures
    }
    pub fn samplers(&self) -> &[SamplerUse] {
        &self.samplers
    }
    pub fn sample_pairs(&self) -> &[SamplePair] {
        &self.pairs
    }
    pub fn uses_tiled_feedback(&self) -> bool {
        self.uses_tiled_feedback
    }

    pub fn uses_texture_load(&self) -> bool {
        self.uses_texture_load
    }
}

pub(super) const TILED_FEEDBACK_DECLARATION: &str = "var<private> dx_access_unmapped: u32;";

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn enable_tiled_feedback(
    source: std::borrow::Cow<'_, str>,
) -> std::borrow::Cow<'_, str> {
    const NULL: &str = "/* DXBC unmapped access */";
    if source.contains(NULL) && source.contains(TILED_FEEDBACK_DECLARATION) {
        source.replace(NULL, "dx_access_unmapped = 1u;").into()
    } else {
        source
    }
}

// Keep texel-filtering code out of validation and compilation for ordinary samplers.
pub(super) const EXTENDED_SAMPLER_SOURCE_OPEN: &str = "/* Direct3D sampler addressing source";
pub(super) const EXTENDED_SAMPLER_SOURCE_CLOSE: &str = "Direct3D sampler addressing source */";

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn enable_extended_sampler_source(
    source: std::borrow::Cow<'_, str>,
) -> std::borrow::Cow<'_, str> {
    if !source.contains(EXTENDED_SAMPLER_SOURCE_OPEN) {
        return source;
    }
    source
        .replace(EXTENDED_SAMPLER_SOURCE_OPEN, "")
        .replace(EXTENDED_SAMPLER_SOURCE_CLOSE, "")
        .into()
}

pub const SAMPLED_RESOURCE_GROUP: u32 = 2;
pub const TEXTURE_LOAD_DEFAULTS_BINDING: u32 = 288;
pub const SAMPLED_ATLAS_PIXELS_BINDING: u32 = 573;
pub const SAMPLED_ATLAS_ROWS_BINDING: u32 = 574;
pub(crate) const SAMPLED_ATLAS_ROWS_WIDTH: u32 = 1024;
pub const SAMPLED_ATLAS_COMPRESSED_FIRST: u32 = 575;
pub const SAMPLED_ATLAS_COMPRESSED_COUNT: usize = 14;

#[cfg(target_arch = "wasm32")]
pub(crate) use wgsl::enable_compressed_atlas_banks;
#[cfg(target_arch = "wasm32")]
pub(crate) use wgsl::{enable_sampled_atlas_source, enable_sampled_atlas_source_for};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TextureDimension {
    D1,
    D1Array,
    D2,
    D2Array,
    D2Ms,
    D2MsArray,
    D3,
    Cube,
    CubeArray,
}

impl TextureDimension {
    pub(crate) const fn is_multisampled(self) -> bool {
        matches!(self, Self::D2Ms | Self::D2MsArray)
    }

    fn coordinate_mask(self) -> u8 {
        match self {
            Self::D1 => 1,
            Self::D1Array | Self::D2 | Self::D2Ms => 3,
            Self::D2Array | Self::D2MsArray | Self::D3 | Self::Cube => 7,
            Self::CubeArray => 15,
        }
    }

    fn gradient_mask(self) -> u8 {
        match self {
            Self::D1Array => 1,
            Self::D2Array => 3,
            Self::CubeArray => 7,
            _ => self.coordinate_mask(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResourceStage {
    Vertex,
    Pixel,
    Compute,
    Geometry,
    Hull,
    Domain,
}

impl ResourceStage {
    pub(crate) const fn sampled_metadata_lane(self) -> usize {
        match self {
            Self::Pixel => 1,
            Self::Hull => 2,
            Self::Domain => 3,
            Self::Geometry => 4,
            _ => 0,
        }
    }

    pub fn graphics(self) -> Option<ShaderStage> {
        match self {
            Self::Vertex => Some(ShaderStage::Vertex),
            Self::Pixel => Some(ShaderStage::Pixel),
            Self::Compute | Self::Geometry | Self::Hull | Self::Domain => None,
        }
    }
}

impl From<ShaderStage> for ResourceStage {
    fn from(stage: ShaderStage) -> Self {
        match stage {
            ShaderStage::Vertex => Self::Vertex,
            ShaderStage::Pixel => Self::Pixel,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TextureUse {
    pub stage: ResourceStage,
    pub slot: u32,
    pub dimension: TextureDimension,
    pub component: TextureComponent,
    pub samples: u32,
    pub(crate) dimensions: bool,
    /// This array holds layers selected from independent descriptor views.
    pub(crate) indexed: bool,
    pub(crate) array_samples: bool,
    pub(crate) addressed_cube: bool,
    pub(crate) mapped_components: bool,
    pub(crate) feedback_uavs: u64,
    /// Feedback can consume view metadata without reading the sampled image.
    pub(crate) feedback_only: bool,
}

impl TextureUse {
    pub const SLOTS: usize = 128;

    // A selector packs four three-bit component routes above the one-based
    // layer (or local count for arrays). XOR against identity cancels
    // the fixed validity bit.
    pub(crate) const LAYER_BITS: u32 = 32 - 4 * 3;
    pub(crate) const LAYER_MASK: u32 = (1 << Self::LAYER_BITS) - 1;

    pub(crate) const fn uses_array_samples(self) -> bool {
        matches!(self.dimension, TextureDimension::D2MsArray)
            || matches!(self.dimension, TextureDimension::D2Ms)
                && (matches!(self.samples, 2 | 8 | 16)
                    || self.array_samples
                    || matches!(
                        self.stage,
                        ResourceStage::Compute
                            | ResourceStage::Geometry
                            | ResourceStage::Hull
                            | ResourceStage::Domain
                    ))
    }

    pub const fn binding(self) -> u32 {
        resource_binding_base(self.stage) + self.slot
    }
}

// Separate metadata lanes keep the shader-stage register files independent.
const TEXTURE_METADATA_LANES: usize = 5;
pub(crate) const TEXTURE_PRESENT_OFFSET: usize = TEXTURE_METADATA_LANES;
pub(crate) const TEXTURE_CENTER_OFFSET: usize = TEXTURE_PRESENT_OFFSET + TEXTURE_METADATA_LANES;
// A multisampled texture has a single mip and no LOD clamp. Its view
// word instead contains the exact number of samples in each array layer.
pub(crate) const TEXTURE_VIEW_OFFSET: usize = TEXTURE_CENTER_OFFSET + TEXTURE_METADATA_LANES;
pub(crate) const TEXTURE_RASTER_OFFSET: usize =
    TEXTURE_VIEW_OFFSET + TextureUse::SLOTS * TEXTURE_METADATA_LANES / 4;
pub(crate) const TEXTURE_MAPPING_OFFSET: usize = TEXTURE_RASTER_OFFSET + 1;
pub(crate) const TEXTURE_FEEDBACK_OFFSET: usize =
    TEXTURE_MAPPING_OFFSET + TextureUse::SLOTS * TEXTURE_METADATA_LANES / 8;
// Only explicit descriptor views carry component mappings. Keep the
// register-model uniform at its original size and trim unused stage tails.
pub(crate) fn texture_metadata_vectors<'a>(
    textures: impl IntoIterator<Item = &'a TextureUse>,
) -> usize {
    textures
        .into_iter()
        .filter(|t| t.mapped_components)
        .map(|t| {
            let slot = t.stage.sampled_metadata_lane() * TextureUse::SLOTS + t.slot as usize;
            if t.feedback_uavs != 0 {
                TEXTURE_FEEDBACK_OFFSET + slot / 4 + 1
            } else {
                TEXTURE_MAPPING_OFFSET + slot / 8 + 1
            }
        })
        .max()
        .unwrap_or(TEXTURE_MAPPING_OFFSET)
}

#[cfg(target_arch = "wasm32")]
pub(crate) const TEXTURE_METADATA_VECTORS: usize =
    TEXTURE_FEEDBACK_OFFSET + TextureUse::SLOTS * TEXTURE_METADATA_LANES / 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SamplerUse {
    pub stage: ResourceStage,
    pub slot: u32,
    pub comparison: bool,
    pub(crate) native: bool,
    pub(crate) manual: bool,
    pub(crate) indexed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingModel {
    Registers,
    Linked,
    // The linker owns these internal slots. Guest register declarations
    // alone cannot opt into indexed descriptor metadata.
    Indexed {
        buffers: u128,
        textures: u128,
        samplers: u128,
    },
}

impl SamplerUse {
    pub const SLOTS: usize = 16;
    // A Tier 1 table can reference 16 dynamic and 2032 static states.
    pub(crate) const LINKED_SLOTS: usize = 2048;

    pub const fn binding(self) -> u32 {
        Self::binding_for(self.stage, self.slot)
    }

    pub(crate) const fn binding_for(stage: ResourceStage, slot: u32) -> u32 {
        if slot < Self::SLOTS as u32 {
            resource_binding_base(stage) + TextureUse::SLOTS as u32 + slot
        } else {
            // Addressed samplers beyond the native register bank contribute
            // constants, never a WebGPU binding. Keep their names stage-local.
            0x10000 + stage.sampled_metadata_lane() as u32 * Self::LINKED_SLOTS as u32 + slot
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SamplePair {
    pub stage: ResourceStage,
    pub texture_slot: u32,
    pub sampler_slot: u32,
    pub comparison: bool,
    pub gather: bool,
    pub filters: bool,
}

#[cfg(target_arch = "wasm32")]
impl SamplePair {
    pub(crate) const fn texture_binding(self) -> u32 {
        resource_binding_base(self.stage) + self.texture_slot
    }
}

const SAMPLED_STAGE_BINDINGS: u32 = (TextureUse::SLOTS + SamplerUse::SLOTS) as u32;
pub(crate) const HULL_SAMPLED_BASE: u32 = STORAGE_TEXTURE_METADATA + 1;
const DOMAIN_SAMPLED_BASE: u32 = HULL_SAMPLED_BASE + SAMPLED_STAGE_BINDINGS;
const GEOMETRY_SAMPLED_BASE: u32 = DOMAIN_SAMPLED_BASE + SAMPLED_STAGE_BINDINGS;
#[cfg(target_arch = "wasm32")]
pub(crate) const SAMPLED_TEXTURE_BINDING_COUNT: usize =
    4 * SAMPLED_STAGE_BINDINGS as usize + TextureUse::SLOTS;

pub(crate) const fn native_sampled_binding(binding: u32) -> u32 {
    if binding >= GEOMETRY_SAMPLED_BASE {
        binding - GEOMETRY_SAMPLED_BASE
    } else {
        binding
    }
}

const fn resource_binding_base(stage: ResourceStage) -> u32 {
    match stage {
        ResourceStage::Pixel | ResourceStage::Compute => 0,
        ResourceStage::Geometry => GEOMETRY_SAMPLED_BASE,
        ResourceStage::Hull => HULL_SAMPLED_BASE,
        ResourceStage::Domain => DOMAIN_SAMPLED_BASE,
        ResourceStage::Vertex => SAMPLED_STAGE_BINDINGS,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SampledResources<'a> {
    pub textures: &'a [TextureUse],
    pub samplers: &'a [SamplerUse],
    pub pairs: &'a [SamplePair],
    pub uses_texture_load: bool,
}

#[cfg(target_arch = "wasm32")]
impl SampledResources<'_> {
    pub(crate) fn uses_texture_metadata(self) -> bool {
        self.uses_texture_load || !self.textures.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Shader {
    stage: Stage,
    downlevel: Option<DownlevelProfile>,
    input: Vec<Input>,
    output: Vec<Input>,
    program: tokens::Program,
}

#[derive(Debug)]
pub struct VertexCapture {
    pub program: ComputeShader,
    pub input_registers: u32,
    pub output_registers: u32,
}

impl Shader {
    pub(crate) fn with_texture_views(&self, arrays: u128, cubes: u128) -> Self {
        let mut shader = self.clone();
        for binding in &mut shader.program.textures {
            let slot = 1u128 << binding.slot;
            if arrays & slot != 0 {
                binding.array_samples = true;
            }
            if cubes & slot != 0 {
                binding.addressed_cube = true;
            }
        }
        if cubes != 0 {
            for sampler in &mut shader.program.samplers {
                let mut native = false;
                for pair in shader
                    .program
                    .sample_pairs
                    .iter()
                    .filter(|pair| pair.sampler_slot == sampler.slot)
                {
                    let texture = shader
                        .program
                        .textures
                        .binary_search_by_key(&pair.texture_slot, |texture| texture.slot)
                        .unwrap();
                    if shader.program.textures[texture].addressed_cube {
                        sampler.manual = true;
                    } else {
                        native |= pair.filters;
                    }
                }
                sampler.native &= native;
            }
        }
        shader
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn vertex_pull_source(
        &self,
        inputs: &[crate::graphics::modern::VertexInput],
        strides: &[u32],
        remapped: bool,
    ) -> String {
        wgsl::vertex_pull::emit(self, inputs, strides, remapped)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn vertex_raw_pull_source(
        &self,
        inputs: &[crate::graphics::modern::VertexInput],
        instance_steps: &[u32],
        paged: bool,
        index_arity: u32,
        remap_instance: bool,
    ) -> String {
        wgsl::vertex_pull::emit_raw(
            self,
            inputs,
            instance_steps,
            paged,
            index_arity,
            remap_instance,
        )
    }

    fn capture_registers(&self) -> (usize, usize) {
        let input_registers = self
            .program
            .input_read
            .iter()
            .rposition(|&mask| mask != 0)
            .map_or(0, |slot| slot + 1);
        let output_registers = self
            .program
            .declared_outputs
            .iter()
            .rposition(|&mask| mask != 0)
            .map_or(0, |slot| slot + 1);
        (input_registers, output_registers)
    }

    pub fn vertex_capture(&self) -> Result<VertexCapture, ShaderError> {
        if self.stage != Stage::Vertex {
            return Err(ShaderError::invalid(
                0,
                "vertex capture requires a DXBC vertex shader",
            ));
        }
        let (input_registers, output_registers) = self.capture_registers();
        if output_registers == 0 {
            return Err(ShaderError::invalid(0, "vertex capture has no outputs"));
        }
        let arrays = self
            .program
            .textures
            .iter()
            .filter(|texture| {
                texture.dimension == TextureDimension::D2Ms && !texture.uses_array_samples()
            })
            .fold(0u128, |slots, texture| slots | (1u128 << texture.slot));
        let cubes = self
            .program
            .textures
            .iter()
            .filter(|texture| {
                matches!(
                    texture.dimension,
                    TextureDimension::Cube | TextureDimension::CubeArray
                ) && !texture.addressed_cube
                    && self
                        .program
                        .sample_pairs
                        .iter()
                        .any(|pair| pair.texture_slot == texture.slot && pair.filters)
            })
            .fold(0u128, |slots, texture| slots | (1u128 << texture.slot));
        // Compute capture fixes its view types before the actual views are bound.
        let specialized;
        let shader = if arrays != 0 || cubes != 0 {
            specialized = self.with_texture_views(arrays, cubes);
            &specialized
        } else {
            self
        };
        let input_slot =
            (0..BUFFER_SRV_SLOTS as u32)
                .find(|slot| {
                    !self.program.storage.iter().any(|buffer| {
                        buffer.access == StorageAccess::ReadOnly && buffer.slot == *slot
                    })
                })
                .unwrap_or(CAPTURE_INPUT_SLOT);
        let input = StorageUse {
            slot: input_slot,
            ..wgsl::CAPTURE_INPUT
        };
        let output = StorageUse {
            slot: if self.has_unordered_access() {
                CAPTURE_OUTPUT_SLOT
            } else {
                0
            },
            ..wgsl::CAPTURE_OUTPUT
        };
        let (mut source, _srv_source) = wgsl::emit_vertex_capture(shader, input, output, None);
        #[cfg(target_arch = "wasm32")]
        let storage_suffix = source.len();
        wgsl::emit_storage_textures(
            &mut source,
            shader.texture_uavs(),
            &[None; UAV_SLOTS],
            &[None; UAV_SLOTS],
            [STORAGE_TEXTURE_GROUP, 0],
        );
        Ok(VertexCapture {
            program: ComputeShader {
                roots: None,
                uav_write_mask: self.uav_write_mask(),
                source,
                #[cfg(target_arch = "wasm32")]
                dispatch_stream: None,
                #[cfg(target_arch = "wasm32")]
                coherent_groups: false,
                #[cfg(target_arch = "wasm32")]
                texture_fences: false,
                #[cfg(target_arch = "wasm32")]
                buffer_srvs: ComputeBufferSrvs {
                    source: _srv_source,
                    first: 2, // Capture input and output precede the guest SRVs.
                    count: self
                        .program
                        .storage
                        .iter()
                        .filter(|view| view.access == StorageAccess::ReadOnly)
                        .count(),
                    stage: Stage::Vertex,
                },
                workgroup_size: [64, 1, 1],
                workgroup_storage_bytes: 0,
                constants: self.program.constants.clone(),
                storage: [input, output]
                    .into_iter()
                    .chain(self.program.storage.iter().copied())
                    .collect(),
                counters: self.program.counters.clone(),
                textures: shader.program.textures.clone(),
                samplers: self.program.samplers.clone(),
                pairs: self.program.sample_pairs.clone(),
                uses_texture_load: self.uses_texture_load(),
                uses_tiled_feedback: self.uses_tiled_feedback(),
                #[cfg(any(test, target_arch = "wasm32"))]
                indirect_write: None,
                #[cfg(target_arch = "wasm32")]
                storage_suffix,
                #[cfg(target_arch = "wasm32")]
                compute_entry: None,
                #[cfg(any(test, target_arch = "wasm32"))]
                variant_program: shader
                    .buffer_uavs()
                    .next()
                    .map(|_| Box::new(shader.clone())),
                storage_textures: shader.texture_uavs().to_vec(),
            },
            input_registers: input_registers as u32,
            output_registers: output_registers as u32,
        })
    }
}

impl Shader {
    pub(crate) fn constant_buffers(&self) -> &[ComputeConstantBuffer] {
        &self.program.constants
    }

    pub(crate) fn resident_buffer_srvs(&self) -> &[StorageUse] {
        let end = self
            .program
            .storage
            .partition_point(|buffer| buffer.access == StorageAccess::ReadOnly);
        &self.program.storage[..end]
    }

    pub(crate) fn sampled_resources(&self) -> SampledResources<'_> {
        SampledResources {
            textures: &self.program.textures,
            samplers: &self.program.samplers,
            pairs: &self.program.sample_pairs,
            uses_texture_load: self.uses_texture_load(),
        }
    }

    pub fn uses_tiled_feedback(&self) -> bool {
        self.program.uses_tiled_feedback
    }

    pub(crate) fn uses_texture_load(&self) -> bool {
        self.program.uses_texture_load
    }

    pub fn parse(bytes: &[u8], stage: ShaderStage) -> Result<Self, ShaderError> {
        Self::parse_with_bindings(bytes, stage, BindingModel::Registers)
    }

    pub(crate) fn parse_with_bindings(
        bytes: &[u8],
        stage: ShaderStage,
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        let container::Container {
            program,
            aon9,
            input,
            output,
            ..
        } = container::Container::parse(bytes)?;
        let program_offset = program.offset;
        let downlevel = aon9.map(|part| part.downlevel_profile(stage)).transpose()?;
        let mut program =
            tokens::Program::parse(program, stage.into(), &input, &output, &[], model)?;
        if stage == ShaderStage::Vertex {
            program
                .storage
                .sort_by_key(|buffer| buffer.access == StorageAccess::ReadWrite);
        }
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
                        && program
                            .input_read
                            .get(param.location as usize)
                            .is_some_and(|&mask| mask & param.mask != 0)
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
                (ShaderStage::Pixel, SystemValue::ClipDistance | SystemValue::CullDistance) => true,
                (
                    ShaderStage::Pixel,
                    SystemValue::FrontFace
                    | SystemValue::PrimitiveId
                    | SystemValue::SampleIndex
                    | SystemValue::RenderTargetArrayIndex
                    | SystemValue::ViewportArrayIndex,
                ) => {
                    param.mask.count_ones() == 1
                        && param.semantic_index == 0
                        && param.component_type == ComponentType::Uint
                }
                (ShaderStage::Pixel, SystemValue::Coverage | SystemValue::InnerCoverage) => {
                    (if param.system_value == SystemValue::Coverage {
                        program.input_coverage
                    } else {
                        program.input_inner_coverage
                    }) && param.mask == 1
                        && param.component_type == ComponentType::Uint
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
                (ShaderStage::Vertex, SystemValue::ClipDistance | SystemValue::CullDistance) => {
                    true
                }
                (ShaderStage::Vertex, system) if system.routes_rasterizer() => {
                    program.version >= (5, 0) && valid_rasterizer_route(param, &output)
                }
                (ShaderStage::Pixel, SystemValue::Target) => {
                    (downlevel.is_none() || param.component_type == ComponentType::Float)
                        && param.location < 8
                        && param.semantic_index == param.location
                }
                (
                    ShaderStage::Pixel,
                    SystemValue::Depth
                    | SystemValue::DepthGreaterEqual
                    | SystemValue::DepthLessEqual,
                ) => {
                    param.component_type == ComponentType::Float
                        && param.mask == 1
                        && param.semantic_index == 0
                }
                (ShaderStage::Pixel, SystemValue::Coverage) => {
                    program.output_coverage
                        && param.mask == 1
                        && param.component_type == ComponentType::Uint
                }
                (ShaderStage::Pixel, SystemValue::StencilRef) => {
                    program.output_stencil_ref
                        && param.mask == 1
                        && param.semantic_index == 0
                        && param.component_type == ComponentType::Uint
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

    pub(crate) fn uses_extended_uav_slots(&self) -> bool {
        self.program.storage.iter().any(|binding| {
            binding.access == StorageAccess::ReadWrite && binding.slot >= LEGACY_UAV_SLOTS as u32
        }) || self
            .program
            .storage_textures
            .iter()
            .any(|binding| binding.slot >= LEGACY_UAV_SLOTS as u32)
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

    pub(crate) fn sample_frequency(&self) -> bool {
        self.input.iter().any(|input| {
            let slot = input.location as usize;
            self.program.input_masks.get(slot).is_some_and(|&declared| {
                declared & input.mask != 0
                    && (input.system_value == SystemValue::SampleIndex
                        || self.program.interpolation[slot].iter().enumerate().any(
                            |(lane, &mode)| mode >= 6 && declared & input.mask & (1 << lane) != 0,
                        ))
            })
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn software_inputs(&self) -> impl Iterator<Item = (&Input, u8, [u8; 4])> {
        self.input.iter().filter_map(|input| {
            let slot = input.location as usize;
            let mask = input.mask & self.program.input_read.get(slot).copied().unwrap_or(0);
            (mask != 0).then(|| (input, mask, self.program.interpolation[slot]))
        })
    }

    pub(crate) fn unordered_access_counters(&self) -> &[CounterUse] {
        &self.program.counters
    }

    // RW descriptors can be used exclusively for loads. Inspect all instruction
    // bodies, including subroutines, and exclude group-shared stores.
    pub(crate) fn uav_write_mask(&self) -> u64 {
        use tokens::{AtomicTarget, Step, Storage};
        if !self.has_unordered_access() {
            return 0;
        }
        self.program.instructions.iter().fold(0, |mask, op| {
            let slot = match op {
                Step::Store {
                    storage: Storage::External(view),
                    ..
                } => view.slot,
                Step::StoreTyped { slot, .. } | Step::Counter { slot, .. } => *slot,
                Step::Atomic(a) => match a.target {
                    AtomicTarget::Buffer(Storage::External(view)) => view.slot,
                    AtomicTarget::Texture(slot) => slot,
                    AtomicTarget::Buffer(Storage::Shared(_)) => return mask,
                },
                Step::Feedback(write) => write.storage.slot,
                _ => return mask,
            };
            mask | (1u64 << slot)
        })
    }

    pub(crate) fn buffer_uav_data_mask(&self) -> u64 {
        self.program.buffer_uav_data_mask
    }

    pub(crate) fn buffer_uavs(&self) -> impl Iterator<Item = StorageUse> + '_ {
        self.program
            .storage
            .iter()
            .copied()
            .filter(|usage| usage.access == StorageAccess::ReadWrite)
    }

    pub(crate) fn texture_uavs(&self) -> &[StorageTextureUse] {
        &self.program.storage_textures
    }

    pub(crate) fn has_unordered_access(&self) -> bool {
        self.program
            .storage
            .iter()
            .any(|usage| usage.access == StorageAccess::ReadWrite)
            || !self.program.storage_textures.is_empty()
    }

    pub(crate) fn requires_unordered_access(&self) -> bool {
        self.has_unordered_access() || self.has_global_uav_fence()
    }

    pub(crate) fn has_global_uav_fence(&self) -> bool {
        self.program.global_uav_fence
    }

    pub(crate) fn reads_inner_coverage(&self) -> bool {
        self.program.input_inner_coverage
    }

    pub(crate) fn writes_stencil_ref(&self) -> bool {
        self.program.output_stencil_ref
    }

    pub(crate) fn rasterizer_ordered_uavs(&self) -> u64 {
        self.program.rasterizer_ordered_uavs
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn requires_serial_pixel_fences(&self) -> bool {
        self.stage == Stage::Pixel && self.program.global_uav_fence && self.has_unordered_access()
    }

    pub(crate) fn uses_waves(&self) -> bool {
        self.program.waves
    }

    pub(crate) fn uses_pixel_waves(&self) -> bool {
        self.stage == Stage::Pixel && self.uses_waves()
    }

    // Neighbor invocations are reconstructed from interpolants. They cannot
    // observe early depth or another invocation's UAV return values.
    pub(crate) fn supports_software_pixel_waves(&self) -> bool {
        !self.requires_unordered_access()
            && !self.program.force_early_depth_stencil
            && !self.sample_frequency()
            && !self.reads_inner_coverage()
            && self.program.subroutines.is_empty()
    }

    pub fn software_fragment_source(&self) -> Result<String, ShaderError> {
        self.software_fragment_source_with_arena(PixelBufferArena::Direct, 0)
    }

    pub(crate) fn software_fragment_source_with_arena(
        &self,
        buffer_arena: PixelBufferArena,
        coalesced_constants: u32,
    ) -> Result<String, ShaderError> {
        self.software_fragment_source_with_vertex(buffer_arena, coalesced_constants, None)
    }

    pub(crate) fn software_fragment_source_with_vertex(
        &self,
        buffer_arena: PixelBufferArena,
        coalesced_constants: u32,
        inline_vertex: Option<(&Shader, PixelBufferArena)>,
    ) -> Result<String, ShaderError> {
        if self.stage != Stage::Pixel {
            return Err(ShaderError::invalid(
                0,
                "software fragment lowering requires a pixel shader",
            ));
        }
        if self.uses_pixel_waves() && !self.supports_software_pixel_waves() {
            return Err(ShaderError::unsupported(
                0,
                "pixel wave requires native fragment execution",
            ));
        }
        Ok(wgsl::emit_software_fragment(
            self,
            buffer_arena,
            coalesced_constants,
            inline_vertex,
        ))
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn specialize_software_uav_arena(
        &self,
        source: &str,
        packed: &PackedUavs,
        producers: &[&Shader],
    ) -> String {
        wgsl::specialize_software_uav_arena(self, source, packed, producers)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn supports_software_inline_vertex(&self) -> bool {
        self.stage == Stage::Vertex && !self.uses_waves()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn software_vertex_source(&self, buffer_arena: PixelBufferArena) -> String {
        wgsl::emit_software_vertex(self, buffer_arena)
    }

    pub(crate) fn software_fragment_needs_quad(&self) -> bool {
        self.program.pixel_needs_quad || self.uses_pixel_waves()
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn requires_software_quad(&self, native_quads: bool) -> bool {
        ((self.program.pixel_quad_reads || self.uses_pixel_waves()) && !native_quads)
            || (!self.program.subroutines.is_empty() && self.software_fragment_needs_quad())
    }

    pub(crate) fn pulls_interpolation(&self) -> bool {
        self.program.pulled_inputs.iter().any(|&mask| mask != 0)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn pulled_input_mask(&self, slot: u32) -> u8 {
        self.program.pulled_inputs[slot as usize]
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn reads_centroid_position(&self) -> bool {
        self.software_inputs().any(|(input, read, modes)| {
            input.system_value == SystemValue::Position
                && modes
                    .into_iter()
                    .enumerate()
                    .any(|(lane, mode)| mode == 5 && read & (1 << lane) != 0)
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn software_fragment_needs_coverage(&self) -> bool {
        self.program.input_coverage
            || self.uses_pixel_waves()
            || self.program.input_inner_coverage
            || self
                .program
                .instructions
                .iter()
                .filter_map(tokens::Step::write)
                .any(|instruction| {
                    matches!(
                        instruction.operation,
                        tokens::Op::EvaluateInput(tokens::Evaluation::Centroid)
                    )
                })
            || self.software_inputs().any(|(_, read, modes)| {
                modes
                    .into_iter()
                    .enumerate()
                    .any(|(lane, mode)| read & (1 << lane) != 0 && matches!(mode, 3 | 5))
            })
    }

    pub(crate) fn from_captured_outputs(outputs: &[Input]) -> Result<Self, ShaderError> {
        use tokens::{Instruction, Modifier, Op, Program, Register, Source, Step};

        let mut program = Program::default();
        for output in outputs {
            let register = program
                .declared_outputs
                .get_mut(output.location as usize)
                .ok_or_else(|| ShaderError::invalid(0, "captured output register"))?;
            *register |= output.mask;
        }
        let mut inputs = Vec::new();
        for (slot, &mask) in program.declared_outputs.iter().enumerate() {
            if mask == 0 {
                continue;
            }
            let slot = slot as u32;
            inputs.push(Input {
                semantic: "REGISTER".into(),
                semantic_index: slot,
                location: slot,
                component_type: ComponentType::Uint,
                mask: 15,
                system_value: SystemValue::Arbitrary,
            });
            let source = Source {
                register: Register::Input(slot),
                swizzle: [0, 1, 2, 3],
                modifier: Modifier::Identity,
            };
            program.input_masks[slot as usize] = 15;
            program.input_read[slot as usize] = mask;
            program.written_outputs[slot as usize] = mask;
            program.instructions.push(Step::Write(Instruction {
                operation: Op::Mov,
                destination: Register::Output(slot),
                mask,
                sources: [source; 5],
                source_count: 1,
                saturate: false,
                texture_offset: None,
                feedback: None,
                min_lod: None,
            }));
        }
        Ok(Self {
            stage: Stage::Vertex,
            downlevel: None,
            input: inputs,
            output: outputs.to_vec(),
            program,
        })
    }

    pub(crate) fn empty_pixel() -> Self {
        Self {
            stage: Stage::Pixel,
            downlevel: None,
            input: Vec::new(),
            output: Vec::new(),
            program: tokens::Program::default(),
        }
    }

    pub fn outputs(&self) -> &[Input] {
        &self.output
    }

    fn target_components(&self) -> [Option<ComponentType>; 8] {
        let mut slots = [None; 8];
        for output in &self.output {
            if output.system_value == SystemValue::Target
                && self.program.declared_outputs[output.location as usize] != 0
            {
                slots[output.location as usize] = Some(output.component_type);
            }
        }
        slots
    }

    fn reads_system_value(&self, value: SystemValue) -> bool {
        self.input.iter().any(|input| {
            input.system_value == value
                && self.program.input_read[input.location as usize] & input.mask != 0
        })
    }
}

fn emit_pixel_storage_fallback(source: &mut String, pixel: &Shader) {
    if !pixel.program.storage_textures.is_empty() {
        source.push_str(PIXEL_STORAGE_FALLBACK);
        wgsl::emit_storage_textures(
            source,
            &pixel.program.storage_textures,
            &[None; UAV_SLOTS],
            &[None; UAV_SLOTS],
            [SAMPLED_RESOURCE_GROUP, PIXEL_STORAGE_TEXTURE_BASE],
        );
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn specialize_pixel_storage(
    source: &str,
    bindings: &[StorageTextureUse],
    formats: &[Option<StorageTextureFormat>; UAV_SLOTS],
    atomic_groups: &AtomicTexturePages,
    group: u32,
) -> String {
    let source = source
        .rsplit_once(PIXEL_STORAGE_FALLBACK)
        .map_or(source, |(source, _)| source);
    let mut source = source.to_owned();
    wgsl::emit_storage_textures(
        &mut source,
        bindings,
        formats,
        atomic_groups,
        [group, PIXEL_STORAGE_TEXTURE_BASE],
    );
    source
}

pub(crate) fn merge_graphics_uavs(
    uses: impl IntoIterator<Item = StorageUse>,
) -> Result<Vec<StorageUse>, ShaderError> {
    let mut slots = [None; UAV_SLOTS];
    for resource in uses {
        let slot = &mut slots[resource.slot as usize];
        if slot.is_some_and(|existing: StorageUse| existing.kind != resource.kind) {
            return Err(ShaderError::invalid(
                0,
                "conflicting graphics UAV declarations",
            ));
        }
        *slot = Some(resource);
    }
    Ok(slots.into_iter().flatten().collect())
}

pub(crate) fn merge_graphics_texture_uavs(
    uses: impl IntoIterator<Item = StorageTextureUse>,
    buffers: &[StorageUse],
) -> Result<Vec<StorageTextureUse>, ShaderError> {
    let mut slots = [None; UAV_SLOTS];
    for current in uses {
        if buffers.iter().any(|buffer| buffer.slot == current.slot) {
            return Err(ShaderError::invalid(
                0,
                "buffer and texture UAVs share one graphics slot",
            ));
        }
        let slot = &mut slots[current.slot as usize];
        if let Some(previous) = slot {
            let previous: &mut StorageTextureUse = previous;
            if previous.dimension != current.dimension || previous.component != current.component {
                return Err(ShaderError::invalid(
                    0,
                    "conflicting graphics texture UAV declarations",
                ));
            }
            previous.read |= current.read;
            previous.write |= current.write;
            previous.dimensions |= current.dimensions;
            previous.atomic_ops |= current.atomic_ops;
        } else {
            *slot = Some(current);
        }
    }
    Ok(slots.into_iter().flatten().collect())
}

pub(crate) fn merge_graphics_uav_counters(
    uses: impl IntoIterator<Item = CounterUse>,
) -> Result<Vec<CounterUse>, ShaderError> {
    let mut slots = [None; UAV_SLOTS];
    for current in uses {
        let slot = &mut slots[current.slot as usize];
        if let Some(previous) = slot {
            let previous: &mut CounterUse = previous;
            if previous.mode != current.mode {
                return Err(ShaderError::invalid(
                    0,
                    "conflicting graphics UAV counter declarations",
                ));
            }
            previous.increment = previous.increment.or(current.increment);
        } else {
            *slot = Some(current);
        }
    }
    Ok(slots.into_iter().flatten().collect())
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
    pixel_target_components: [Option<ComponentType>; 8],
    pixel_uavs: Vec<StorageUse>,
    pub(crate) buffer_uav_data_mask: u64,
    raster_buffer_srvs: [Vec<StorageUse>; 2],
    pixel_storage_textures: Vec<StorageTextureUse>,
    pixel_counter_mask: u64,
    writes_depth: bool,
    writes_coverage: bool,
    reads_coverage: bool,
    force_early_depth_stencil: bool,
    #[cfg(target_arch = "wasm32")]
    pulls_interpolation: bool,
    #[cfg(target_arch = "wasm32")]
    reads_primitive_id: bool,
}

impl Pipeline {
    pub fn link_captured_outputs(
        outputs: &[Input],
        pixel: Option<&Shader>,
    ) -> Result<Self, ShaderError> {
        let vertex = Shader::from_captured_outputs(outputs)?;
        match pixel {
            Some(pixel) => Self::link(&vertex, pixel),
            None => Self::link_without_pixel(&vertex),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn captured_interpolation_source(
        outputs: &[Input],
        pixel: &Shader,
        vertices: u32,
        stride: u32,
        uses_texture_load: bool,
    ) -> Result<String, ShaderError> {
        let vertex = Shader::from_captured_outputs(outputs)?;
        wgsl::emit_captured_interpolation(&vertex, pixel, vertices, stride, uses_texture_load)
    }

    pub fn link_without_pixel(vertex: &Shader) -> Result<Self, ShaderError> {
        Self::link(vertex, &Shader::empty_pixel())
    }

    pub fn link(vertex: &Shader, pixel: &Shader) -> Result<Self, ShaderError> {
        if vertex.stage != Stage::Vertex || pixel.stage != Stage::Pixel {
            return Err(ShaderError::invalid(0, "incorrect DXBC pipeline stages"));
        }
        let vertex_id = vertex.reads_system_value(SystemValue::VertexId);
        let instance_id = vertex.reads_system_value(SystemValue::InstanceId);
        let uses_texture_load = vertex.uses_texture_load() || pixel.uses_texture_load();
        if vertex.uses_waves() {
            return Err(ShaderError::unsupported(
                0,
                "vertex waves require a capture dispatch",
            ));
        }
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
        let graphics_uavs =
            merge_graphics_uavs([vertex, pixel].into_iter().flat_map(Shader::buffer_uavs))?;
        let graphics_textures = merge_graphics_texture_uavs(
            [vertex, pixel]
                .into_iter()
                .flat_map(Shader::texture_uavs)
                .copied(),
            &graphics_uavs,
        )?;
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
            #[cfg(target_arch = "wasm32")]
            pulls_interpolation: pixel.pulls_interpolation(),
            #[cfg(target_arch = "wasm32")]
            reads_primitive_id: pixel.reads_system_value(SystemValue::PrimitiveId),
            pixel_target_write_masks,
            pixel_target_components: pixel.target_components(),
            pixel_uavs: graphics_uavs,
            buffer_uav_data_mask: vertex.buffer_uav_data_mask() | pixel.buffer_uav_data_mask(),
            raster_buffer_srvs: [vertex, pixel].map(|shader| {
                shader
                    .program
                    .storage
                    .iter()
                    .copied()
                    .filter(|usage| usage.access == StorageAccess::ReadOnly)
                    .collect()
            }),
            pixel_storage_textures: graphics_textures,
            pixel_counter_mask: pixel
                .program
                .counters
                .iter()
                .filter(|counter| counter.increment.is_some())
                .fold(0, |mask, counter| mask | (1 << counter.slot)),
            writes_depth: pixel.program.depth_output.is_some(),
            writes_coverage: pixel.program.output_coverage,
            reads_coverage: pixel.program.input_coverage,
            force_early_depth_stencil: pixel.program.force_early_depth_stencil,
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

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn pulls_interpolation(&self) -> bool {
        self.pulls_interpolation
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn reads_primitive_id(&self) -> bool {
        self.reads_primitive_id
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

    pub fn pixel_target_components(&self) -> [Option<ComponentType>; 8] {
        self.pixel_target_components
    }

    pub fn pixel_uav_counter_mask(&self) -> u64 {
        self.pixel_counter_mask
    }

    pub fn pixel_storage_textures(&self) -> &[StorageTextureUse] {
        &self.pixel_storage_textures
    }

    pub(crate) fn raster_buffer_srvs(&self) -> &[Vec<StorageUse>; 2] {
        &self.raster_buffer_srvs
    }

    pub fn pixel_unordered_access(&self) -> &[StorageUse] {
        &self.pixel_uavs
    }

    pub fn forces_early_depth_stencil(&self) -> bool {
        self.force_early_depth_stencil
    }

    pub fn writes_depth(&self) -> bool {
        self.writes_depth
    }

    pub fn writes_coverage(&self) -> bool {
        self.writes_coverage
    }

    pub fn reads_coverage(&self) -> bool {
        self.reads_coverage
    }
}

#[cfg(test)]
mod extended_uav_tests {
    use super::*;
    use crate::direct3d11::test_dxbc::extended_uav_shader;

    #[test]
    fn vertex_capture_keeps_internal_buffers_outside_packed_guest_uavs() {
        let vertex = Shader::parse_with_bindings(
            &crate::direct3d11::test_dxbc::wide_atomic_vertex_shader(),
            ShaderStage::Vertex,
            BindingModel::Linked,
        )
        .unwrap();
        let program = vertex.vertex_capture().unwrap().program;
        let storage = program.storage_buffers();
        assert_eq!(storage.len(), UAV_SLOTS + 2);
        for (index, view) in storage.iter().enumerate() {
            assert!(storage[..index].iter().all(|other| {
                view.binding() != other.binding() && view.bounds_index() != other.bounds_index()
            }));
        }
        let (source, srvs) = wgsl::emit_vertex_capture(
            &vertex,
            storage[0],
            storage[1],
            Some(&PackedUavs {
                banks: [0; UAV_SLOTS],
                count: 1,
                tiled: 0,
                tiled_banks: 0,
            }),
        );
        assert!(srvs.is_empty());
        for body in [program.source(), &source] {
            let module = naga::front::wgsl::parse_str(body)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(body)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
        }
    }

    #[test]
    fn a_graphics_counter_uses_bounds_and_counter_storage_without_a_data_bank() {
        let producer = Shader::parse(
            &crate::direct3d11::test_dxbc::counted_vertex_shader(),
            ShaderStage::Vertex,
        )
        .unwrap();
        assert_eq!(producer.buffer_uav_data_mask(), 0);
        assert_eq!(producer.uav_write_mask(), 2);
        assert_eq!(producer.buffer_uavs().next().unwrap().slot, 1);
        let shader = Shader::empty_pixel();
        let source = shader
            .software_fragment_source_with_vertex(
                PixelBufferArena::Paged,
                0,
                Some((&producer, PixelBufferArena::Direct)),
            )
            .unwrap();
        let source = shader.specialize_software_uav_arena(
            &source,
            &PackedUavs {
                banks: [0; UAV_SLOTS],
                count: 0,
                tiled: 0,
                tiled_banks: 0,
            },
            &[&producer],
        );
        assert!(!source.contains("ps_uav_bank"));
        assert!(source.contains("var<uniform> cs_bounds"));
        assert!(source.contains("var<storage, read_write> cs_counters"));
        naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    }

    #[test]
    fn tiled_writable_banks_resolve_typed_atomic_words() {
        let shader = Shader::parse(
            &crate::direct3d11::test_dxbc::pixel_typed_buffer_atomic_shader(),
            ShaderStage::Pixel,
        )
        .unwrap();
        let source = shader
            .software_fragment_source_with_arena(PixelBufferArena::Paged, 0)
            .unwrap();
        let tiled = shader.buffer_uav_data_mask();
        let source = shader.specialize_software_uav_arena(
            &source,
            &PackedUavs {
                banks: [0; UAV_SLOTS],
                count: 2,
                tiled,
                tiled_banks: 2,
            },
            &[],
        );
        assert!(tiled != 0);
        assert!(source.contains("let logical = atomicLoad"));
        assert!(source.contains("switch physical.x"));
        assert!(source.contains("cs_atomic_add"));
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    }

    #[test]
    fn software_pixel_shading_selects_the_correct_writable_bank_by_slot() {
        let shader =
            Shader::parse(&extended_uav_shader(true, &[0, 63], 10), ShaderStage::Pixel).unwrap();
        let source = shader
            .software_fragment_source_with_arena(PixelBufferArena::Paged, 0)
            .unwrap();
        let mut banks = [0; UAV_SLOTS];
        banks[63] = 1;
        let source = shader.specialize_software_uav_arena(
            &source,
            &PackedUavs {
                banks,
                count: 2,
                tiled: 0,
                tiled_banks: 0,
            },
            &[],
        );
        let shader = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&shader)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        let slots = [0, 63].map(|slot| {
            let storage = StorageUse {
                slot,
                access: StorageAccess::ReadWrite,
                kind: StorageKind::Raw,
            };
            (
                format!("fn cs_store{}(", storage.binding()),
                storage.bounds_index(),
            )
        });
        for (index, (label, bounds)) in slots.into_iter().enumerate() {
            let (_, rest) = source.split_once(&label).unwrap();
            let body = rest.split_once("\n}\n").unwrap().0;
            assert!(source.contains(&format!("cs_bounds[{bounds}]")));
            assert!(source.contains(&format!(
                "@binding({}) var<storage, read_write> ps_uav_bank{index}",
                PIXEL_UAV_ARENA_BASE + index as u32
            )));
            assert!(body.contains(&format!("atomicStore(&ps_uav_bank{index}[")));
        }
    }
}
