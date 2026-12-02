use super::{BoundBuffer, Renderer, Result, buffer_layout, storage_range};
use crate::{
    graphics::{RenderError, modern::StorageView},
    shaders::dxbc::{
        BUFFER_SRV_SLOTS, EXTENDED_STAGE_SRV_GROUP, STORAGE_BOUNDS_BINDING, StorageUse,
    },
};
use std::num::NonZeroU64;
use wgpu::{BufferBindingType, util::DeviceExt};

pub(in crate::webgpu) const GROUP: u32 = EXTENDED_STAGE_SRV_GROUP;
const BOUNDS_BYTES: u64 = BUFFER_SRV_SLOTS as u64 * 16;

pub(in crate::webgpu) fn validate(
    limits: &wgpu::Limits,
    declarations: &[StorageUse],
    other_storage: u32,
) -> Result<()> {
    if other_storage + declarations.len() as u32 > limits.max_storage_buffers_per_shader_stage
        || !declarations.is_empty()
            && (limits.max_bind_groups <= GROUP
                || STORAGE_BOUNDS_BINDING >= limits.max_bindings_per_bind_group
                || BOUNDS_BYTES > limits.max_uniform_buffer_binding_size)
    {
        return Err(RenderError::Unsupported);
    }
    Ok(())
}

pub(in crate::webgpu) fn layout(
    device: &wgpu::Device,
    declarations: &[StorageUse],
) -> Option<wgpu::BindGroupLayout> {
    if declarations.is_empty() {
        return None;
    }
    let mut entries: Vec<_> = declarations
        .iter()
        .map(|buffer| {
            buffer_layout(
                buffer.binding(),
                BufferBindingType::Storage { read_only: true },
                4,
            )
        })
        .collect();
    entries.push(buffer_layout(
        STORAGE_BOUNDS_BINDING,
        BufferBindingType::Uniform,
        BOUNDS_BYTES,
    ));
    Some(
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D graphics buffer SRVs"),
            entries: &entries,
        }),
    )
}

impl Renderer {
    pub(in crate::webgpu) fn stage_buffer_srvs(
        &mut self,
        layout: &wgpu::BindGroupLayout,
        declarations: &[StorageUse],
        views: &[Option<StorageView>],
    ) -> Result<wgpu::BindGroup> {
        let mut bounds = [[0; 4]; BUFFER_SRV_SLOTS];
        let mut buffers = Vec::with_capacity(declarations.len());
        for declaration in declarations {
            let slot = declaration.slot as usize;
            let (buffer, offset, size) =
                if let Some(view) = views.get(slot).and_then(Option::as_ref) {
                    let (offset, size, range) = storage_range(view, &self.limits)?;
                    bounds[slot] = range;
                    (self.realize_buffer_memory(&view.buffer)?, offset, size)
                } else {
                    // All null SRVs share one inert backing; each declared range has length zero.
                    let buffer = self
                        .compute
                        .null_storage
                        .entry(STORAGE_BOUNDS_BINDING)
                        .or_insert_with(|| {
                            self.device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("Direct3D unbound shader buffer"),
                                size: 4,
                                usage: wgpu::BufferUsages::STORAGE,
                                mapped_at_creation: false,
                            })
                        });
                    (buffer.clone(), 0, 4)
                };
            buffers.push(BoundBuffer {
                binding: declaration.binding(),
                buffer,
                offset,
                size,
            });
        }
        let range = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D graphics buffer SRV ranges"),
                contents: bytemuck::cast_slice(&bounds),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let mut entries: Vec<_> = buffers
            .iter()
            .map(|buffer| wgpu::BindGroupEntry {
                binding: buffer.binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer.buffer,
                    offset: buffer.offset,
                    size: NonZeroU64::new(buffer.size),
                }),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: STORAGE_BOUNDS_BINDING,
            resource: range.as_entire_binding(),
        });
        Ok(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D graphics buffer SRVs"),
            layout,
            entries: &entries,
        }))
    }
}
