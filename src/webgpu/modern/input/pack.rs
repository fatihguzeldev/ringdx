use super::Result;
use crate::graphics::{
    RenderError,
    modern::{
        BufferData, Draw, IndexBuffer, Pipeline, VertexInput, VertexStream, WeakBufferMemory,
    },
    programmable::IndexWidth,
};
use crate::webgpu::Renderer;
use std::{
    ops::Range,
    rc::{Rc, Weak},
};

mod gpu;

const GROUPS: usize = 2;

#[derive(Default)]
pub(in crate::webgpu::modern) struct Cache {
    layouts: Vec<Layout>,
    recent: [Option<CachedData>; 2],
    pipelines: gpu::Pipelines,
}

struct Layout {
    original: Weak<Pipeline>,
    packed: Rc<Pipeline>,
    copies: Vec<AttributeCopy>,
    stride: [u32; GROUPS],
}

struct AttributeCopy {
    group: usize,
    slot: usize,
    src: usize,
    dst: usize,
    bytes: usize,
    instance_step: u32,
}

struct Source {
    data: SourceData,
    offset: u32,
    stride: u32,
}

enum SourceData {
    Host(Weak<[u8]>),
    Device {
        id: u64,
        revision: u64,
        owner: WeakBufferMemory,
    },
}

impl SourceData {
    fn new(data: &BufferData) -> Self {
        match data {
            BufferData::Host(data) => Self::Host(Rc::downgrade(data)),
            BufferData::Device(data) => Self::Device {
                id: data.id(),
                revision: data.revision(),
                owner: data.downgrade(),
            },
        }
    }

    fn live(&self) -> bool {
        match self {
            Self::Host(data) => data.strong_count() != 0,
            Self::Device { owner, .. } => owner.is_live(),
        }
    }

    fn matches(&self, data: &BufferData) -> bool {
        match (self, data) {
            (Self::Host(old), BufferData::Host(data)) => {
                std::ptr::addr_eq(old.as_ptr(), Rc::as_ptr(data))
            }
            (Self::Device { id, revision, .. }, BufferData::Device(data)) => {
                *id == data.id() && *revision == data.revision()
            }
            _ => false,
        }
    }
}

struct CachedData {
    pipeline: Weak<Pipeline>,
    ranges: [Range<u64>; GROUPS],
    sources: Vec<Source>,
    indices: Option<IndexKey>,
    data: Rc<PackedData>,
}

struct IndexKey {
    source: SourceData,
    bounds: [u32; 4],
    base_vertex: i32,
}

struct IndexSource<'a> {
    index: &'a IndexBuffer,
    bounds: [u32; 4],
    base_vertex: i32,
}

impl<'a> IndexSource<'a> {
    fn new(draw: &'a Draw<'_>) -> Self {
        let index = draw.indices.unwrap();
        let width = match index.format {
            IndexWidth::U16 => 2u32,
            IndexWidth::U32 => 4u32,
        };
        Self {
            index,
            bounds: [
                index
                    .byte_offset
                    .wrapping_add(draw.range.start.wrapping_mul(width)),
                width,
                index.data.size(),
                index.byte_offset,
            ],
            base_vertex: draw.base_vertex,
        }
    }
}

impl IndexKey {
    fn new(index: &IndexSource<'_>) -> Self {
        Self {
            source: SourceData::new(&index.index.data),
            bounds: index.bounds,
            base_vertex: index.base_vertex,
        }
    }

    fn matches(&self, index: &IndexSource<'_>) -> bool {
        self.source.matches(&index.index.data)
            && self.bounds == index.bounds
            && self.base_vertex == index.base_vertex
    }
}

struct PackedData {
    streams: [Option<VertexStream>; GROUPS],
    indices: Option<Remapped>,
}

pub(in crate::webgpu::modern) struct Remapped {
    strip_indices: Option<IndexBuffer>,
    pub ids: Option<OriginalIds>,
}

pub(in crate::webgpu::modern) struct Packed {
    pipeline: Rc<Pipeline>,
    data: Rc<PackedData>,
    range: Range<u32>,
    instances: Range<u32>,
    base_vertex: i32,
}

pub(in crate::webgpu::modern) struct OriginalIds {
    pub group: wgpu::BindGroup,
    pub indices: wgpu::Buffer,
    pub bounds: wgpu::Buffer,
}

impl Packed {
    pub(in crate::webgpu::modern) fn remapped(&self) -> Option<&Remapped> {
        self.data.indices.as_ref()
    }

    pub(in crate::webgpu::modern) fn draw<'a>(&'a self, original: &Draw<'a>) -> Draw<'a> {
        Draw {
            pipeline: &self.pipeline,
            streams: &self.data.streams,
            indices: match &self.data.indices {
                Some(remapped) => remapped.strip_indices.as_ref(),
                None => original.indices,
            },
            range: self.range.clone(),
            instances: self.instances.clone(),
            base_vertex: self.base_vertex,
            raster: original.raster.clone(),
            depth_bias_slope: original.depth_bias_slope,
            ..*original
        }
    }
}

impl Cache {
    pub(in crate::webgpu::modern) fn prune(&mut self) {
        self.layouts
            .retain(|layout| layout.original.strong_count() != 0);
        for item in &mut self.recent {
            if item.as_ref().is_some_and(|entry| {
                entry.pipeline.strong_count() == 0
                    || entry.sources.iter().any(|source| !source.data.live())
                    || entry
                        .indices
                        .as_ref()
                        .is_some_and(|index| !index.source.live())
            }) {
                *item = None;
            }
        }
    }

    pub(in crate::webgpu::modern) fn prepare(
        &mut self,
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        vertices: Range<u64>,
        gather: bool,
    ) -> Result<Packed> {
        let index = gather.then(|| IndexSource::new(draw));
        let instance_start = draw.instances.start;
        let instances = 0..draw.instances.end - instance_start;
        let (range, base_vertex) = if gather {
            (0..draw.range.end - draw.range.start, 0)
        } else if draw.indices.is_some() {
            (
                draw.range.clone(),
                i32::try_from(i64::from(draw.base_vertex) - vertices.start as i64)
                    .map_err(|_| RenderError::Unsupported)?,
            )
        } else {
            (0..draw.range.end - draw.range.start, 0)
        };
        let ranges = [
            vertices,
            u64::from(instance_start)..u64::from(draw.instances.end),
        ];
        let layout =
            if let Some(index) = self.layouts.iter().position(|layout| {
                std::ptr::eq(layout.original.as_ptr(), Rc::as_ptr(draw.pipeline))
            }) {
                &self.layouts[index]
            } else {
                self.prune();
                if self.layouts.len() == 16 {
                    self.layouts.remove(0);
                }
                self.layouts
                    .try_reserve(1)
                    .map_err(|_| RenderError::OutOfMemory)?;
                self.layouts.push(Layout::new(draw.pipeline));
                self.layouts.last().unwrap()
            };
        let original_streams = || {
            draw.pipeline
                .inputs
                .iter()
                .map(|input| draw.streams[input.slot as usize].as_ref().unwrap())
        };
        let cached = self.recent.iter().flatten().find(|entry| {
            std::ptr::eq(entry.pipeline.as_ptr(), Rc::as_ptr(&layout.packed))
                && entry.ranges == ranges
                && match (&entry.indices, &index) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.matches(new),
                    _ => false,
                }
                && entry
                    .sources
                    .iter()
                    .zip(original_streams())
                    .all(|(old, current)| {
                        old.data.matches(&current.data)
                            && old.offset == current.byte_offset
                            && old.stride == current.stride
                    })
        });
        let data = if let Some(cached) = cached {
            cached.data.clone()
        } else {
            let data = Rc::new(
                if index.is_some() || original_streams().any(|stream| stream.data.host().is_none())
                {
                    layout.pack_gpu(renderer, &mut self.pipelines, draw, &ranges, index.as_ref())?
                } else {
                    PackedData {
                        streams: layout.pack(
                            draw.streams,
                            &ranges,
                            renderer.limits.max_buffer_size,
                        )?,
                        indices: None,
                    }
                },
            );
            self.recent.rotate_right(1);
            self.recent[0] = Some(CachedData {
                pipeline: Rc::downgrade(&layout.packed),
                ranges,
                sources: original_streams()
                    .map(|stream| Source {
                        data: SourceData::new(&stream.data),
                        offset: stream.byte_offset,
                        stride: stream.stride,
                    })
                    .collect(),
                indices: index.as_ref().map(IndexKey::new),
                data: data.clone(),
            });
            data
        };
        Ok(Packed {
            pipeline: layout.packed.clone(),
            data,
            range,
            instances,
            base_vertex,
        })
    }
}

impl Layout {
    fn new(original: &Rc<Pipeline>) -> Self {
        let mut packed: [Vec<_>; GROUPS] = Default::default();
        let mut stride = [0u32; GROUPS];
        let mut copies = Vec::new();
        for input in &original.inputs {
            let group = usize::from(input.per_instance);
            for mut attribute in input.attributes.iter().copied() {
                let bytes = attribute.format.bytes();
                stride[group] = stride[group].next_multiple_of(4);
                copies.push(AttributeCopy {
                    group,
                    slot: input.slot as usize,
                    src: attribute.offset as usize,
                    dst: stride[group] as usize,
                    bytes: bytes as usize,
                    instance_step: if input.per_instance {
                        original.instance_steps[input.slot as usize]
                    } else {
                        1
                    },
                });
                attribute.offset = stride[group];
                stride[group] += bytes;
                packed[group].push(attribute);
            }
        }
        stride = stride.map(|width| width.next_multiple_of(4));
        let inputs = packed
            .into_iter()
            .enumerate()
            .filter(|(_, attributes)| !attributes.is_empty())
            .map(|(slot, attributes)| VertexInput {
                slot: slot as u32,
                attributes,
                per_instance: slot == 1,
            })
            .collect();
        let packed = Rc::new(Pipeline {
            inputs,
            instance_steps: [1; super::INPUT_SLOTS],
            ..original.as_ref().clone()
        });
        Self {
            original: Rc::downgrade(original),
            packed,
            copies,
            stride,
        }
    }

    fn pack(
        &self,
        streams: &[Option<VertexStream>],
        ranges: &[Range<u64>; GROUPS],
        limit: u64,
    ) -> Result<[Option<VertexStream>; GROUPS]> {
        let mut packed: [Option<VertexStream>; GROUPS] = [None, None];
        for (group, range) in ranges.iter().enumerate() {
            let stride = self.stride[group];
            if stride == 0 {
                continue;
            }
            let copies = || self.copies.iter().filter(|copy| copy.group == group);
            let constant = copies().all(|copy| {
                copy.instance_step == 0 || streams[copy.slot].as_ref().unwrap().stride == 0
            });
            let count = if constant {
                1
            } else {
                (range.end - range.start).max(1)
            };
            let bytes = count
                .checked_mul(stride.into())
                .filter(|&bytes| bytes <= limit)
                .and_then(|bytes| usize::try_from(bytes).ok())
                .ok_or(RenderError::Unsupported)?;
            let mut data = Vec::new();
            data.try_reserve_exact(bytes)
                .map_err(|_| RenderError::OutOfMemory)?;
            data.resize(bytes, 0);
            if !range.is_empty() {
                for copy in copies() {
                    let stream = streams[copy.slot].as_ref().unwrap();
                    let bytes = stream.data.host().unwrap();
                    let mut src = stream
                        .byte_offset
                        .wrapping_add((range.start as u32).wrapping_mul(stream.stride))
                        .wrapping_add(copy.src as u32);
                    let mut remaining = copy.instance_step;
                    for row in data.chunks_exact_mut(stride as usize) {
                        if src >= stream.byte_offset
                            && let Some(attribute) = bytes
                                .get(src as usize..)
                                .and_then(|tail| tail.get(..copy.bytes))
                        {
                            row[copy.dst..copy.dst + copy.bytes].copy_from_slice(attribute);
                        }
                        match remaining {
                            0 => {}
                            1 => {
                                src = src.wrapping_add(stream.stride);
                                remaining = copy.instance_step;
                            }
                            _ => remaining -= 1,
                        }
                    }
                }
            }
            packed[group] = Some(VertexStream {
                slot: group as u32,
                data: BufferData::Host(data.into()),
                byte_offset: 0,
                stride: if constant { 0 } else { stride },
                per_instance: group == 1,
            });
        }
        Ok(packed)
    }
}
