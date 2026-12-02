use super::{BOUNDS_COUNT, BoundBuffer, Renderer, Result, storage_copy_range, storage_range};
use crate::{
    graphics::{RenderError, modern::StorageView},
    shaders::dxbc::{CAPTURE_SRV_ARENA_BINDING, ResourceStage, StorageUse},
};
use std::collections::HashMap;

pub(super) struct Arena {
    buffer: wgpu::Buffer,
    size: u64,
    copies: Vec<Copy>,
}

struct Copy {
    source: wgpu::Buffer,
    offset: u64,
    destination: u64,
    size: u64,
}

impl Arena {
    pub(super) fn binding(&self) -> BoundBuffer {
        BoundBuffer {
            binding: CAPTURE_SRV_ARENA_BINDING,
            buffer: self.buffer.clone(),
            offset: 0,
            size: self.size,
        }
    }

    pub(super) fn gather(&self, encoder: &mut wgpu::CommandEncoder) {
        for copy in &self.copies {
            encoder.copy_buffer_to_buffer(
                &copy.source,
                copy.offset,
                &self.buffer,
                copy.destination,
                copy.size,
            );
        }
    }
}

impl Renderer {
    pub(super) fn compute_buffer_arena(
        &mut self,
        stage: ResourceStage,
        declarations: impl Iterator<Item = StorageUse>,
        views: &[Option<StorageView>],
        constants: Vec<(wgpu::Buffer, u64)>,
        bounds: &mut [[u32; 4]; BOUNDS_COUNT],
    ) -> Result<Arena> {
        let mut copies = Vec::with_capacity(constants.len());
        let mut packed = HashMap::new();
        let limit = self
            .limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size);
        let mut bytes = 0u64;
        for (source, size) in constants {
            copies.push(Copy {
                source,
                offset: 0,
                destination: bytes,
                size,
            });
            bytes += size;
        }
        for declaration in declarations {
            let slot = declaration.slot as usize;
            let Some(view) = views.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let (_, _, mut range) = storage_range(view, declaration.access, &self.limits)?;
            let (offset, size) = storage_copy_range(view);
            let key = (view.buffer.id(), offset, size);
            if let Some(&existing) = packed.get(&key) {
                range[0] = existing;
                bounds[slot] = range;
                continue;
            }
            let next = bytes + size;
            if next > limit || u32::try_from(next / 4).is_err() {
                return Err(RenderError::Unsupported);
            }
            range[0] = (bytes / 4) as u32;
            packed.insert(key, range[0]);
            bounds[slot] = range;
            copies.push(Copy {
                source: self.realize_buffer_memory(&view.buffer)?,
                offset,
                destination: bytes,
                size,
            });
            bytes = next;
        }
        let bytes = bytes.max(4);
        if bytes > limit || CAPTURE_SRV_ARENA_BINDING >= self.limits.max_bindings_per_bind_group {
            return Err(RenderError::Unsupported);
        }
        let lane = match stage {
            ResourceStage::Compute => 0,
            ResourceStage::Geometry => 1,
            ResourceStage::Hull => 2,
            ResourceStage::Domain => 3,
            _ => unreachable!("buffer arena for a compute pipeline"),
        };
        let scratch = &mut self.compute.buffer_srvs[lane];
        if scratch.as_ref().is_none_or(|buffer| buffer.size() < bytes) {
            *scratch = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D compute buffer SRV arena"),
                size: bytes.next_power_of_two().min(limit & !3),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        Ok(Arena {
            buffer: scratch.as_ref().unwrap().clone(),
            size: bytes,
            copies,
        })
    }
}
