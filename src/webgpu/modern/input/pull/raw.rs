use super::{Renderer, Result, State, cuts};
use crate::{
    graphics::{
        RenderError,
        modern::{BufferData, Draw, IndexBuffer, VertexInput, WeakBufferMemory},
        programmable::IndexWidth,
    },
    shaders::dxbc::BUFFER_SRV_PAGE_EDGE as PAGE_EDGE,
    webgpu::compute::capture_buffers::copy_buffer_words_to_pages,
};
use std::rc::{Rc, Weak};
use wgpu::util::DeviceExt;

const INDEX_SLOT: usize = 32;
const SLOTS: usize = INDEX_SLOT + 1;
const METADATA: u32 = 4;
const DATA: u32 = 5;
const CUTS: u32 = 6;
const PAGE_BYTES: u64 = PAGE_EDGE as u64 * PAGE_EDGE as u64 * 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::webgpu) enum RawMode {
    Buffer,
    Paged,
}

impl RawMode {
    pub(in crate::webgpu) fn paged(self) -> bool {
        self == Self::Paged
    }
}

pub(in crate::webgpu::modern) struct RawInputs {
    pub(in crate::webgpu::modern) group: wgpu::BindGroup,
    sources: Vec<(usize, Source, u32, u32)>,
    index: Option<IndexSource>,
    index_cut: bool,
}

enum Source {
    Host(Weak<[u8]>),
    Device(WeakBufferMemory, u64, u64),
}

impl Source {
    fn new(data: &BufferData) -> Self {
        match data {
            BufferData::Host(bytes) => Self::Host(Rc::downgrade(bytes)),
            BufferData::Device(memory) => {
                Self::Device(memory.downgrade(), memory.id(), memory.revision())
            }
        }
    }

    fn matches(&self, data: &BufferData) -> bool {
        match (self, data) {
            (Self::Host(old), BufferData::Host(data)) => {
                std::ptr::addr_eq(old.as_ptr(), Rc::as_ptr(data))
            }
            (Self::Device(_, id, revision), BufferData::Device(data)) => {
                *id == data.id() && *revision == data.revision()
            }
            _ => false,
        }
    }

    fn live(&self) -> bool {
        match self {
            Self::Host(data) => data.strong_count() != 0,
            Self::Device(data, _, _) => data.is_live(),
        }
    }
}

struct IndexSource {
    source: Source,
    offset: u32,
    format: IndexWidth,
}

impl IndexSource {
    fn new(index: &IndexBuffer) -> Self {
        Self {
            source: Source::new(&index.data),
            offset: index.byte_offset,
            format: index.format,
        }
    }

    fn matches(&self, index: &IndexBuffer) -> bool {
        self.offset == index.byte_offset
            && self.format == index.format
            && self.source.matches(&index.data)
    }
}

impl RawInputs {
    pub(in crate::webgpu::modern) fn matches(&self, draw: &Draw<'_>) -> bool {
        self.index_cut == draw.pipeline.index_cut
            && self.sources.len() == draw.pipeline.inputs.len()
            && self.sources.iter().all(|(slot, source, offset, stride)| {
                draw.streams
                    .get(*slot)
                    .and_then(Option::as_ref)
                    .is_some_and(|stream| {
                        *offset == stream.byte_offset
                            && *stride == stream.stride
                            && source.matches(&stream.data)
                    })
            })
            && self
                .index
                .as_ref()
                .is_none_or(|source| draw.indices.is_some_and(|index| source.matches(index)))
    }

    pub(in crate::webgpu::modern) fn live(&self) -> bool {
        self.sources.iter().all(|(_, source, _, _)| source.live())
            && self.index.as_ref().is_none_or(|index| index.source.live())
    }
}

#[derive(Clone, Copy)]
struct Copy<'a> {
    data: &'a BufferData,
    offset: u64,
    size: u64,
}

struct Plan<'a> {
    metadata: [[u32; 4]; SLOTS],
    copies: [Option<Copy<'a>>; SLOTS],
    copy_count: usize,
    index_rows: Option<u32>,
    size: u64,
}

impl<'a> Plan<'a> {
    fn new(draw: &'a Draw<'_>, limits: &wgpu::Limits, index_arity: u32) -> Result<Self> {
        if limits.max_bind_groups < 4
            || limits.max_bindings_per_bind_group <= if index_arity == 0 { DATA } else { CUTS }
            || limits.max_uniform_buffer_binding_size < (SLOTS * 16) as u64
        {
            return Err(RenderError::Unsupported);
        }
        let mut plan = Self {
            metadata: [[0; 4]; SLOTS],
            copies: [None; SLOTS],
            copy_count: 0,
            index_rows: None,
            size: 0,
        };
        for input in draw.pipeline.inputs() {
            let slot = input.slot as usize;
            let stream = draw
                .streams
                .get(slot)
                .and_then(Option::as_ref)
                .filter(|stream| slot < INDEX_SLOT && stream.slot == input.slot)
                .ok_or(RenderError::InvalidCall)?;
            let word = plan.add_source(&stream.data, limits)?;
            plan.metadata[slot] = [word, stream.byte_offset, stream.data.size(), stream.stride];
        }
        if index_arity != 0 {
            let index = draw.indices.ok_or(RenderError::InvalidCall)?;
            let width = match index.format {
                IndexWidth::U16 => 2,
                IndexWidth::U32 => 4,
            };
            if !index.byte_offset.is_multiple_of(width) || !(1..=3).contains(&index_arity) {
                return Err(RenderError::InvalidCall);
            }
            let word = plan.add_source(&index.data, limits)?;
            plan.metadata[INDEX_SLOT] = [word, index.byte_offset, index.data.size(), width];
            // A zero-row summary takes the no-restart fast path without scanning.
            let rows = if draw.pipeline.index_cut {
                index.data.size().saturating_sub(index.byte_offset) / width
            } else {
                0
            };
            let bytes = cuts::table_size(rows);
            if bytes
                > limits
                    .max_buffer_size
                    .min(limits.max_storage_buffer_binding_size)
                || u64::from(cuts::group_count(rows))
                    > u64::from(limits.max_compute_workgroups_per_dimension).pow(2)
            {
                return Err(RenderError::Unsupported);
            }
            plan.index_rows = Some(rows);
        }
        plan.size = plan.size.max(4);
        Ok(plan)
    }

    fn add_source(&mut self, data: &'a BufferData, limits: &wgpu::Limits) -> Result<u32> {
        let bytes = u64::from(data.size()).next_multiple_of(4);
        if bytes == 0 || bytes > limits.max_buffer_size {
            return Err(RenderError::Unsupported);
        }
        let existing = self
            .copies()
            .find(|copy| match (copy.data, data) {
                (BufferData::Host(a), BufferData::Host(b)) => Rc::ptr_eq(a, b),
                (BufferData::Device(a), BufferData::Device(b)) => a.id() == b.id(),
                _ => false,
            })
            .map(|copy| copy.offset);
        if let Some(offset) = existing {
            return Ok((offset / 4) as u32);
        }
        let offset = self.size;
        self.size += bytes;
        if self.size / 4 > u64::from(u32::MAX) + 1 {
            return Err(RenderError::Unsupported);
        }
        let copy = self
            .copies
            .get_mut(self.copy_count)
            .ok_or(RenderError::Unsupported)?;
        *copy = Some(Copy {
            data,
            offset,
            size: bytes,
        });
        self.copy_count += 1;
        Ok((offset / 4) as u32)
    }

    fn software(
        draw: &'a Draw<'_>,
        layouts: &[VertexInput],
        limits: &wgpu::Limits,
    ) -> Result<Self> {
        if limits.max_uniform_buffer_binding_size < (SLOTS * 16) as u64 {
            return Err(RenderError::Unsupported);
        }
        let mut plan = Self {
            metadata: [[0; 4]; SLOTS],
            copies: [None; SLOTS],
            copy_count: 0,
            index_rows: None,
            size: 0,
        };
        for layout in layouts {
            let slot = layout.slot as usize;
            if slot >= INDEX_SLOT {
                return Err(RenderError::InvalidCall);
            }
            if let Some(stream) = draw.streams.get(slot).and_then(Option::as_ref) {
                if stream.slot != layout.slot {
                    return Err(RenderError::InvalidCall);
                }
                let start = plan.add_source(&stream.data, limits)?;
                plan.metadata[slot] =
                    [start, stream.byte_offset, stream.data.size(), stream.stride];
            }
        }
        if let Some(index) = draw.indices {
            let width = match index.format {
                IndexWidth::U16 => 2,
                IndexWidth::U32 => 4,
            };
            if !index.byte_offset.is_multiple_of(width) {
                return Err(RenderError::InvalidCall);
            }
            let start = plan.add_source(&index.data, limits)?;
            plan.metadata[INDEX_SLOT] = [start, index.byte_offset, index.data.size(), width];
        }
        plan.size = plan.size.max(4);
        Ok(plan)
    }

    fn copies(&self) -> impl Iterator<Item = &Copy<'a>> {
        self.copies[..self.copy_count].iter().flatten()
    }

    fn check(&self, limits: &wgpu::Limits, mode: RawMode) -> Result<()> {
        let supported = match mode {
            RawMode::Buffer => {
                self.size
                    <= limits
                        .max_storage_buffer_binding_size
                        .min(limits.max_buffer_size)
                    && limits.max_storage_buffers_per_shader_stage
                        > u32::from(self.index_rows.is_some())
            }
            RawMode::Paged => {
                limits.max_texture_dimension_2d >= PAGE_EDGE
                    && self.size.div_ceil(PAGE_BYTES) <= u64::from(limits.max_texture_array_layers)
                    && limits.max_sampled_textures_per_shader_stage != 0
                    && limits.max_storage_buffers_per_shader_stage
                        >= u32::from(self.index_rows.is_some())
            }
        };
        supported.then_some(()).ok_or(RenderError::Unsupported)
    }
}

pub(super) fn raw_data_binding_type(mode: RawMode) -> wgpu::BindingType {
    if mode.paged() {
        wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Uint,
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        }
    } else {
        wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(4),
        }
    }
}

impl State {
    pub(in crate::webgpu::modern) fn raw_layout(
        &mut self,
        device: &wgpu::Device,
        mode: RawMode,
        indexed_lookup: bool,
    ) -> &wgpu::BindGroupLayout {
        let slot = usize::from(mode.paged()) * 2 + usize::from(indexed_lookup);
        self.raw_layouts[slot].get_or_insert_with(|| {
            let entries = [
                wgpu::BindGroupLayoutEntry {
                    binding: METADATA,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new((SLOTS * 16) as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: DATA,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: raw_data_binding_type(mode),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: CUTS,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(cuts::table_size(0)),
                    },
                    count: None,
                },
            ];
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D raw vertex pull"),
                entries: &entries[..2 + usize::from(indexed_lookup)],
            })
        })
    }
}

enum RawData {
    Buffer(wgpu::Buffer),
    Paged(wgpu::TextureView),
}

impl RawData {
    fn binding(&self) -> wgpu::BindingResource<'_> {
        match self {
            Self::Buffer(buffer) => buffer.as_entire_binding(),
            Self::Paged(view) => wgpu::BindingResource::TextureView(view),
        }
    }
}

type StreamVersion = (Source, u32, u32);

pub(in crate::webgpu) struct InlineArena {
    mode: RawMode,
    streams: Vec<(usize, Option<StreamVersion>)>,
    index: Option<IndexSource>,
    metadata: wgpu::Buffer,
    data: RawData,
}

impl InlineArena {
    pub(in crate::webgpu) fn matches(
        &self,
        draw: &Draw<'_>,
        layouts: &[VertexInput],
        mode: RawMode,
    ) -> bool {
        self.mode == mode
            && self.streams.len() == layouts.len()
            && self
                .streams
                .iter()
                .zip(layouts)
                .all(|((slot, prior), layout)| {
                    *slot == layout.slot as usize
                        && match (prior, draw.streams.get(*slot).and_then(Option::as_ref)) {
                            (None, None) => true,
                            (Some((source, offset, stride)), Some(stream)) => {
                                *offset == stream.byte_offset
                                    && *stride == stream.stride
                                    && source.matches(&stream.data)
                            }
                            _ => false,
                        }
                })
            && match (&self.index, draw.indices) {
                (None, None) => true,
                (Some(prior), Some(index)) => prior.matches(index),
                _ => false,
            }
    }

    pub(in crate::webgpu) fn append<'a>(
        &'a self,
        entries: &mut Vec<wgpu::BindGroupEntry<'a>>,
        metadata: u32,
        data: u32,
    ) {
        entries.push(wgpu::BindGroupEntry {
            binding: metadata,
            resource: self.metadata.as_entire_binding(),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: data,
            resource: self.data.binding(),
        });
    }
}

impl Renderer {
    pub(in crate::webgpu) fn software_inline_arena_mode(
        &self,
        draw: &Draw<'_>,
        layouts: &[VertexInput],
        allow_linear: bool,
    ) -> Result<RawMode> {
        let plan = Plan::software(draw, layouts, &self.limits)?;
        if allow_linear && plan.check(&self.limits, RawMode::Buffer).is_ok() {
            return Ok(RawMode::Buffer);
        }
        plan.check(&self.limits, RawMode::Paged)?;
        Ok(RawMode::Paged)
    }

    pub(in crate::webgpu) fn software_inline_arena(
        &mut self,
        draw: &Draw<'_>,
        layouts: &[VertexInput],
        mode: RawMode,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<InlineArena> {
        let plan = Plan::software(draw, layouts, &self.limits)?;
        plan.check(&self.limits, mode)?;
        let data = match (mode, &plan.copies[..plan.copy_count]) {
            (RawMode::Buffer, [Some(source)]) => RawData::Buffer(match source.data {
                BufferData::Host(bytes) => self.bind_program_buffer(bytes)?,
                BufferData::Device(memory) => self.realize_buffer_memory(memory)?,
            }),
            _ => self.copy_raw_inputs(&plan, mode, encoder)?,
        };
        let metadata = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D software vertex input offsets"),
                contents: bytemuck::cast_slice(&plan.metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let streams = layouts
            .iter()
            .map(|layout| {
                let slot = layout.slot as usize;
                let stream = draw
                    .streams
                    .get(slot)
                    .and_then(Option::as_ref)
                    .map(|stream| (Source::new(&stream.data), stream.byte_offset, stream.stride));
                (slot, stream)
            })
            .collect();
        Ok(InlineArena {
            mode,
            streams,
            index: draw.indices.map(IndexSource::new),
            metadata,
            data,
        })
    }

    pub(in crate::webgpu::modern) fn raw_pull_mode(
        &self,
        draw: &Draw<'_>,
        index_arity: u32,
    ) -> Result<RawMode> {
        let plan = Plan::new(draw, &self.limits, index_arity)?;
        if plan.check(&self.limits, RawMode::Buffer).is_ok() {
            Ok(RawMode::Buffer)
        } else {
            plan.check(&self.limits, RawMode::Paged)?;
            Ok(RawMode::Paged)
        }
    }

    pub(in crate::webgpu::modern) fn bind_raw_pulled_inputs(
        &mut self,
        draw: &Draw<'_>,
        mode: RawMode,
        index_arity: u32,
    ) -> Result<RawInputs> {
        let plan = Plan::new(draw, &self.limits, index_arity)?;
        plan.check(&self.limits, mode)?;
        let indexed_lookup = index_arity != 0;
        let needs_encoder = indexed_lookup || mode.paged() || plan.copy_count != 1;
        let mut encoder = if needs_encoder {
            self.flush()?;
            Some(self.device.create_command_encoder(&Default::default()))
        } else {
            None
        };
        let data = match (mode, &plan.copies[..plan.copy_count]) {
            (RawMode::Buffer, [Some(source)]) => RawData::Buffer(match source.data {
                BufferData::Host(bytes) => self.bind_program_buffer(bytes)?,
                BufferData::Device(memory) => self.realize_buffer_memory(memory)?,
            }),
            _ => self.copy_raw_inputs(&plan, mode, encoder.as_mut().unwrap())?,
        };
        let metadata = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D raw vertex stream offsets"),
                contents: bytemuck::cast_slice(&plan.metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let cut_table = plan
            .index_rows
            .map(|rows| {
                self.modern.pull.raw_cuts.encode(
                    &self.device,
                    encoder.as_mut().unwrap(),
                    (mode, index_arity),
                    (data.binding(), &metadata),
                    (rows, self.limits.max_compute_workgroups_per_dimension),
                )
            })
            .transpose()?;
        if let Some(encoder) = encoder {
            self.queue.submit([encoder.finish()]);
        }
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: METADATA,
                resource: metadata.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: DATA,
                resource: data.binding(),
            },
        ];
        if let Some(table) = &cut_table {
            entries.push(wgpu::BindGroupEntry {
                binding: CUTS,
                resource: table.as_entire_binding(),
            });
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D raw vertex inputs"),
            layout: self
                .modern
                .pull
                .raw_layout(&self.device, mode, indexed_lookup),
            entries: &entries,
        });
        let sources = draw
            .pipeline
            .inputs()
            .iter()
            .map(|input| {
                let slot = input.slot as usize;
                let stream = draw.streams[slot].as_ref().unwrap();
                let source = Source::new(&stream.data);
                (slot, source, stream.byte_offset, stream.stride)
            })
            .collect();
        let index = indexed_lookup.then(|| IndexSource::new(draw.indices.unwrap()));
        Ok(RawInputs {
            index_cut: draw.pipeline.index_cut,
            group,
            sources,
            index,
        })
    }

    fn copy_raw_inputs(
        &mut self,
        plan: &Plan<'_>,
        mode: RawMode,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<RawData> {
        let sources = plan
            .copies()
            .map(|source| match source.data {
                BufferData::Host(bytes) => {
                    Ok(self
                        .device
                        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("Direct3D raw vertex stream upload"),
                            contents: bytes,
                            usage: wgpu::BufferUsages::COPY_SRC,
                        }))
                }
                BufferData::Device(memory) => self.realize_buffer_memory(memory),
            })
            .collect::<Result<Vec<_>>>()?;
        let device = &self.device;
        let data = match mode {
            RawMode::Buffer => {
                let target = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D raw vertex input arena"),
                    size: plan.size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                for (source, copy) in sources.iter().zip(plan.copies()) {
                    encoder.copy_buffer_to_buffer(source, 0, &target, copy.offset, copy.size);
                }
                RawData::Buffer(target)
            }
            RawMode::Paged => {
                let target = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Direct3D paged raw vertex inputs"),
                    size: wgpu::Extent3d {
                        width: PAGE_EDGE,
                        height: PAGE_EDGE,
                        depth_or_array_layers: plan.size.div_ceil(PAGE_BYTES) as u32,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R32Uint,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                for (source, copy) in sources.iter().zip(plan.copies()) {
                    copy_buffer_words_to_pages(encoder, source, 0, &target, copy.offset, copy.size);
                }
                RawData::Paged(target.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                }))
            }
        };
        Ok(data)
    }
}
