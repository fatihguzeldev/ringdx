use super::{Draw, Result};
use crate::graphics::{RenderError, programmable::IndexWidth};
use crate::shaders::AttributeFormat;
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) struct Input {
    pub stride: u32,
    pub instanced: bool,
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct Inputs(pub Vec<Option<Input>>);

pub(super) fn layout(draw: &Draw, limits: &wgpu::Limits) -> Result<Inputs> {
    if draw.range.end < draw.range.start {
        return Err(RenderError::InvalidCall);
    }
    let last_vertex = if let Some(idx) = draw.indices {
        let width = match idx.format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        };
        let start = u64::from(idx.byte_offset) + u64::from(draw.range.start) * width;
        let end = u64::from(idx.byte_offset) + u64::from(draw.range.end) * width;
        if !idx.byte_offset.is_multiple_of(width as u32)
            || end > idx.data.size() as u64
            || idx.data.size() as u64 > limits.max_buffer_size
        {
            return Err(RenderError::InvalidCall);
        }
        let mut largest = None;
        if let Some(data) = idx.data.host() {
            for bytes in data[start as usize..end as usize].chunks_exact(width as usize) {
                let index = if width == 2 {
                    u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))
                } else {
                    u32::from_le_bytes(bytes.try_into().unwrap())
                };
                let vertex = i64::from(index) + i64::from(draw.base_vertex);
                // D3D9 caps never advertise vertex u32::MAX. Reject it before a
                // WebGPU strip can silently treat it as a primitive restart.
                if vertex < 0 || vertex >= i64::from(u32::MAX) {
                    return Err(RenderError::InvalidCall);
                }
                largest =
                    Some(largest.map_or(vertex as u64, |prior: u64| prior.max(vertex as u64)));
            }
        }
        largest
    } else {
        if draw.base_vertex != 0 {
            return Err(RenderError::InvalidCall);
        }
        (!draw.range.is_empty()).then(|| u64::from(draw.range.end - 1))
    };
    let mut slots = Vec::new();
    for a in draw.shader.inputs() {
        let slot = u32::from(a.field.stream);
        if slot >= limits.max_vertex_buffers || a.location >= limits.max_vertex_attributes {
            return Err(RenderError::Unsupported);
        }
        let stream = draw
            .streams
            .iter()
            .find(|s| s.slot == slot)
            .ok_or(RenderError::InvalidCall)?;
        let field_end = u32::from(a.field.offset) + u32::from(a.field.format.bytes());
        if !stream.byte_offset.is_multiple_of(4)
            || !stream.stride.is_multiple_of(4)
            || stream.stride > limits.max_vertex_buffer_array_stride
            || stream.stride != 0 && field_end > stream.stride
            || !u32::from(a.field.offset).is_multiple_of(4)
            || stream.data.size() as u64 > limits.max_buffer_size
        {
            return Err(RenderError::InvalidCall);
        }
        let last = if stream.per_instance {
            draw.instances.checked_sub(1).map(u64::from)
        } else {
            last_vertex
        };
        if let Some(last) = last {
            let end = u64::from(stream.byte_offset)
                + last * u64::from(stream.stride)
                + u64::from(field_end);
            if end > stream.data.size() as u64 {
                return Err(RenderError::InvalidCall);
            }
        }
        slots.resize(slots.len().max(slot as usize + 1), None);
        slots[slot as usize] = Some(Input {
            stride: stream.stride,
            instanced: stream.per_instance,
        });
    }
    Ok(Inputs(slots))
}

pub(super) fn format(v: AttributeFormat) -> wgpu::VertexFormat {
    use AttributeFormat as A;
    use wgpu::VertexFormat as F;
    match v {
        A::Float1 => F::Float32,
        A::Float2 => F::Float32x2,
        A::Float3 => F::Float32x3,
        A::Float4 => F::Float32x4,
        A::D3dColor | A::Ubyte4N => F::Unorm8x4,
        A::Ubyte4 => F::Uint8x4,
        A::Short2 => F::Sint16x2,
        A::Short4 => F::Sint16x4,
        A::Short2N => F::Snorm16x2,
        A::Short4N => F::Snorm16x4,
        A::Ushort2N => F::Unorm16x2,
        A::Ushort4N => F::Unorm16x4,
        A::Udec3 | A::Dec3N => F::Uint32,
        A::Float16Two => F::Float16x2,
        A::Float16Four => F::Float16x4,
    }
}
struct Allocation {
    owner: Weak<[u8]>,
    buffer: wgpu::Buffer,
    uploaded: std::ops::Range<usize>,
}
#[derive(Default)]
pub(super) struct Geometry(HashMap<*const u8, Allocation>);
pub(super) fn fetch_window(
    draw: &Draw,
    stream: &crate::graphics::programmable::Stream,
) -> std::ops::Range<usize> {
    if draw.indices.is_some() || draw.points.is_some() {
        return 0..stream.data.size() as usize;
    }
    let end = draw
        .shader
        .inputs()
        .iter()
        .filter(|i| u32::from(i.field.stream) == stream.slot)
        .map(|i| usize::from(i.field.offset) + usize::from(i.field.format.bytes()))
        .max()
        .unwrap();
    let range = if stream.per_instance {
        0..draw.instances
    } else {
        draw.range.clone()
    };
    let at = stream.byte_offset as usize;
    let stride = stream.stride as usize;
    at + range.start as usize * stride..at + (range.end - 1) as usize * stride + end
}
impl Geometry {
    pub(super) fn evict(&mut self, data: &Rc<[u8]>) {
        self.0.remove(&data.as_ptr());
    }
    pub(super) fn resident(&self, data: &Rc<[u8]>) -> bool {
        self.0.contains_key(&data.as_ptr())
    }

    pub(super) fn bind(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::webgpu::Queue,
        data: &Rc<[u8]>,
        window: std::ops::Range<usize>,
        bytes: &mut u64,
    ) -> (wgpu::Buffer, bool) {
        let capacity = data.len().next_multiple_of(4);
        let window = (window.start & !3)..window.end.next_multiple_of(4);
        let usage =
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE;
        let a = self.0.entry(data.as_ptr()).or_insert_with(|| {
            let full = window == (0..capacity);
            let buffer = if full {
                *bytes += data.len() as u64;
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D vertex and index data"),
                    contents: data,
                    usage,
                })
            } else {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D vertex data"),
                    size: capacity as u64,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            };
            Allocation {
                owner: Rc::downgrade(data),
                buffer,
                uploaded: if full {
                    window.clone()
                } else {
                    window.start..window.start
                },
            }
        });
        let mut write = |region: std::ops::Range<usize>| {
            if region.is_empty() {
                return;
            }
            let end = region.end.min(data.len());
            let source = &data[region.start..end];
            if end == region.end {
                queue.write_buffer(&a.buffer, region.start as u64, source);
            } else {
                let aligned = source.len() & !3;
                if aligned != 0 {
                    queue.write_buffer(&a.buffer, region.start as u64, &source[..aligned]);
                }
                let mut tail = [0; 4];
                tail[..source.len() - aligned].copy_from_slice(&source[aligned..]);
                queue.write_buffer(&a.buffer, (region.start + aligned) as u64, &tail);
            }
            *bytes += region.len() as u64;
        };
        // Copies fill an interval once. Later compatible ranges extend either edge, preserving
        // every byte that a draw already recorded against this immutable allocation can read.
        if window.start < a.uploaded.start {
            write(window.start..a.uploaded.start);
            a.uploaded.start = window.start;
        }
        if window.end > a.uploaded.end {
            write(a.uploaded.end..window.end);
            a.uploaded.end = window.end;
        }
        (a.buffer.clone(), a.uploaded == (0..capacity))
    }
    pub(super) fn retire(&mut self) {
        self.0.retain(|_, a| a.owner.strong_count() != 0);
    }
}

// Expanded points use the six generated corners as vertices, and the submitted points as instances.
pub(super) fn point_instances(
    draw: &Draw,
    inputs: &mut Inputs,
    max_size: u64,
) -> Result<(Vec<crate::graphics::programmable::Stream>, u32)> {
    let count = (draw.range.end - draw.range.start)
        .checked_mul(draw.instances)
        .ok_or(RenderError::OutOfMemory)?;
    let mut streams = Vec::new();
    for (slot, input) in inputs
        .0
        .iter_mut()
        .enumerate()
        .filter_map(|(i, e)| e.as_mut().map(|e| (i, e)))
    {
        let source = draw.streams.iter().find(|s| s.slot == slot as u32).unwrap();
        let mut stream = source.clone();
        if draw.indices.is_none() && draw.instances == 1 || source.stride == 0 {
            if source.per_instance {
                stream.stride = 0;
            } else {
                stream.byte_offset = u32::try_from(
                    u64::from(source.byte_offset)
                        + u64::from(draw.range.start) * u64::from(source.stride),
                )
                .map_err(|_| RenderError::InvalidCall)?;
            }
        } else {
            let field_end = draw
                .shader
                .inputs()
                .iter()
                .filter(|a| a.field.stream as usize == slot)
                .map(|a| u32::from(a.field.offset) + u32::from(a.field.format.bytes()))
                .max()
                .unwrap();
            let len = u64::from(count) * u64::from(field_end);
            if len > max_size {
                return Err(RenderError::OutOfMemory);
            }
            let mut records = Vec::new();
            records
                .try_reserve_exact(usize::try_from(len).map_err(|_| RenderError::OutOfMemory)?)
                .map_err(|_| RenderError::OutOfMemory)?;
            for instance in 0..draw.instances {
                for point in draw.range.clone() {
                    let index = if source.per_instance {
                        u64::from(instance)
                    } else if let Some(i) = draw.indices {
                        let width = match i.format {
                            IndexWidth::U16 => 2,
                            IndexWidth::U32 => 4,
                        };
                        let offset = i.byte_offset as usize + point as usize * width;
                        let bytes =
                            &i.data.host().ok_or(RenderError::Unsupported)?[offset..offset + width];
                        let index = if width == 2 {
                            u32::from(u16::from_le_bytes(bytes.try_into().unwrap()))
                        } else {
                            u32::from_le_bytes(bytes.try_into().unwrap())
                        };
                        (i64::from(index) + i64::from(draw.base_vertex)) as u64
                    } else {
                        u64::from(point)
                    };
                    let start =
                        (u64::from(source.byte_offset) + index * u64::from(source.stride)) as usize;
                    records.extend_from_slice(
                        &source.data.host().ok_or(RenderError::Unsupported)?
                            [start..start + field_end as usize],
                    );
                }
            }
            stream.data = crate::graphics::modern::BufferData::Host(records.into());
            stream.byte_offset = 0;
            stream.stride = field_end;
        }
        stream.per_instance = true;
        input.instanced = true;
        input.stride = stream.stride;
        streams.push(stream);
    }
    Ok((streams, count))
}

impl super::Renderer {
    pub(in crate::webgpu) fn preload_program_buffer(
        &mut self,
        data: &std::rc::Rc<[u8]>,
    ) -> Result<()> {
        self.bind_program_buffer(data).map(|_| ())
    }

    pub(in crate::webgpu) fn bind_program_buffer(
        &mut self,
        data: &Rc<[u8]>,
    ) -> Result<wgpu::Buffer> {
        self.live()?;
        let size = data
            .len()
            .checked_next_multiple_of(4)
            .ok_or(RenderError::OutOfMemory)?;
        if size == 0 || size as u64 > self.limits.max_buffer_size {
            return Err(RenderError::Unsupported);
        }
        let geometry = &mut self.program.geometry;
        if geometry.0.len() == geometry.0.capacity() && !geometry.resident(data) {
            geometry.retire();
            geometry
                .0
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
        }
        let (buffer, _) = geometry.bind(
            &self.device,
            &self.queue,
            data,
            0..data.len(),
            &mut self.stats.geometry_bytes_uploaded,
        );
        Ok(buffer)
    }
}
