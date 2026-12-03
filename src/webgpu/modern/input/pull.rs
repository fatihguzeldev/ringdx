use super::Result;
use crate::{
    graphics::{RenderError, modern::Draw},
    webgpu::Renderer,
};

mod cuts;
mod raw;
pub(in crate::webgpu::modern) use raw::RawInputs;
pub(in crate::webgpu) use raw::{InlineArena, RawMode};

#[derive(Default)]
pub(in crate::webgpu::modern) struct State {
    layouts: [Option<wgpu::BindGroupLayout>; 2],
    raw_layouts: [Option<wgpu::BindGroupLayout>; 4],
    raw_cuts: cuts::Cache,
    empty: Option<wgpu::Buffer>,
}

impl State {
    pub(in crate::webgpu::modern) fn layout(
        &mut self,
        device: &wgpu::Device,
        pull_varyings: bool,
    ) -> &wgpu::BindGroupLayout {
        self.layouts[usize::from(pull_varyings)].get_or_insert_with(|| {
            let storage = wgpu::BufferBindingType::Storage { read_only: true };
            let entries = [storage, wgpu::BufferBindingType::Uniform, storage, storage]
                .into_iter()
                .enumerate()
                .map(|(binding, ty)| wgpu::BindGroupLayoutEntry {
                    binding: binding as u32,
                    visibility: if binding == 2 && pull_varyings {
                        wgpu::ShaderStages::VERTEX_FRAGMENT
                    } else {
                        wgpu::ShaderStages::VERTEX
                    },
                    ty: wgpu::BindingType::Buffer {
                        ty,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                })
                .collect::<Vec<_>>();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D packed vertex pull"),
                entries: &entries,
            })
        })
    }
}

impl Renderer {
    pub(in crate::webgpu::modern) fn bind_pulled_inputs(
        &mut self,
        draw: &Draw<'_>,
        remap: Option<&super::pack::OriginalIds>,
        pull_varyings: bool,
    ) -> Result<wgpu::BindGroup> {
        let empty = self
            .modern
            .pull
            .empty
            .get_or_insert_with(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D unused input buffer"),
                    size: 16,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::UNIFORM,
                    mapped_at_creation: false,
                })
            })
            .clone();
        let mut sources = [empty.clone(), empty.clone()];
        let max = self.limits.max_storage_buffer_binding_size;
        for (source, input) in sources.iter_mut().zip(draw.streams) {
            if let Some(stream) = input {
                if u64::from(stream.data.size()).next_multiple_of(4) > max
                    || stream.byte_offset != 0
                {
                    return Err(RenderError::Unsupported);
                }
                *source = match &stream.data {
                    crate::graphics::modern::BufferData::Host(data) => {
                        self.bind_program_buffer(data)?
                    }
                    crate::graphics::modern::BufferData::Device(data) => {
                        self.realize_buffer_memory(data)?
                    }
                };
            }
        }
        let buffers = [
            remap.map_or(&empty, |ids| &ids.indices),
            remap.map_or(&empty, |ids| &ids.bounds),
            &sources[0],
            &sources[1],
        ];
        let entries = std::array::from_fn::<_, 4, _>(|binding| wgpu::BindGroupEntry {
            binding: binding as u32,
            resource: buffers[binding].as_entire_binding(),
        });
        Ok(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D packed vertex inputs"),
            layout: self.modern.pull.layout(&self.device, pull_varyings),
            entries: &entries,
        }))
    }
}
