use crate::{
    graphics::{RenderError, modern::Draw},
    shaders::dxbc::{
        BUFFER_SRV_SLOTS, PIXEL_UAV_BINDING_BASE, PIXEL_UAV_BOUNDS_BINDING, StorageAccess,
    },
    webgpu::{
        Renderer, Result,
        compute::{COUNTER_BYTES, storage_copy_range, storage_range},
    },
};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) struct Arena {
    pub(super) words: wgpu::Buffer,
    bounds: wgpu::Buffer,
    transfers: Vec<Transfer>,
}

struct Transfer {
    resource: wgpu::Buffer,
    offset: u64,
    size: u64,
    base: u64,
    writable: bool,
}

impl Arena {
    pub(in crate::webgpu) fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 2] {
        [
            wgpu::BindGroupEntry {
                binding: PIXEL_UAV_BINDING_BASE,
                resource: self.words.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: PIXEL_UAV_BOUNDS_BINDING,
                resource: self.bounds.as_entire_binding(),
            },
        ]
    }

    pub(super) fn transfer(&self, encoder: &mut wgpu::CommandEncoder, gather: bool) {
        for range in &self.transfers {
            if gather {
                encoder.copy_buffer_to_buffer(
                    &range.resource,
                    range.offset,
                    &self.words,
                    range.base,
                    range.size,
                );
            } else if range.writable {
                encoder.copy_buffer_to_buffer(
                    &self.words,
                    range.base,
                    &range.resource,
                    range.offset,
                    range.size,
                );
            }
        }
    }
}

impl Renderer {
    pub(super) fn software_buffer_arena(&mut self, draw: &Draw<'_>) -> Result<Arena> {
        let mut metadata = [[0u32; 4]; BUFFER_SRV_SLOTS + 8];
        let mut transfers = Vec::new();
        let limit = self
            .limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size);
        // Hidden UAV counters and view elements occupy disjoint portions of a single binding.
        let mut end = COUNTER_BYTES;
        for usage in draw.pipeline.buffer_srvs[1]
            .iter()
            .chain(&draw.pipeline.pixel_uavs)
        {
            let writable = usage.access == StorageAccess::ReadWrite;
            let views = if writable {
                draw.pixel_uavs
            } else {
                draw.buffer_srvs[1]
            };
            let Some(view) = views.get(usage.slot as usize).and_then(Option::as_ref) else {
                continue;
            };
            let (_, _, mut bounds) = storage_range(view, usage.access, &self.limits)?;
            let base = end;
            let (offset, size) = storage_copy_range(view);
            end += size;
            if end > limit || u32::try_from(end / 4).is_err() {
                return Err(RenderError::Unsupported);
            }
            bounds[0] = (base / 4) as u32;
            metadata[usage.bounds_index() as usize] = bounds;
            transfers.push(Transfer {
                resource: self.realize_buffer_memory(&view.buffer)?,
                offset,
                size,
                base,
                writable,
            });
        }
        if PIXEL_UAV_BOUNDS_BINDING >= self.limits.max_bindings_per_bind_group
            || size_of_val(&metadata) as u64 > self.limits.max_uniform_buffer_binding_size
            || end > limit
        {
            return Err(RenderError::Unsupported);
        }
        let scratch = &mut self.software.buffer_arena;
        if scratch.as_ref().is_none_or(|buffer| buffer.size() < end) {
            *scratch = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D software pixel buffer arena"),
                size: end.next_power_of_two().min(limit & !3),
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let bounds = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D software pixel buffer ranges"),
                contents: bytemuck::cast_slice(&metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(Arena {
            words: scratch.as_ref().unwrap().clone(),
            bounds,
            transfers,
        })
    }
}
