use crate::graphics::{
    RenderError,
    modern::{BufferData, Draw, IndexBuffer, VertexStream},
    programmable::{Assembly, IndexWidth},
};
use std::{
    ops::Range,
    rc::{Rc, Weak},
};

pub(super) mod pack;
pub(super) mod pull;

type Result<T> = std::result::Result<T, RenderError>;

pub(super) const INPUT_SLOTS: usize = 32;

pub(in crate::webgpu) fn guest_streams(limits: &wgpu::Limits) -> u32 {
    let physical = limits.max_vertex_buffers;
    if can_pull_vertices(limits) {
        INPUT_SLOTS as u32
    } else if physical >= 2 && limits.max_vertex_buffer_array_stride >= 16 * 16 {
        physical.max(limits.max_vertex_attributes.min(32))
    } else {
        physical
    }
}

fn can_pull_vertices(limits: &wgpu::Limits) -> bool {
    limits.max_vertex_buffers >= 2
        && limits.max_vertex_buffer_array_stride >= 32 * 16
        && limits.max_bind_groups >= 4
        && limits.max_storage_buffers_per_shader_stage >= 3
}

pub(super) fn needs_vertex_pull(
    inputs: &[crate::graphics::modern::VertexInput],
    limits: &wgpu::Limits,
) -> bool {
    inputs
        .iter()
        .flat_map(|stream| &stream.attributes)
        .any(|attribute| {
            attribute.location >= limits.max_vertex_attributes
                || matches!(
                    attribute.format,
                    crate::graphics::modern::VertexFormat::Packed(_)
                )
        })
}

// WebGPU always interprets the all-ones index as a restart in indexed
// strips. Materialize rows on the GPU when D3D12 treats it as a vertex.
fn needs_strip_gather(draw: &Draw<'_>) -> bool {
    !draw.pipeline.index_cut && draw.indices.is_some() && strip(draw.pipeline.topology)
}

pub(super) fn needs_indirect_packing(draw: &Draw<'_>, limits: &wgpu::Limits) -> bool {
    let inputs = draw.pipeline.inputs();
    needs_strip_gather(draw)
        || inputs.len() > limits.max_vertex_buffers as usize
        || draw.pipeline.has_stepped_instances()
        || needs_vertex_pull(inputs, limits)
        || inputs.iter().any(|input| {
            draw.streams
                .get(input.slot as usize)
                .and_then(Option::as_ref)
                .is_some_and(|stream| {
                    let extent = input
                        .attributes
                        .iter()
                        .map(|attribute| {
                            u64::from(attribute.offset) + u64::from(attribute.format.bytes())
                        })
                        .max()
                        .unwrap_or(0);
                    stream_needs_packing(stream, extent, 0, limits)
                })
        })
}

fn stream_needs_packing(
    buffer: &VertexStream,
    extent: u64,
    last: u64,
    limits: &wgpu::Limits,
) -> bool {
    let stride = buffer.stride;
    let max_extent = if stride == 0 {
        limits.max_vertex_buffer_array_stride
    } else {
        stride
    };
    extent > u64::from(max_extent)
        || !buffer.byte_offset.is_multiple_of(4)
        || !stride.is_multiple_of(4)
        || u64::from(buffer.byte_offset) + extent + last * u64::from(stride)
            > u64::from(buffer.data.size())
}

pub(super) struct Validated {
    pub strides: [u32; INPUT_SLOTS],
    pub vertices: Range<u64>,
    pub repair: bool,
    pub gather: bool,
}

#[derive(Debug)]
struct Scanned {
    source: Weak<[u8]>,
    bytes: Range<usize>,
    width: IndexWidth,
    restart: bool,
    bounds: Option<(u32, u32)>,
}

#[derive(Default)]
pub(super) struct IndexBounds(Option<Scanned>);

impl IndexBounds {
    fn get(
        &mut self,
        index: &IndexBuffer,
        range: Range<u32>,
        restart: bool,
    ) -> Result<Option<(u32, u32)>> {
        let width = match index.format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        };
        let offset = index.byte_offset as usize;
        let end = |n| {
            (n as usize)
                .checked_mul(width)
                .and_then(|n| offset.checked_add(n))
        };
        let bytes = end(range.start)
            .zip(end(range.end))
            .map(|(a, b)| a..b)
            .filter(|r| offset.is_multiple_of(width) && r.end <= index.data.size() as usize)
            .ok_or(RenderError::InvalidCall)?;
        let Some(data) = index.data.host() else {
            return Ok(
                if let BufferData::Device(memory) = &index.data
                    && memory.is_initial_zero()
                    && !bytes.is_empty()
                {
                    Some((0, 0))
                } else {
                    None
                },
            );
        };
        if let Some(cached) = &self.0
            && std::ptr::addr_eq(cached.source.as_ptr(), Rc::as_ptr(data))
            && cached.bytes == bytes
            && cached.width == index.format
            && cached.restart == restart
        {
            return Ok(cached.bounds);
        }
        let cut = if width == 2 {
            u32::from(u16::MAX)
        } else {
            u32::MAX
        };
        let mut bounds: Option<(u32, u32)> = None;
        for word in data[bytes.clone()].chunks_exact(width) {
            let value = match width {
                2 => u32::from(u16::from_le_bytes(word.try_into().unwrap())),
                _ => u32::from_le_bytes(word.try_into().unwrap()),
            };
            if !restart || value != cut {
                bounds = Some(bounds.map_or((value, value), |(min, max)| {
                    (min.min(value), max.max(value))
                }));
            }
        }
        self.0 = Some(Scanned {
            source: Rc::downgrade(data),
            bytes,
            width: index.format,
            restart,
            bounds,
        });
        Ok(bounds)
    }
}

pub(super) fn strip(topology: Assembly) -> bool {
    matches!(topology, Assembly::LineStrip | Assembly::TriangleStrip)
}

pub(super) fn validate(
    draw: &Draw<'_>,
    limits: &wgpu::Limits,
    scanned: &mut IndexBounds,
    streams: u32,
    may_gather: bool,
) -> Result<Validated> {
    validate_inputs(draw, limits, scanned, streams, may_gather, false)
}

pub(super) fn validate_raw_indirect(
    draw: &Draw<'_>,
    limits: &wgpu::Limits,
    scanned: &mut IndexBounds,
) -> Result<Validated> {
    validate_inputs(draw, limits, scanned, INPUT_SLOTS as u32, false, true)
}

fn validate_inputs(
    draw: &Draw<'_>,
    limits: &wgpu::Limits,
    scanned: &mut IndexBounds,
    streams: u32,
    may_gather: bool,
    raw_indirect: bool,
) -> Result<Validated> {
    let view = draw.viewport;
    let extent = limits.max_texture_dimension_2d as f32;
    let invalid_viewport = ![view.x, view.y, view.width, view.height, view.near, view.far]
        .into_iter()
        .all(f32::is_finite)
        || view.x < 0.
        || view.y < 0.
        || view.width <= 0.
        || view.height <= 0.
        || view.x + view.width > extent
        || view.y + view.height > extent
        || !(0. ..=1.).contains(&view.near)
        || !(view.near..=1.).contains(&view.far);
    if (!draw.pipeline.selects_viewport() && invalid_viewport)
        || draw.range.start > draw.range.end
        || draw.instances.start > draw.instances.end
    {
        return Err(RenderError::InvalidCall);
    }

    let gpu_indices = draw.indices.is_some_and(
        |index| matches!(&index.data, BufferData::Device(memory) if !memory.is_initial_zero()),
    );
    let gather = may_gather && (gpu_indices || needs_strip_gather(draw));
    let pulls_attributes = raw_indirect || draw.geometry.is_some() || draw.tessellation.is_some();
    let mut vertices = if let Some(idx) = draw.indices {
        if u64::from(idx.data.size()).next_multiple_of(4) > limits.max_buffer_size {
            return Err(RenderError::Unsupported);
        }
        if gather || pulls_attributes {
            let alignment = if idx.format == IndexWidth::U16 { 2 } else { 4 };
            if !idx.byte_offset.is_multiple_of(alignment) {
                return Err(RenderError::InvalidCall);
            }
        }
        let bounds = if gather || pulls_attributes {
            None
        } else {
            scanned.get(
                idx,
                draw.range.clone(),
                draw.pipeline.index_cut && strip(draw.pipeline.topology),
            )?
        };
        if let Some((min, max)) = bounds {
            let base = i64::from(draw.base_vertex);
            if i64::from(min) + base < 0 {
                return Err(RenderError::InvalidCall);
            }
            let start =
                u64::try_from(i64::from(min) + base).map_err(|_| RenderError::InvalidCall)?;
            let end = u32::try_from(i64::from(max) + base).map_err(|_| RenderError::InvalidCall)?;
            start..u64::from(end) + 1
        } else {
            0..0
        }
    } else {
        if draw.base_vertex != 0 {
            return Err(RenderError::InvalidCall);
        }
        u64::from(draw.range.start)..u64::from(draw.range.end)
    };

    let inputs = if let Some(tessellation) = draw.tessellation {
        &tessellation.pipeline.inputs
    } else if let Some(geometry) = draw.geometry {
        &geometry.pipeline.inputs
    } else {
        draw.pipeline.inputs()
    };
    let attribute_limit = if pulls_attributes || can_pull_vertices(limits) {
        32
    } else {
        limits.max_vertex_attributes.min(32)
    };
    let mut strides = [0; INPUT_SLOTS];
    let mut locations = 0u32;
    let mut previous = None;
    let mut vertex_capacity = u64::from(u32::MAX) + 1;
    let mut repair = false;
    for (i, input) in inputs.iter().enumerate() {
        let slot = input.slot as usize;
        if slot >= INPUT_SLOTS
            || i >= streams as usize
            || previous.is_some_and(|s| s >= slot)
            || input.attributes.is_empty()
        {
            return Err(RenderError::Unsupported);
        }
        previous = Some(slot);
        let buffer = draw
            .streams
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or(RenderError::InvalidCall)?;
        let stride = buffer.stride;
        if buffer.slot != input.slot
            || buffer.per_instance != input.per_instance
            || stride > limits.max_vertex_buffer_array_stride
            || u64::from(buffer.data.size()).next_multiple_of(4) > limits.max_buffer_size
        {
            return Err(RenderError::InvalidCall);
        }
        let mut extent = 0;
        for a in &input.attributes {
            if a.location >= attribute_limit
                || !a.offset.is_multiple_of(a.format.bytes().min(4))
                || locations & (1 << a.location) != 0
            {
                return Err(RenderError::InvalidCall);
            }
            locations |= 1 << a.location;
            extent = extent.max(
                a.offset
                    .checked_add(a.format.bytes())
                    .ok_or(RenderError::InvalidCall)?,
            );
        }
        let last = if input.per_instance {
            let relative = draw
                .instances
                .end
                .saturating_sub(draw.instances.start)
                .saturating_sub(1);
            let step = draw.pipeline.instance_steps[input.slot as usize];
            u64::from(draw.instances.start + relative.checked_div(step).unwrap_or(0))
        } else {
            vertices.end.saturating_sub(1)
        };
        let first_end = u64::from(buffer.byte_offset) + u64::from(extent);
        let buffer_size = u64::from(buffer.data.size());
        repair |= stream_needs_packing(buffer, u64::from(extent), last, limits);
        if gpu_indices && !input.per_instance && stride != 0 {
            let capacity = buffer_size
                .checked_sub(first_end)
                .map_or(0, |available| available / u64::from(stride) + 1);
            vertex_capacity = vertex_capacity.min(capacity);
        }
        strides[i] = stride;
    }
    if gather {
        vertices.end = u64::from(draw.range.end - draw.range.start);
    } else if gpu_indices {
        vertices.end = vertex_capacity;
    }
    if !gather
        && !pulls_attributes
        && repair
        && gpu_indices
        && inputs.iter().any(|input| {
            !input.per_instance && draw.streams[input.slot as usize].as_ref().unwrap().stride != 0
        })
    {
        return Err(RenderError::Unsupported);
    }
    Ok(Validated {
        strides,
        vertices,
        repair,
        gather,
    })
}
