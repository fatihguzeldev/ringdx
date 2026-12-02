use super::super::{Renderer, Result};
use crate::{
    graphics::{
        RenderError,
        modern::{BufferData, Draw, StorageView},
    },
    shaders::dxbc::{PIXEL_UAV_BINDING_BASE, PIXEL_UAV_BOUNDS_BINDING, StorageUse},
};
use wgpu::util::DeviceExt;

const BOUNDS_BYTES: u64 = 8 * 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    memory: u64,
    offset: u32,
    size: u32,
}

pub(super) fn keys(usages: &[StorageUse], views: &[Option<StorageView>]) -> [Option<Key>; 8] {
    let mut result = [None; 8];
    for usage in usages {
        if let Some(view) = views.get(usage.slot as usize).and_then(Option::as_ref) {
            result[usage.slot as usize] = Some(Key {
                memory: view.buffer.id(),
                offset: view.offset,
                size: view.size,
            });
        }
    }
    result
}

pub(super) fn layout(entries: &mut Vec<wgpu::BindGroupLayoutEntry>, usages: &[StorageUse]) {
    if usages.is_empty() {
        return;
    }
    entries.extend(usages.iter().map(|usage| wgpu::BindGroupLayoutEntry {
        binding: PIXEL_UAV_BINDING_BASE + usage.slot,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(4),
        },
        count: None,
    }));
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: PIXEL_UAV_BOUNDS_BINDING,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(BOUNDS_BYTES),
        },
        count: None,
    });
}

fn range(view: &StorageView, limits: &wgpu::Limits) -> Result<(u32, u32)> {
    if !view.offset.is_multiple_of(4)
        || !view.size.is_multiple_of(4)
        || view.size == 0
        || view
            .offset
            .checked_add(view.size)
            .is_none_or(|end| end > view.buffer.size())
    {
        return Err(RenderError::InvalidCall);
    }
    let alignment = limits.min_storage_buffer_offset_alignment;
    let base = view.offset / alignment * alignment;
    let size = (view.offset - base) + view.size;
    if u64::from(size) > limits.max_storage_buffer_binding_size {
        return Err(RenderError::Unsupported);
    }
    Ok((base, size))
}

impl Renderer {
    pub(in crate::webgpu) fn prepare_pixel_uavs(&mut self, draw: &Draw<'_>) -> Result<()> {
        if draw.pipeline.pixel_uavs.is_empty() {
            return Ok(());
        }
        if PIXEL_UAV_BOUNDS_BINDING >= self.limits.max_bindings_per_bind_group
            || BOUNDS_BYTES > self.limits.max_uniform_buffer_binding_size
            || self.limits.max_bind_groups <= crate::shaders::dxbc::SAMPLED_RESOURCE_GROUP
        {
            return Err(RenderError::Unsupported);
        }
        let mut ids = [None; 8];
        for usage in &draw.pipeline.pixel_uavs {
            let slot = usage.slot as usize;
            let Some(view) = draw.pixel_uavs.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let id = view.buffer.id();
            let aliased = |data: &BufferData| match data {
                BufferData::Device(buffer) => id == buffer.id(),
                BufferData::Host(_) => false,
            };
            range(view, &self.limits)?;
            if ids.contains(&Some(id))
                || draw
                    .streams
                    .iter()
                    .flatten()
                    .any(|stream| aliased(&stream.data))
                || draw.indices.is_some_and(|indices| aliased(&indices.data))
                || draw
                    .constants
                    .iter()
                    .flat_map(|slots| slots.iter().flatten())
                    .any(aliased)
            {
                return Err(RenderError::InvalidCall);
            }
            ids[slot] = Some(id);
        }
        self.flush()?;
        for usage in &draw.pipeline.pixel_uavs {
            if let Some(view) = draw
                .pixel_uavs
                .get(usage.slot as usize)
                .and_then(Option::as_ref)
            {
                self.realize_buffer_memory(&view.buffer)?;
            }
        }
        Ok(())
    }

    pub(in crate::webgpu) fn mark_pixel_uavs(&mut self, draw: &Draw<'_>) {
        for usage in &draw.pipeline.pixel_uavs {
            if let Some(view) = draw
                .pixel_uavs
                .get(usage.slot as usize)
                .and_then(Option::as_ref)
            {
                self.mark_buffer_memory_written(&view.buffer);
            }
        }
    }

    pub(super) fn pixel_uav_resources(
        &mut self,
        usages: &[StorageUse],
        views: &[Option<StorageView>],
    ) -> Result<Option<Resources>> {
        if usages.is_empty() {
            return Ok(None);
        }
        let mut metadata = [[0u32; 4]; 8];
        let mut buffers = Vec::with_capacity(usages.len());
        let mut null = None;
        for usage in usages {
            let slot = usage.slot as usize;
            let (buffer, base, size) = if let Some(view) = views.get(slot).and_then(Option::as_ref)
            {
                let (base, size) = range(view, &self.limits)?;
                metadata[slot] = [(view.offset - base) / 4, view.size / 4, 0, 0];
                (self.realize_buffer_memory(&view.buffer)?, base, size)
            } else {
                let buffer = null.get_or_insert_with(|| {
                    self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Unbound Direct3D pixel UAV"),
                        size: u64::from(self.limits.min_storage_buffer_offset_alignment) * 8,
                        usage: wgpu::BufferUsages::STORAGE,
                        mapped_at_creation: false,
                    })
                });
                (
                    buffer.clone(),
                    slot as u32 * self.limits.min_storage_buffer_offset_alignment,
                    4,
                )
            };
            buffers.push((
                PIXEL_UAV_BINDING_BASE + usage.slot,
                buffer,
                base.into(),
                size.into(),
            ));
        }
        let metadata = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D pixel UAV range metadata"),
                contents: bytemuck::bytes_of(&metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(Some(Resources { buffers, metadata }))
    }
}

pub(super) struct Resources {
    buffers: Vec<(u32, wgpu::Buffer, u64, u64)>,
    metadata: wgpu::Buffer,
}

impl Resources {
    pub(super) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.buffers
            .iter()
            .map(|(binding, buffer, offset, size)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: *offset,
                    size: wgpu::BufferSize::new(*size),
                }),
            })
            .chain(std::iter::once(wgpu::BindGroupEntry {
                binding: PIXEL_UAV_BOUNDS_BINDING,
                resource: self.metadata.as_entire_binding(),
            }))
    }
}
