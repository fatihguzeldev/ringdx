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
    let mut entries = Vec::new();
    extend_layout(
        &mut entries,
        declarations,
        [14, STORAGE_BOUNDS_BINDING],
        wgpu::ShaderStages::COMPUTE,
    );
    Some(
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D graphics buffer SRVs"),
            entries: &entries,
        }),
    )
}

pub(in crate::webgpu) fn extend_layout(
    entries: &mut Vec<wgpu::BindGroupLayoutEntry>,
    declarations: &[StorageUse],
    [base, bounds]: [u32; 2],
    visibility: wgpu::ShaderStages,
) {
    if declarations.is_empty() {
        return;
    }
    entries.extend(declarations.iter().map(|buffer| {
        let mut entry = buffer_layout(
            base + buffer.slot,
            BufferBindingType::Storage { read_only: true },
            4,
        );
        entry.visibility = visibility;
        entry
    }));
    let mut entry = buffer_layout(bounds, BufferBindingType::Uniform, BOUNDS_BYTES);
    entry.visibility = visibility;
    entries.push(entry);
}

pub(in crate::webgpu) struct BufferSrvs {
    buffers: Vec<BoundBuffer>,
    bounds: wgpu::Buffer,
    bounds_binding: u32,
}

impl BufferSrvs {
    pub(in crate::webgpu) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.buffers
            .iter()
            .map(|buffer| wgpu::BindGroupEntry {
                binding: buffer.binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer.buffer,
                    offset: buffer.offset,
                    size: NonZeroU64::new(buffer.size),
                }),
            })
            .chain(std::iter::once(wgpu::BindGroupEntry {
                binding: self.bounds_binding,
                resource: self.bounds.as_entire_binding(),
            }))
    }
}

impl Renderer {
    pub(in crate::webgpu) fn stage_buffer_srvs(
        &mut self,
        layout: &wgpu::BindGroupLayout,
        declarations: &[StorageUse],
        views: &[Option<StorageView>],
    ) -> Result<wgpu::BindGroup> {
        let bindings =
            self.buffer_srv_resources(declarations, views, [14, STORAGE_BOUNDS_BINDING])?;
        let entries: Vec<_> = bindings.entries().collect();
        Ok(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D graphics buffer SRVs"),
            layout,
            entries: &entries,
        }))
    }

    pub(in crate::webgpu) fn buffer_srv_resources(
        &mut self,
        declarations: &[StorageUse],
        views: &[Option<StorageView>],
        [base, bounds_binding]: [u32; 2],
    ) -> Result<BufferSrvs> {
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
                binding: base + declaration.slot,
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
        Ok(BufferSrvs {
            buffers,
            bounds: range,
            bounds_binding,
        })
    }
}
