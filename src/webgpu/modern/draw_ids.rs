use crate::graphics::{RenderError, modern::Draw};
use crate::webgpu::programmable::upload::{Slice, UploadPages};
use std::{
    num::NonZeroU64,
    rc::{Rc, Weak},
};

const SIZE: u64 = 16;

pub(super) struct Binding {
    upload: Option<([u32; 2], Slice)>,
    pub group: wgpu::BindGroup,
}

impl Binding {
    pub(super) fn offset(&self) -> u32 {
        self.upload.as_ref().map_or(0, |(_, slice)| slice.offset)
    }
}

#[derive(Default)]
pub(super) struct Cache {
    layout: Option<wgpu::BindGroupLayout>,
    demand_mesh_layout: Option<wgpu::BindGroupLayout>,
    pages: Option<UploadPages>,
    groups: Vec<(Weak<wgpu::Buffer>, wgpu::BindGroup)>,
    last: Option<Rc<Binding>>,
}

impl Cache {
    pub(super) fn layout(&mut self, device: &wgpu::Device) -> &wgpu::BindGroupLayout {
        self.layout_with_mesh(device, false)
    }

    pub(super) fn layout_with_mesh(
        &mut self,
        device: &wgpu::Device,
        mesh: bool,
    ) -> &wgpu::BindGroupLayout {
        let layout = if mesh {
            &mut self.demand_mesh_layout
        } else {
            &mut self.layout
        };
        layout.get_or_insert_with(|| {
            let entries = [
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(SIZE),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(SIZE),
                    },
                    count: None,
                },
            ];
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D system value offset layout"),
                entries: &entries[..1 + usize::from(mesh)],
            })
        })
    }

    pub(super) fn record(
        &mut self,
        device: &wgpu::Device,
        limits: &wgpu::Limits,
        draw: &Draw<'_>,
        uploaded: &mut u64,
    ) -> Result<Option<Rc<Binding>>, RenderError> {
        let vertex = draw.pipeline.uses_vertex_id();
        let instance = draw.pipeline.uses_instance_id();
        if !(vertex || instance) {
            return Ok(None);
        }
        let first_vertex = if draw.indices.is_some() {
            draw.base_vertex as u32
        } else {
            draw.range.start
        };
        let values = [
            if vertex { first_vertex } else { 0 },
            if instance { draw.instances.start } else { 0 },
        ];
        if let Some(binding) = &self.last
            && binding
                .upload
                .as_ref()
                .is_some_and(|(previous, _)| *previous == values)
        {
            return Ok(Some(binding.clone()));
        }
        let pages = self.pages.get_or_insert_with(|| {
            UploadPages::new(
                wgpu::BufferUsages::UNIFORM,
                limits.min_uniform_buffer_offset_alignment,
            )
        });
        let slice = pages.put(device, bytemuck::bytes_of(&[values[0], values[1], 0, 0]))?;
        *uploaded += SIZE;
        let group = if let Some((_, group)) = self
            .groups
            .iter()
            .find(|(buffer, _)| buffer.as_ptr() == Rc::as_ptr(&slice.buffer))
        {
            group.clone()
        } else {
            self.groups
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
            let layout = self.layout(device);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D draw system values"),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &slice.buffer,
                        offset: 0,
                        size: NonZeroU64::new(SIZE),
                    }),
                }],
            });
            self.groups
                .push((Rc::downgrade(&slice.buffer), group.clone()));
            group
        };
        let binding = Rc::new(Binding {
            upload: Some((values, slice)),
            group,
        });
        self.last = Some(binding.clone());
        Ok(Some(binding))
    }

    pub(super) fn gpu_binding(
        &mut self,
        device: &wgpu::Device,
        values: &wgpu::Buffer,
    ) -> Rc<Binding> {
        self.gpu_binding_with_mesh(device, values, None)
    }

    pub(super) fn gpu_binding_with_mesh(
        &mut self,
        device: &wgpu::Device,
        values: &wgpu::Buffer,
        mesh: Option<&wgpu::Buffer>,
    ) -> Rc<Binding> {
        let entries = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: values.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: mesh.unwrap_or(values).as_entire_binding(),
            },
        ];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D indirect draw system values"),
            layout: self.layout_with_mesh(device, mesh.is_some()),
            entries: &entries[..1 + usize::from(mesh.is_some())],
        });
        Rc::new(Binding {
            upload: None,
            group,
        })
    }

    pub(super) fn flush(&mut self, queue: &crate::webgpu::Queue) {
        if let Some(pages) = &mut self.pages {
            pages.flush(queue);
        }
    }

    pub(super) fn retire(&mut self) {
        if let Some(pages) = &mut self.pages {
            pages.retire();
            self.groups.retain(|(buffer, _)| buffer.strong_count() != 0);
        }
    }
}
