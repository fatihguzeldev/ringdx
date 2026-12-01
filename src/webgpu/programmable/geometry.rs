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
            || end > idx.data.len() as u64
            || idx.data.len() as u64 > limits.max_buffer_size
        {
            return Err(RenderError::InvalidCall);
        }
        let mut largest = None;
        for bytes in idx.data[start as usize..end as usize].chunks_exact(width as usize) {
            let index = if width == 2 {
                u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))
            } else {
                u32::from_le_bytes(bytes.try_into().unwrap())
            };
            let vertex = i64::from(index) + i64::from(draw.base_vertex);
            if vertex < 0 {
                return Err(RenderError::InvalidCall);
            }
            largest = Some(largest.map_or(vertex as u64, |prior: u64| prior.max(vertex as u64)));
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
            || stream.data.len() as u64 > limits.max_buffer_size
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
            if end > stream.data.len() as u64 {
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
#[derive(Default)]
pub(super) struct Geometry(HashMap<*const u8, (Weak<[u8]>, wgpu::Buffer)>);
impl Geometry {
    pub(super) fn bind(&mut self, device: &wgpu::Device, data: &Rc<[u8]>) -> wgpu::Buffer {
        self.0
            .entry(data.as_ptr())
            .or_insert_with(|| {
                (
                    Rc::downgrade(data),
                    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Direct3D vertex and index data"),
                        contents: data,
                        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::VERTEX,
                    }),
                )
            })
            .1
            .clone()
    }
    pub(super) fn retire(&mut self) {
        self.0.retain(|_, (owner, _)| owner.strong_count() != 0);
    }
}
