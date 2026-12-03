use super::{Renderer, Result, storage_range_at_alignment};
use crate::{
    graphics::{RenderError, modern::StorageView},
    shaders::dxbc::{PackedUavs, StorageUse, UAV_SLOTS},
};

#[derive(Clone, Copy)]
pub(in crate::webgpu) enum Owner {
    Compute,
    Graphics,
}

pub(in crate::webgpu) struct WritablePlan {
    pub layout: PackedUavs,
    size: Vec<u64>,
    slots: [Option<Region>; UAV_SLOTS],
}

#[derive(Clone, Copy)]
struct Region {
    bank: usize,
    start: u64,
    offset: u64,
    bytes: u64,
    bounds: [u32; 4],
    bounds_index: usize,
}

impl WritablePlan {
    pub fn prepare(
        writes: impl Iterator<Item = StorageUse>,
        views: &[Option<StorageView>],
        limits: &wgpu::Limits,
        available: u32,
    ) -> Result<Self> {
        let mut writes = writes.peekable();
        if writes.peek().is_none() {
            return Ok(Self {
                layout: PackedUavs {
                    banks: [0; UAV_SLOTS],
                    count: 0,
                },
                size: Vec::new(),
                slots: [None; UAV_SLOTS],
            });
        }
        let available = available as usize;
        if available == 0 {
            return Err(RenderError::Unsupported);
        }
        let limit = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
            .min(u64::from(u32::MAX) * 4);
        let mut spans = Vec::new();
        for usage in writes {
            let slot = usage.slot as usize;
            let Some(view) = views.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let (offset, bytes, bounds) = storage_range_at_alignment(view, usage.access, 4)?;
            if bytes > limit {
                return Err(RenderError::Unsupported);
            }
            spans.push((slot, offset, bytes, bounds, usage.bounds_index() as usize));
        }
        spans.sort_unstable_by_key(|&(slot, _, bytes, _, _)| (std::cmp::Reverse(bytes), slot));
        let mut result = Self {
            layout: PackedUavs {
                banks: [0; UAV_SLOTS],
                count: 1,
            },
            size: vec![0],
            slots: [None; UAV_SLOTS],
        };
        for (slot, offset, bytes, mut bounds, bounds_index) in spans {
            let best = result
                .size
                .iter()
                .enumerate()
                .filter(|(_, end)| **end <= limit - bytes)
                .max_by_key(|(_, end)| **end);
            let (bank, start) = if let Some((index, end)) = best {
                (index, *end)
            } else if result.size.len() < available {
                let index = result.size.len();
                result.size.push(0);
                (index, 0)
            } else {
                return Err(RenderError::Unsupported);
            };
            result.size[bank] = start + bytes;
            result.layout.banks[slot] = bank as u8;
            bounds[0] += (start / 4) as u32;
            result.slots[slot] = Some(Region {
                bank,
                start,
                offset,
                bytes,
                bounds,
                bounds_index,
            });
        }
        result.layout.count = result.size.len() as u8;
        Ok(result)
    }

    pub(super) fn transfer_bytes(&self) -> u64 {
        // Every occupied byte is gathered before execution and scattered back.
        self.size.iter().sum::<u64>() * 2
    }

    pub fn bind(
        &self,
        renderer: &mut Renderer,
        owner: Owner,
        views: &[Option<StorageView>],
        bounds: &mut [[u32; 4]],
    ) -> Result<Arena> {
        let mut buffers = Vec::new();
        let limit = renderer
            .limits
            .max_storage_buffer_binding_size
            .min(renderer.limits.max_buffer_size);
        for (index, &size) in self.size.iter().enumerate() {
            let size = size.max(4);
            let scratch = match owner {
                Owner::Compute => &mut renderer.compute.writable_scratch,
                Owner::Graphics => &mut renderer.software.writable_scratch,
            };
            if scratch.len() <= index {
                scratch.push(None);
            }
            let cached = &mut scratch[index];
            if cached.as_ref().is_none_or(|buffer| buffer.size() < size) {
                *cached = Some(renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D writable buffer arena"),
                    size: size.next_power_of_two().min(limit & !3),
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let buffer = cached.as_ref().unwrap().clone();
            buffers.push((buffer, size));
        }
        let mut copies = Vec::new();
        for (slot, region) in self.slots.iter().enumerate() {
            if let Some(region) = region {
                let buffer =
                    renderer.realize_buffer_memory(&views[slot].as_ref().unwrap().buffer)?;
                bounds[region.bounds_index] = region.bounds;
                copies.push((buffer, *region));
            }
        }
        Ok(Arena { buffers, copies })
    }
}

pub(in crate::webgpu) struct Arena {
    buffers: Vec<(wgpu::Buffer, u64)>,
    copies: Vec<(wgpu::Buffer, Region)>,
}

impl Arena {
    pub fn banks(&self) -> &[(wgpu::Buffer, u64)] {
        &self.buffers
    }

    pub fn copy(&self, encoder: &mut wgpu::CommandEncoder, gather: bool) {
        for (resource, region) in &self.copies {
            let arena = &self.buffers[region.bank].0;
            let (src, src_offset, dst, dst_offset) = if gather {
                (resource, region.offset, arena, region.start)
            } else {
                (arena, region.start, resource, region.offset)
            };
            encoder.copy_buffer_to_buffer(src, src_offset, dst, dst_offset, region.bytes);
        }
    }
}
