use super::{
    AddressMode, Compare, Image, Rect, SignedRect,
    programmable::{Assembly, Blend, IndexWidth, Raster},
};
pub use crate::shaders::dxbc::{
    SAMPLED_RESOURCE_GROUP, SamplePair, SamplerUse, TEXTURE_LOAD_DEFAULTS_BINDING,
    TextureComponent, TextureDimension, TextureUse,
};
use crate::shaders::{ShaderStage, dxbc::ComponentType};
use std::{ops::Range, rc::Rc};

pub(crate) mod atlas;
mod buffer_target;
mod buffers;
mod color;
mod formats;
pub(crate) mod multisample;
pub use multisample::SamplePositions;
pub(crate) mod stages;
pub(crate) use formats::{TEXTURE_FORMATS, dxgi_format, gather_format, pixel_format};
mod vertex_format;
pub(crate) use buffer_target::buffer_clear_ranges;
pub use buffers::{BufferMemory, WeakBufferMemory};
pub(crate) use color::ColorFamily;
pub use vertex_format::PackedVertexFormat;
pub(crate) use vertex_format::{vertex_component_type, vertex_format_for_dxgi};

/// Physical shape for a long, narrow plane in a sampled atlas. Dense
/// planes use row-major offsets with a power-of-two pitch. Keeping both
/// axes near sqrt(area) avoids allocating a square of the longest edge
/// when two descriptors have opposite aspect ratios.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn folded_plane(width: u32, height: u32, limit: u32) -> Option<[u32; 2]> {
    let longest = width.max(height);
    if limit == 0
        || width.min(height) == 0
        || longest <= limit && (longest <= 1024 || longest / width.min(height) < 4)
    {
        return None;
    }
    let pixels = width.checked_mul(height)?;
    let bits = (u32::BITS - (pixels - 1).leading_zeros()).div_ceil(2);
    let pitch = 1 << bits.min(limit.ilog2());
    let rows = pixels.div_ceil(pitch);
    (rows <= limit).then_some([pitch, rows])
}

#[derive(Clone, Debug)]
pub enum BufferData {
    Host(Rc<[u8]>),
    Device(BufferMemory),
}

impl BufferData {
    pub fn size(&self) -> u32 {
        match self {
            Self::Host(bytes) => bytes.len() as u32,
            Self::Device(memory) => memory.size(),
        }
    }

    pub fn host(&self) -> Option<&Rc<[u8]>> {
        match self {
            Self::Host(bytes) => Some(bytes),
            Self::Device(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct VertexStream {
    pub slot: u32,
    pub data: BufferData,
    pub byte_offset: u32,
    pub stride: u32,
    pub per_instance: bool,
}

#[derive(Clone, Debug)]
pub struct IndexBuffer {
    pub data: BufferData,
    pub byte_offset: u32,
    pub format: IndexWidth,
}

#[derive(Clone, Debug)]
pub struct StorageView {
    pub buffer: BufferMemory,
    pub counter: Option<BufferMemory>,
    pub typed_format: Option<crate::graphics::TypedFormat>,
    pub components: ComponentMapping,
    pub offset: u32,
    pub size: u32,
}

#[derive(Clone, Copy)]
pub enum DispatchGroups<'a> {
    Direct([u32; 3]),
    Indirect {
        buffer: &'a BufferMemory,
        offset: u32,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct StorageTexture<'a> {
    pub images: &'a [Image],
    pub dimension: TextureDimension,
}

#[derive(Clone, Debug)]
pub struct StorageTextureView {
    pub images: Rc<[Image]>,
    pub dimension: TextureDimension,
}

impl StorageTextureView {
    pub fn as_storage_texture(&self) -> StorageTexture<'_> {
        StorageTexture {
            images: &self.images,
            dimension: self.dimension,
        }
    }
}

/// A rectangular transcode between one opaque feedback plane and a pitched
/// byte buffer. Offsets are in storage words for the map and bytes for R8.
#[derive(Clone, Copy)]
pub struct FeedbackTranscode<'a> {
    pub map: &'a BufferMemory,
    pub decoded: &'a BufferMemory,
    pub plane: FeedbackPlane,
    pub encode: bool,
}

/// The same plane is validated before submission and bound at execution.
#[derive(Clone, Copy)]
pub struct FeedbackPlane {
    pub map_word: u32,
    pub map_pitch: u32,
    pub map_origin: [u32; 2],
    pub byte_offset: u32,
    pub byte_pitch: u32,
    pub extent: [u32; 2],
    pub min_mip: bool,
}

impl FeedbackPlane {
    /// Include preceding rows within the plane so the shader can use map coordinates.
    pub fn byte_ranges(self) -> Option<[std::ops::Range<u32>; 2]> {
        let [x, y] = self.map_origin;
        let [w, h] = self.extent;
        if w == 0 || h == 0 || w > self.byte_pitch || x.checked_add(w)? > self.map_pitch {
            return None;
        }
        let count = (y.checked_add(h)? - 1)
            .checked_mul(self.map_pitch)?
            .checked_add(x + w)?;
        let words = if self.min_mip {
            count
        } else {
            count.div_ceil(32)
        };
        let map =
            self.map_word.checked_mul(4)?..self.map_word.checked_add(words)?.checked_mul(4)?;
        let end = self
            .byte_offset
            .checked_add((h - 1).checked_mul(self.byte_pitch)?)?
            .checked_add(w)?;
        Some([map, self.byte_offset..end])
    }
}

/// Parent records contain a 16-byte grid header and immutable payload.
/// Each live child receives its group ID and a byte offset into that payload.
pub struct MeshChildren<'a> {
    pub parents: &'a BufferMemory,
    pub stride: u32,
    pub parent_grid: &'a BufferMemory,
    pub first: u32,
    pub children: &'a BufferMemory,
    pub arguments: &'a BufferMemory,
}

/// Source rows and the interleaved vertex format for a mesh group.
/// The per-primitive values follow the per-vertex registers.
#[derive(Clone, Copy)]
pub struct MeshPrimitiveLayout {
    pub vertices: u32,
    pub primitives: u32,
    pub corners: u32,
    pub vertex_stride: u32,
    pub stride: u32,
    pub cull: bool,
}

pub struct Dispatch<'a> {
    pub shader: &'a Rc<crate::shaders::dxbc::ComputeShader>,
    pub predicate: Option<&'a Predicate>,
    pub groups: DispatchGroups<'a>,
    pub pipeline_statistics: &'a [BufferMemory],
    pub constants: &'a [Option<BufferMemory>],
    pub shader_resources: &'a [Option<StorageView>],
    pub unordered_access: &'a [Option<StorageView>],
    pub storage_textures: &'a [Option<StorageTexture<'a>>],
    pub textures: &'a [Option<TextureView>],
    pub samplers: &'a [Option<SamplerBinding>],
}

#[derive(Debug)]
pub struct StreamOutputLayout {
    pub slots: [Option<StreamOutputSlot>; 4],
    pub rasterized_stream: Option<u8>,
}

#[derive(Debug)]
pub struct StreamOutputSlot {
    pub stream: u8,
    pub stride: u32,
    pub components: Vec<[u32; 2]>,
}

pub(crate) const STREAM_OUTPUT_CURSOR_BYTES: u32 = 8;

#[derive(Clone, Debug)]
pub struct StreamOutputBuffer {
    pub memory: BufferMemory,
    pub cursor: BufferMemory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputTopology {
    Regular(Assembly),
    Adjacency(Adjacency),
    Patch(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Adjacency {
    LineList,
    LineStrip,
    TriangleList,
    TriangleStrip,
}

impl Adjacency {
    pub(crate) fn raster(self) -> Assembly {
        match self {
            Self::LineList | Self::LineStrip => Assembly::Lines,
            Self::TriangleList | Self::TriangleStrip => Assembly::Triangles,
        }
    }
}

impl InputTopology {
    pub(crate) fn strip(self) -> bool {
        matches!(
            self,
            Self::Regular(Assembly::LineStrip | Assembly::TriangleStrip)
                | Self::Adjacency(Adjacency::LineStrip | Adjacency::TriangleStrip)
        )
    }
}

#[cfg(target_arch = "wasm32")]
impl InputTopology {
    pub(crate) fn input_corners(self) -> u32 {
        match self {
            Self::Regular(Assembly::Points) => 1,
            Self::Regular(Assembly::Lines | Assembly::LineStrip) => 2,
            Self::Regular(Assembly::Triangles | Assembly::TriangleStrip) => 3,
            Self::Adjacency(Adjacency::LineList | Adjacency::LineStrip) => 4,
            Self::Adjacency(Adjacency::TriangleList | Adjacency::TriangleStrip) => 6,
            Self::Patch(corners) => u32::from(corners),
        }
    }

    pub(crate) fn assembly_units(self, vertices: u32, indexed: bool) -> u32 {
        if vertices < self.input_corners() {
            return 0;
        }
        if indexed {
            vertices
        } else if self == Self::Adjacency(Adjacency::TriangleStrip) {
            (vertices - 4) / 2
        } else if self.strip() {
            vertices - self.input_corners() + 1
        } else {
            vertices / self.input_corners()
        }
    }

    pub(crate) fn assembly_extra_primitives(self, indexed: bool) -> u32 {
        u32::from(indexed && self == Self::Adjacency(Adjacency::TriangleStrip))
    }

    pub(crate) fn needs_assembly(self, indexed: bool) -> bool {
        indexed || self.strip() || matches!(self, Self::Adjacency(_))
    }
}

#[derive(Clone, Debug)]
pub(crate) enum GeometryStage {
    Shader(Rc<crate::shaders::dxbc::GeometryShader>),
    Passthrough(Rc<[crate::shaders::dxbc::Input]>),
}

impl GeometryStage {
    pub(crate) fn stream_outputs(&self, stream: u8) -> Option<&[crate::shaders::dxbc::Input]> {
        match self {
            Self::Shader(shader) => shader
                .stream_topology(stream)
                .map(|_| shader.stream_outputs(stream)),
            Self::Passthrough(signature) if stream == 0 => Some(signature),
            Self::Passthrough(_) => None,
        }
    }

    pub(crate) fn shader(&self) -> Option<&Rc<crate::shaders::dxbc::GeometryShader>> {
        match self {
            Self::Shader(shader) => Some(shader),
            Self::Passthrough(_) => None,
        }
    }
}

#[derive(Debug)]
pub struct GeometryPipeline {
    pub(crate) stage: GeometryStage,
    pub(crate) capture: Rc<crate::shaders::dxbc::ComputeShader>,
    pub(crate) input_registers: u32,
    pub(crate) capture_registers: u32,
    pub(crate) inputs: Vec<VertexInput>,
    pub(crate) topology: InputTopology,
    pub(crate) stream_output: Option<Rc<StreamOutputLayout>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) demand: Option<DemandExpansion>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) capture_demand: Option<Rc<str>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) capture_samples: RasterSampledResources,
    #[cfg(target_arch = "wasm32")]
    pub(crate) capture_vertex_buffers: Vec<crate::shaders::dxbc::StorageUse>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) capture_vertex: Option<Rc<crate::shaders::dxbc::Shader>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) passthrough_raster: Option<Rc<Pipeline>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) resident: Option<ResidentRasterStages>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
pub(crate) struct DemandExpansion {
    pub(crate) pipeline: Rc<Pipeline>,
    pub(crate) vertices_per_item: u32,
    pub(crate) inputs_per_item: u32,
    pub(crate) input_overlap: u32,
    pub(crate) mesh_source: Option<Rc<str>>,
}

#[cfg(target_arch = "wasm32")]
impl DemandExpansion {
    pub(crate) fn new(
        raster: &Pipeline,
        source: String,
        vertices_per_item: u32,
        inputs_per_item: u32,
    ) -> Self {
        let mut pipeline = raster.clone();
        pipeline.source = Rc::from(source);
        pipeline.inputs.clear();
        pipeline.instance_steps = [0; 32];
        Self {
            pipeline: Rc::new(pipeline),
            vertices_per_item,
            inputs_per_item,
            input_overlap: 0,
            mesh_source: None,
        }
    }

    pub(crate) fn with_input_overlap(mut self, input_overlap: u32) -> Self {
        self.input_overlap = input_overlap;
        self
    }
}

impl GeometryPipeline {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn output_register_count(&self) -> u32 {
        self.stage
            .shader()
            .map_or(self.capture_registers, |shader| {
                shader.output_register_count()
            })
    }

    pub fn input_register_count(&self) -> u32 {
        self.input_registers
    }

    pub fn capture_register_count(&self) -> u32 {
        self.capture_registers
    }

    pub fn stream_output(&self) -> Option<&StreamOutputLayout> {
        self.stream_output.as_deref()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn rasterized_stream(&self) -> Option<u8> {
        self.stream_output()
            .map_or(Some(0), |output| output.rasterized_stream)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn producer_stream(&self) -> Option<u8> {
        self.rasterized_stream().or_else(|| {
            let stage = self.stage.shader()?;
            (0..4).find(|&stream| stage.stream_topology(stream).is_some())
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn raster_outputs(&self) -> &[crate::shaders::dxbc::Input] {
        self.rasterized_stream()
            .and_then(|stream| self.stage.stream_outputs(stream))
            .unwrap_or_default()
    }

    pub fn topology(&self) -> InputTopology {
        self.topology
    }
}
#[derive(Clone, Debug)]
pub struct StreamOutputQueryScope {
    pub memory: BufferMemory,
    pub stream: Option<u8>,
    pub overflow: bool,
}

#[derive(Clone, Copy)]
pub struct TextureBindings<'a> {
    pub textures: &'a [Option<TextureView>],
    pub samplers: &'a [Option<SamplerBinding>],
}

#[derive(Clone, Copy)]
pub struct GeometryDraw<'a> {
    pub pipeline: &'a GeometryPipeline,
    pub vertex_constants: &'a [Option<BufferMemory>],
    pub geometry_constants: &'a [Option<BufferMemory>],
    pub resources: TextureBindings<'a>,
    pub shader_resources: &'a [Option<StorageView>],
    pub stream_outputs: &'a [Option<StreamOutputBuffer>; 4],
    pub queries: &'a [StreamOutputQueryScope],
}

#[cfg(target_arch = "wasm32")]
impl GeometryDraw<'_> {
    pub(crate) fn captures_stream_output(&self) -> bool {
        self.pipeline.stream_output().is_some_and(|layout| {
            !self.queries.is_empty()
                || layout
                    .slots
                    .iter()
                    .zip(self.stream_outputs)
                    .any(|(slot, target)| slot.is_some() && target.is_some())
        })
    }
}

#[derive(Debug)]
pub struct TessellationPipeline {
    pub(crate) hull: Rc<crate::shaders::dxbc::HullShader>,
    pub(crate) domain: Rc<crate::shaders::dxbc::DomainShader>,
    pub(crate) capture: Rc<crate::shaders::dxbc::ComputeShader>,
    pub(crate) input_registers: u32,
    pub(crate) capture_registers: u32,
    pub(crate) inputs: Vec<VertexInput>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) demand: Option<DemandExpansion>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) resident: Option<ResidentRasterStages>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
pub(crate) struct ResidentRasterStages {
    pub(crate) vertex: Rc<crate::shaders::dxbc::Shader>,
    pub(crate) producer_samples: RasterSampledResources,
    pub(crate) raster_samples: RasterSampledResources,
}

#[cfg(target_arch = "wasm32")]
impl ResidentRasterStages {
    pub(crate) fn new<'a>(
        vertex: &Rc<crate::shaders::dxbc::Shader>,
        stages: impl IntoIterator<Item = crate::shaders::dxbc::SampledResources<'a>>,
        pixel: Option<&crate::shaders::dxbc::Shader>,
    ) -> Self {
        let mut producer_samples = RasterSampledResources::default();
        producer_samples.extend(vertex.sampled_resources());
        for stage in stages {
            producer_samples.extend(stage);
        }
        let mut raster_samples = producer_samples.clone();
        if let Some(pixel) = pixel {
            raster_samples.extend(pixel.sampled_resources());
        }
        Self {
            vertex: vertex.clone(),
            producer_samples,
            raster_samples,
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug, Default)]
pub(crate) struct RasterSampledResources {
    textures: Vec<crate::shaders::dxbc::TextureUse>,
    samplers: Vec<crate::shaders::dxbc::SamplerUse>,
    pairs: Vec<crate::shaders::dxbc::SamplePair>,
    uses_texture_load: bool,
}

#[cfg(target_arch = "wasm32")]
impl<'a> FromIterator<crate::shaders::dxbc::SampledResources<'a>> for RasterSampledResources {
    fn from_iter<I: IntoIterator<Item = crate::shaders::dxbc::SampledResources<'a>>>(
        stages: I,
    ) -> Self {
        let mut samples = Self::default();
        for stage in stages {
            samples.extend(stage);
        }
        samples
    }
}

#[cfg(target_arch = "wasm32")]
impl RasterSampledResources {
    pub(crate) fn extend(&mut self, resources: crate::shaders::dxbc::SampledResources<'_>) {
        self.textures.extend_from_slice(resources.textures);
        self.samplers.extend_from_slice(resources.samplers);
        self.pairs.extend_from_slice(resources.pairs);
        self.uses_texture_load |= resources.uses_texture_load;
    }

    pub(crate) fn resources(&self) -> crate::shaders::dxbc::SampledResources<'_> {
        crate::shaders::dxbc::SampledResources {
            textures: &self.textures,
            samplers: &self.samplers,
            pairs: &self.pairs,
            uses_texture_load: self.uses_texture_load,
        }
    }
}

impl TessellationPipeline {
    pub fn input_register_count(&self) -> u32 {
        self.input_registers
    }

    pub fn capture_register_count(&self) -> u32 {
        self.capture_registers
    }
}

#[derive(Clone, Copy)]
pub struct TessellationDraw<'a> {
    pub pipeline: &'a Rc<TessellationPipeline>,
    pub vertex_constants: &'a [Option<BufferMemory>],
    pub hull_constants: &'a [Option<BufferMemory>],
    pub domain_constants: &'a [Option<BufferMemory>],
    pub hull_resources: TextureBindings<'a>,
    pub domain_resources: TextureBindings<'a>,
    pub hull_buffers: &'a [Option<StorageView>],
    pub domain_buffers: &'a [Option<StorageView>],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VertexFormat {
    Float1,
    Float2,
    Float3,
    Float4,
    Uint1,
    Uint2,
    Uint3,
    Uint4,
    Sint1,
    Sint2,
    Sint3,
    Sint4,
    Unorm8x4,
    Uint8x4,
    Sint16x2,
    Sint16x4,
    Snorm16x2,
    Snorm16x4,
    Packed(PackedVertexFormat),
}

impl VertexFormat {
    pub const fn components(self) -> u32 {
        match self {
            Self::Packed(format) => format.components(),
            Self::Float1 | Self::Uint1 | Self::Sint1 => 1,
            Self::Float2 | Self::Uint2 | Self::Sint2 | Self::Sint16x2 | Self::Snorm16x2 => 2,
            Self::Float3 | Self::Uint3 | Self::Sint3 => 3,
            Self::Float4
            | Self::Uint4
            | Self::Sint4
            | Self::Unorm8x4
            | Self::Uint8x4
            | Self::Sint16x4
            | Self::Snorm16x4 => 4,
        }
    }

    pub const fn bytes(self) -> u32 {
        match self {
            Self::Packed(format) => format.bytes(),
            Self::Unorm8x4 | Self::Uint8x4 => 4,
            Self::Sint16x2 | Self::Sint16x4 | Self::Snorm16x2 | Self::Snorm16x4 => {
                self.components() * 2
            }
            _ => self.components() * 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VertexAttribute {
    pub location: u32,
    pub offset: u32,
    pub format: VertexFormat,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VertexInput {
    pub slot: u32,
    pub attributes: Vec<VertexAttribute>,
    pub per_instance: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConstantBuffer {
    pub stage: ShaderStage,
    pub slot: u32,
    pub registers: u32,
}

impl ConstantBuffer {
    pub const fn binding(self) -> u32 {
        match self.stage {
            ShaderStage::Vertex => self.slot,
            ShaderStage::Pixel => 14 + self.slot,
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug)]
pub(crate) struct SoftwareStages {
    pub mesh: Option<crate::shaders::dxbc::ResidentMesh>,
    pub vertex: SoftwareVertex,
    pub pixel: Option<Rc<crate::shaders::dxbc::Shader>>,
    pub clips_or_culls: bool,
    selects_viewport: bool,
    selects_target_layer: bool,
}

#[cfg(target_arch = "wasm32")]
impl SoftwareStages {
    pub(crate) fn new(
        vertex: SoftwareVertex,
        pixel: Option<Rc<crate::shaders::dxbc::Shader>>,
    ) -> Self {
        use crate::shaders::dxbc::SystemValue;

        let mut selects_viewport = false;
        let mut selects_target_layer = false;
        let mut clips_or_culls = false;
        for output in vertex.outputs() {
            selects_viewport |= output.system_value == SystemValue::ViewportArrayIndex;
            selects_target_layer |= output.system_value == SystemValue::RenderTargetArrayIndex;
            clips_or_culls |= output.system_value.is_clip_or_cull();
        }
        Self {
            mesh: None,
            vertex,
            pixel,
            clips_or_culls,
            selects_viewport,
            selects_target_layer,
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug)]
pub(crate) enum SoftwareVertex {
    Guest(Rc<crate::shaders::dxbc::Shader>),
    Captured {
        outputs: Rc<[crate::shaders::dxbc::Input]>,
        registers: u32,
    },
}

#[cfg(target_arch = "wasm32")]
impl SoftwareVertex {
    pub(crate) fn outputs(&self) -> &[crate::shaders::dxbc::Input] {
        match self {
            Self::Guest(shader) => shader.outputs(),
            Self::Captured { outputs, .. } => outputs,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pipeline {
    pub(crate) source: Rc<str>,
    /// Active streams in ascending guest slot order.
    pub(crate) inputs: Vec<VertexInput>,
    pub(crate) instance_steps: [u32; 32],
    pub(crate) constants: Vec<ConstantBuffer>,
    pub(crate) textures: Vec<TextureUse>,
    pub(crate) samplers: Vec<SamplerUse>,
    pub(crate) sample_pairs: Vec<SamplePair>,
    pub(crate) uses_texture_load: bool,
    pub(crate) pixel_target_mask: u8,
    pub(crate) pixel_target_write_masks: [u8; 8],
    pub(crate) pixel_target_components: [Option<ComponentType>; 8],
    pub(crate) pixel_uavs: Vec<crate::shaders::dxbc::StorageUse>,
    pub(crate) buffer_uav_data_mask: u64,
    pub(crate) buffer_srvs: [Vec<crate::shaders::dxbc::StorageUse>; 2],
    pub(crate) pixel_storage_textures: Vec<crate::shaders::dxbc::StorageTextureUse>,
    pub(crate) pixel_counter_mask: u64,
    pub(crate) graphics_counters: Vec<crate::shaders::dxbc::CounterUse>,
    pub(crate) writes_depth: bool,
    pub(crate) writes_coverage: bool,
    pub(crate) reads_coverage: bool,
    pub(crate) force_early_depth_stencil: bool,
    #[cfg(target_arch = "wasm32")]
    pub(crate) pulls_interpolation: bool,
    #[cfg(target_arch = "wasm32")]
    pub(crate) reads_primitive_id: bool,
    pub(crate) topology: Assembly,
    /// Interpret the index format's all-ones value as a primitive restart.
    pub(crate) index_cut: bool,
    pub(crate) varying_count: u32,
    pub(crate) draw_ids: [bool; 2],
    #[cfg(target_arch = "wasm32")]
    pub(crate) software: Option<SoftwareStages>,
}

impl Pipeline {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn clips_or_culls(&self) -> bool {
        self.software
            .as_ref()
            .is_some_and(|stages| stages.clips_or_culls)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn selects_viewport(&self) -> bool {
        self.software
            .as_ref()
            .is_some_and(|stages| stages.selects_viewport)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn selects_target_layer(&self) -> bool {
        self.software
            .as_ref()
            .is_some_and(|stages| stages.selects_target_layer)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn requires_serial_pixel_fences(&self) -> bool {
        self.software
            .as_ref()
            .and_then(|stages| stages.pixel.as_ref())
            .is_some_and(|pixel| pixel.requires_serial_pixel_fences())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn reads_inner_coverage(&self) -> bool {
        self.software
            .as_ref()
            .and_then(|stages| stages.pixel.as_ref())
            .is_some_and(|pixel| pixel.reads_inner_coverage())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn writes_stencil_ref(&self) -> bool {
        self.software
            .as_ref()
            .and_then(|stages| stages.pixel.as_ref())
            .is_some_and(|pixel| pixel.writes_stencil_ref())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn rasterizer_ordered_uavs(&self) -> u64 {
        self.software
            .as_ref()
            .and_then(|stages| stages.pixel.as_ref())
            .map_or(0, |pixel| pixel.rasterizer_ordered_uavs())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn requires_software_quad(&self, native_quads: bool) -> bool {
        self.software.as_ref().is_some_and(|stages| {
            matches!(&stages.vertex, SoftwareVertex::Guest(v) if v.uses_waves())
                || stages
                    .pixel
                    .as_ref()
                    .is_some_and(|shader| shader.requires_software_quad(native_quads))
        })
    }

    pub(crate) fn from_dxbc(
        program: &crate::shaders::dxbc::Pipeline,
        inputs: Vec<VertexInput>,
        topology: Assembly,
    ) -> Self {
        Self {
            source: Rc::from(program.source()),
            inputs,
            index_cut: true,
            instance_steps: [1; 32],
            topology,
            varying_count: program.varying_count(),
            draw_ids: [program.uses_vertex_id(), program.uses_instance_id()],
            #[cfg(target_arch = "wasm32")]
            software: None,
            textures: program.textures().to_vec(),
            samplers: program.samplers().to_vec(),
            sample_pairs: program.sample_pairs().to_vec(),
            uses_texture_load: program.uses_texture_load(),
            pixel_target_mask: program.pixel_target_mask(),
            pixel_target_write_masks: program.pixel_target_write_masks(),
            pixel_target_components: program.pixel_target_components(),
            pixel_uavs: program.pixel_unordered_access().to_vec(),
            buffer_uav_data_mask: program.buffer_uav_data_mask,
            buffer_srvs: program.raster_buffer_srvs().clone(),
            pixel_storage_textures: program.pixel_storage_textures().to_vec(),
            pixel_counter_mask: program.pixel_uav_counter_mask(),
            graphics_counters: Vec::new(),
            writes_depth: program.writes_depth(),
            writes_coverage: program.writes_coverage(),
            reads_coverage: program.reads_coverage(),
            force_early_depth_stencil: program.forces_early_depth_stencil(),
            #[cfg(target_arch = "wasm32")]
            pulls_interpolation: program.pulls_interpolation(),
            #[cfg(target_arch = "wasm32")]
            reads_primitive_id: program.reads_primitive_id(),
            constants: program
                .constant_buffers()
                .iter()
                .map(|buffer| ConstantBuffer {
                    stage: buffer.stage,
                    slot: buffer.slot,
                    registers: buffer.registers,
                })
                .collect(),
        }
    }

    pub(crate) fn stream_output_only() -> Self {
        Self {
            source: Rc::from(""),
            inputs: Vec::new(),
            topology: Assembly::Points,
            index_cut: true,
            instance_steps: [1; 32],
            varying_count: 0,
            draw_ids: [false; 2],
            #[cfg(target_arch = "wasm32")]
            software: None,
            textures: Vec::new(),
            samplers: Vec::new(),
            sample_pairs: Vec::new(),
            uses_texture_load: false,
            pixel_target_mask: 0,
            pixel_target_write_masks: [0; 8],
            pixel_target_components: [None; 8],
            pixel_uavs: Vec::new(),
            buffer_uav_data_mask: 0,
            buffer_srvs: Default::default(),
            pixel_storage_textures: Vec::new(),
            pixel_counter_mask: 0,
            graphics_counters: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            pulls_interpolation: false,
            #[cfg(target_arch = "wasm32")]
            reads_primitive_id: false,
            writes_depth: false,
            writes_coverage: false,
            reads_coverage: false,
            force_early_depth_stencil: false,
            constants: Vec::new(),
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn inputs(&self) -> &[VertexInput] {
        &self.inputs
    }

    pub fn instance_step_rate(&self, slot: u32) -> Option<u32> {
        self.instance_steps.get(slot as usize).copied()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn has_stepped_instances(&self) -> bool {
        self.inputs
            .iter()
            .any(|input| input.per_instance && self.instance_steps[input.slot as usize] != 1)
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

    pub fn uses_texture_load(&self) -> bool {
        self.uses_texture_load
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn uses_texture_metadata(&self) -> bool {
        self.uses_texture_load || !self.textures.is_empty()
    }

    pub fn pixel_target_mask(&self) -> u8 {
        self.pixel_target_mask
    }

    pub fn pixel_target_write_masks(&self) -> [u8; 8] {
        self.pixel_target_write_masks
    }

    pub fn pixel_target_components(&self) -> [Option<ComponentType>; 8] {
        self.pixel_target_components
    }

    pub fn forces_early_depth_stencil(&self) -> bool {
        self.force_early_depth_stencil
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn buffer_uavs_with_data(
        &self,
    ) -> impl Iterator<Item = crate::shaders::dxbc::StorageUse> + '_ {
        self.pixel_uavs
            .iter()
            .copied()
            .filter(|usage| self.buffer_uav_data_mask & (1 << usage.slot) != 0)
    }

    pub fn pixel_uav_counter_mask(&self) -> u64 {
        self.pixel_counter_mask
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

    pub fn topology(&self) -> Assembly {
        self.topology
    }

    pub fn varying_count(&self) -> u32 {
        self.varying_count
    }

    pub fn uses_vertex_id(&self) -> bool {
        self.draw_ids[0]
    }

    pub fn uses_instance_id(&self) -> bool {
        self.draw_ids[1]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub near: f32,
    pub far: f32,
}

impl Viewport {
    pub(crate) fn bits(self) -> [u32; 6] {
        [self.x, self.y, self.width, self.height, self.near, self.far].map(f32::to_bits)
    }
}

pub const RASTER_REGION_SLOTS: usize = 16;

#[derive(Clone, Copy, Default)]
pub struct RasterRegions<'a> {
    viewports: &'a [Viewport],
    scissors: Option<&'a [SignedRect]>,
    pub(crate) positions: Option<&'a SamplePositions>,
}

impl<'a> RasterRegions<'a> {
    pub(crate) fn new(viewports: &'a [Viewport], scissors: Option<&'a [SignedRect]>) -> Self {
        Self {
            viewports,
            scissors,
            positions: None,
        }
    }

    pub fn sample_positions(self) -> Option<&'a SamplePositions> {
        self.positions
    }

    pub fn viewport_count(self) -> usize {
        self.viewports.len()
    }

    pub fn select(self, index: u32) -> Option<(Viewport, Option<Rect>)> {
        let slot = if index < RASTER_REGION_SLOTS as u32 {
            index as usize
        } else {
            0
        };
        Some((*self.viewports.get(slot)?, self.scissor(slot)))
    }

    pub(crate) fn scissor(self, slot: usize) -> Option<Rect> {
        self.scissors.map(|scissors| {
            let rect = scissors
                .get(slot)
                .copied()
                .unwrap_or(SignedRect::new(0, 0, 0, 0));
            Rect {
                left: rect.left.max(0) as u32,
                top: rect.top.max(0) as u32,
                right: rect.right.max(0) as u32,
                bottom: rect.bottom.max(0) as u32,
            }
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct TextureSupport {
    pub texture_1d: bool,
    pub texture_2d: bool,
    pub texture_3d: bool,
    pub texture_cube: bool,
    pub shader_load: bool,
    pub typed_uav_store: bool,
    pub typed_uav_load: bool,
    pub typed_uav_atomics: bool,
    pub shader_sample: bool,
    pub mip: bool,
    pub mip_autogen: bool,
    pub render_target: bool,
    pub blendable: bool,
    pub depth_stencil: bool,
    pub sample_count_two: bool,
    pub sample_count_four: bool,
    pub sample_count_eight: bool,
    pub sample_count_sixteen: bool,
    pub multisample_resolve: bool,
    pub multisample_load: bool,
    pub cpu_lockable: bool,
    pub display: bool,
}

impl TextureSupport {
    pub(crate) fn multisampled(&self) -> bool {
        self.sample_count_two
            || self.sample_count_four
            || self.sample_count_eight
            || self.sample_count_sixteen
    }

    pub(crate) fn supports_attachment_count(&self, samples: u32) -> bool {
        match samples {
            1 => true,
            2 => self.sample_count_two,
            4 => self.sample_count_four,
            8 => self.sample_count_eight,
            16 => self.sample_count_sixteen,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RasterCapabilities {
    pub conservative_rasterization_tier: u32,
    pub rasterizer_ordered_views: bool,
    pub ps_specified_stencil_ref: bool,
    pub vp_and_rt_array_index_from_any_shader: bool,
    pub typed_uav_load_additional_formats: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextureAspect {
    #[default]
    Color,
    Depth,
    Stencil,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveMode {
    Decompress,
    Min,
    Max,
    Average,
}

/// A destination offset names the first pixel of an unscaled source rectangle.
#[derive(Clone, Copy, Debug)]
pub struct ResolveRegion<'a> {
    pub source: &'a Image,
    pub dest: &'a Image,
    pub region: Rect,
    pub origin: [u32; 2],
    pub mode: ResolveMode,
    pub aspect: TextureAspect,
}

impl ResolveRegion<'_> {
    /// Validate before recording work and at entry to a standalone renderer.
    pub fn extent(self) -> Option<[u32; 2]> {
        let Self {
            source,
            dest,
            region,
            origin,
            mode,
            aspect,
        } = self;
        let width = region.right.checked_sub(region.left)?;
        let height = region.bottom.checked_sub(region.top)?;
        let format = source.format();
        if width == 0
            || height == 0
            || region.right > source.width()
            || region.bottom > source.height()
            || origin[0].checked_add(width)? > dest.width()
            || origin[1].checked_add(height)? > dest.height()
            || format != dest.format()
            || format.is_depth() == (aspect == TextureAspect::Color)
            || aspect == TextureAspect::Stencil && !format.has_stencil()
        {
            return None;
        }
        if mode == ResolveMode::Decompress {
            if source.sample_count() != dest.sample_count()
                || source.id() == dest.id() && origin != [region.left, region.top]
            {
                return None;
            }
        } else if source.sample_count() == 1
            || dest.sample_count() != 1
            || mode == ResolveMode::Average
                && (aspect == TextureAspect::Stencil
                    || matches!(format, super::PixelFormat::Typed(f) if f.is_integer()))
        {
            return None;
        }
        Some([width, height])
    }
}

/// Four three-bit selectors choose RGBA, zero, or one. Bit 12 prevents
/// uninitialized descriptors from silently selecting red in all channels.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ComponentMapping(u16);

impl ComponentMapping {
    pub fn new(bits: u32) -> Option<Self> {
        (bits >> 12 == 1 && (0..4).all(|i| (bits >> (3 * i)) & 7 <= 5)).then_some(Self(bits as u16))
    }

    pub fn bits(self) -> u16 {
        self.0
    }
}

impl Default for ComponentMapping {
    fn default() -> Self {
        Self(0x1688)
    }
}

#[derive(Clone, Debug)]
pub struct TextureView {
    /// Origin in the full resource, for sampler feedback writes.
    pub first_mip: u32,
    pub first_layer: u32,
    pub components: ComponentMapping,
    pub levels: Rc<[Image]>,
    /// Indexed arrays with mixed mip counts store one count per layer and
    /// omit missing planes in mip-major order. Indexed 3D views store each
    /// volume's mip-major chain consecutively. Only its last base Z slice
    /// carries the mip count, so each nonzero byte ends one volume.
    pub layer_mips: Option<Rc<[u8]>>,
    pub aspect: TextureAspect,
    pub dimension: TextureDimension,
    pub depth_or_array_layers: u32,
    pub srgb: bool,
    pub resource_min_lod: f32,
    pub sample_pattern: SamplePattern,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    Point,
    Linear,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u32)]
pub enum SamplerReduction {
    #[default]
    Weighted,
    Minimum,
    Maximum,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerDesc {
    pub min: Filter,
    pub mag: Filter,
    pub mip: Filter,
    pub u: AddressMode,
    pub v: AddressMode,
    pub w: AddressMode,
    pub lod_min: f32,
    pub lod_max: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerBinding {
    desc: SamplerDesc,
    max_anisotropy: Option<u8>,
    lod_bias: f32,
    mirror_once: [bool; 3],
    border_color: [f32; 4],
    comparison: Option<Compare>,
    reduction: SamplerReduction,
}

impl SamplerBinding {
    pub fn anisotropic(desc: SamplerDesc, max_anisotropy: u32) -> Option<Self> {
        (matches!(max_anisotropy, 1..=16) && [desc.min, desc.mag, desc.mip] == [Filter::Linear; 3])
            .then_some(Self {
                desc,
                max_anisotropy: Some(max_anisotropy as u8),
                lod_bias: 0.,
                mirror_once: [false; 3],
                border_color: [0.; 4],
                comparison: None,
                reduction: Default::default(),
            })
    }

    pub fn with_lod_bias(mut self, lod_bias: f32) -> Option<Self> {
        if !(-16. ..=15.99).contains(&lod_bias) {
            return None;
        }
        self.lod_bias = if lod_bias == 0. { 0. } else { lod_bias };
        Some(self)
    }

    pub fn with_mirror_once(mut self, axes: [bool; 3]) -> Self {
        self.mirror_once = axes;
        self
    }

    pub fn mirror_once(self) -> [bool; 3] {
        self.mirror_once
    }

    pub fn with_border_color(mut self, color: [f32; 4]) -> Option<Self> {
        let desc = self.desc();
        if [desc.u, desc.v, desc.w].contains(&AddressMode::Border) {
            if color.iter().any(|value| !value.is_finite()) {
                return None;
            }
            self.border_color = color.map(|value| if value == 0. { 0. } else { value });
        } else {
            self.border_color = [0.; 4];
        }
        Some(self)
    }

    pub fn border_color(self) -> [f32; 4] {
        self.border_color
    }

    pub fn with_comparison(mut self, comparison: Option<Compare>) -> Self {
        self.comparison = comparison;
        self
    }

    pub fn comparison(self) -> Option<Compare> {
        self.comparison
    }

    pub fn with_reduction(mut self, reduction: SamplerReduction) -> Self {
        self.reduction = reduction;
        self
    }

    pub fn reduction(self) -> SamplerReduction {
        self.reduction
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn native_sampler(mut self) -> Self {
        self.lod_bias = 0.;
        self.desc = self.desc();
        self.mirror_once = [false; 3];
        self.border_color = [0.; 4];
        self.reduction = SamplerReduction::Weighted;
        for address in [&mut self.desc.u, &mut self.desc.v, &mut self.desc.w] {
            if *address == AddressMode::Border {
                *address = AddressMode::Clamp;
            }
        }
        self
    }

    pub fn lod_bias(self) -> f32 {
        self.lod_bias
    }

    pub fn desc(self) -> SamplerDesc {
        let mut desc = self.desc;
        for (address, enabled) in [&mut desc.u, &mut desc.v, &mut desc.w]
            .into_iter()
            .zip(self.mirror_once)
        {
            if enabled {
                *address = AddressMode::Clamp;
            }
        }
        desc
    }

    /// Address and filter bits consumed by the addressed sampling helpers.
    /// Static shader specialization and GPU-indexed records share this layout.
    pub(crate) fn addressed_modes(self) -> u32 {
        let desc = self.desc();
        let mut modes = 0;
        for (axis, address) in [desc.u, desc.v, desc.w].into_iter().enumerate() {
            let value = if self.mirror_once[axis] {
                5
            } else {
                address as u32 + 1
            };
            modes |= value << (axis * 3);
        }
        for (filter, mode) in [desc.min, desc.mag, desc.mip].into_iter().enumerate() {
            modes |= u32::from(mode == Filter::Linear) << (filter + 9);
        }
        modes
            | (u32::from(self.max_anisotropy.unwrap_or(1)) << 12)
            | ((self.reduction as u32) << 17)
    }

    pub fn max_anisotropy(self) -> Option<u8> {
        self.max_anisotropy
    }
}

impl From<SamplerDesc> for SamplerBinding {
    fn from(desc: SamplerDesc) -> Self {
        Self {
            desc,
            max_anisotropy: None,
            lod_bias: 0.,
            mirror_once: [false; 3],
            border_color: [0.; 4],
            comparison: None,
            reduction: Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorOutput {
    pub blend: Option<[Blend; 2]>,
    pub write_mask: u8,
}

impl ColorOutput {
    pub(crate) fn uses_second_source(self) -> bool {
        self.blend
            .is_some_and(|factors| factors.into_iter().any(Blend::uses_second_source))
    }
}

impl Default for ColorOutput {
    fn default() -> Self {
        Self {
            blend: None,
            write_mask: 0xf,
        }
    }
}

pub const COLOR_TARGET_SLOTS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineRasterization {
    Aliased,
    Antialiased,
    Quadrilateral,
}

#[derive(Clone)]
pub struct Predicate {
    pub(crate) scope: BufferMemory,
    pub(crate) value: bool,
    pub(crate) result: super::GpuPredicate,
}

impl Predicate {
    pub fn gpu_scope(&self) -> (&BufferMemory, bool) {
        (&self.scope, self.value)
    }

    pub(crate) fn inverted(&self) -> Self {
        Self {
            value: !self.value,
            ..self.clone()
        }
    }

    pub(crate) fn when_known(
        &self,
        run: impl FnOnce() -> Result<(), super::RenderError>,
    ) -> Result<(), super::RenderError> {
        if self
            .read_passes()
            .ok_or(super::RenderError::Unsupported)??
        {
            run()
        } else {
            Ok(())
        }
    }

    pub fn known_passes(&self) -> Option<Result<bool, super::RenderError>> {
        self.result
            .peek()
            .map(|result| result.map(|value| value != self.value))
    }

    pub(crate) fn read_passes(&self) -> Option<Result<bool, super::RenderError>> {
        self.result.request_read();
        self.known_passes()
    }
}

pub enum TextureMutation<'a> {
    ClearColor(&'a Image, [f32; 4], &'a [super::Rect]),
    ClearDepthStencil(&'a Image, Option<f32>, Option<u8>, &'a [super::Rect]),
    Copy {
        source: &'a Image,
        region: super::Rect,
        dest: &'a Image,
        origin: [u32; 2],
    },
    GenerateMip {
        source: &'a Image,
        adjacent: Option<(&'a Image, f32)>,
        dest: &'a Image,
    },
    Resolve {
        source: &'a Image,
        dest: &'a Image,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DepthReadOnly(u32);

impl DepthReadOnly {
    pub const DEPTH: Self = Self(1);
    pub const STENCIL: Self = Self(2);

    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !3 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, aspect: TextureAspect) -> bool {
        let bit = match aspect {
            TextureAspect::Depth => Self::DEPTH.0,
            TextureAspect::Stencil => Self::STENCIL.0,
            TextureAspect::Color => 0,
        };
        self.0 & bit != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Sampling {
    pub count: u32,
    pub pattern: SamplePattern,
}

impl Sampling {
    pub const SINGLE: Self = Self {
        count: 1,
        pattern: SamplePattern::Default,
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum SamplePattern {
    #[default]
    Default = 0,
    Center = 0xffff_fffe,
    Standard = 0xffff_ffff,
}

impl SamplePattern {
    pub const fn from_quality(quality: u32) -> Option<Self> {
        Some(match quality {
            0 => Self::Default,
            0xffff_fffe => Self::Center,
            0xffff_ffff => Self::Standard,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct RenderLayers<'a> {
    targets: [Option<&'a [Image]>; COLOR_TARGET_SLOTS],
    depth: Option<&'a [Image]>,
}

pub struct LayerAttachments<'a> {
    pub targets: [Option<&'a Image>; COLOR_TARGET_SLOTS],
    pub depth: Option<&'a Image>,
}

impl<'a> RenderLayers<'a> {
    pub(crate) fn new(
        targets: [Option<&'a [Image]>; COLOR_TARGET_SLOTS],
        depth: Option<&'a [Image]>,
    ) -> Self {
        Self { targets, depth }
    }

    pub fn layer_count(self) -> u32 {
        self.targets
            .into_iter()
            .flatten()
            .next()
            .or(self.depth)
            .map_or(0, |layers| layers.len() as u32)
    }

    pub fn select(self, index: u32) -> LayerAttachments<'a> {
        let index = if index == 0 || index < self.layer_count() {
            index as usize
        } else {
            0
        };
        let select = |layers: Option<&'a [Image]>| layers.and_then(|layers| layers.get(index));
        LayerAttachments {
            targets: self.targets.map(select),
            depth: select(self.depth),
        }
    }
}

pub struct BufferColorTarget {
    pub buffer: BufferMemory,
    pub offset: u32,
}

pub struct Draw<'a> {
    pub predicate: Option<&'a Predicate>,
    pub targets: [Option<&'a Image>; COLOR_TARGET_SLOTS],
    pub buffer_targets: [Option<&'a BufferColorTarget>; COLOR_TARGET_SLOTS],
    pub depth: Option<&'a Image>,
    pub render_layers: RenderLayers<'a>,
    pub depth_read_only: DepthReadOnly,
    pub sample_pattern: SamplePattern,
    pub pipeline: &'a Rc<Pipeline>,
    pub geometry: Option<GeometryDraw<'a>>,
    pub occlusion_counts: &'a [BufferMemory],
    pub pipeline_statistics: &'a [BufferMemory],
    pub raster_enabled: bool,
    pub tessellation: Option<TessellationDraw<'a>>,
    /// Slots are indexed by the guest binding slot, including unbound slots.
    pub streams: &'a [Option<VertexStream>],
    pub constants: [&'a [Option<BufferData>]; 2],
    pub textures: [&'a [Option<TextureView>]; 2],
    pub pixel_uavs: &'a [Option<StorageView>],
    pub buffer_srvs: [&'a [Option<StorageView>]; 2],
    pub pixel_storage_textures: &'a [Option<StorageTextureView>],
    pub samplers: [&'a [Option<SamplerBinding>]; 2],
    pub indices: Option<&'a IndexBuffer>,
    pub range: Range<u32>,
    pub base_vertex: i32,
    pub instances: Range<u32>,
    pub viewport: Viewport,
    pub raster_regions: RasterRegions<'a>,
    pub raster: Raster,
    pub color_outputs: [ColorOutput; COLOR_TARGET_SLOTS],
    pub alpha_to_coverage: bool,
    pub depth_bias_slope: f32,
    pub depth_bias_clamp: f32,
    pub depth_clip_enable: bool,
    pub front_counter_clockwise: bool,
    pub line_rasterization: LineRasterization,
    pub stencil_reference: u32,
    pub blend_constant: [f32; 4],
    pub scissor: Option<Rect>,
}

impl<'a> Draw<'a> {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn uses_dual_source_blend(&self) -> bool {
        self.targets[0].is_some() && self.color_outputs[0].uses_second_source()
    }

    pub fn attachments(&self) -> impl Iterator<Item = &'a Image> {
        self.targets.into_iter().flatten().chain(self.depth)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn conflicts_texture(&self, image: &Image, aspect: TextureAspect) -> bool {
        self.targets
            .into_iter()
            .flatten()
            .any(|target| target.id() == image.id())
            || self.depth.is_some_and(|target| target.id() == image.id())
                && !self.depth_read_only.contains(aspect)
    }
}
