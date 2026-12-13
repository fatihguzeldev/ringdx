use super::{Renderer, Result};
use crate::graphics::{RenderError, modern::Predicate};
use wgpu::util::DeviceExt;

mod clear;
mod samples;
mod transfer;
pub(super) use clear::Pipelines as ClearPipelines;
pub(super) use samples::Pipelines as SampleCopyPipelines;

pub(super) enum ClearColor {
    Float([f32; 4]),
    Integer([u32; 4]),
}

pub(super) enum Arguments<'a> {
    Direct(&'a [u32]),
    Indirect {
        buffer: &'a wgpu::Buffer,
        offset: u64,
        count: u32,
    },
}

impl Renderer {
    pub(super) fn guard_arguments(
        &mut self,
        predicate: &Predicate,
        arguments: Arguments<'_>,
    ) -> Result<wgpu::Buffer> {
        self.flush()?;
        let (scope, value) = predicate.gpu_scope();
        let scope = self.realize_buffer_memory(scope)?;
        let source;
        let (buffer, offset, start, count) = match arguments {
            Arguments::Direct(words) => {
                source = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Direct3D predicated direct arguments"),
                        contents: bytemuck::cast_slice(words),
                        usage: wgpu::BufferUsages::STORAGE,
                    });
                (&source, 0, 0, words.len() as u32)
            }
            Arguments::Indirect {
                buffer,
                offset,
                count,
            } => {
                let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
                let base = offset / alignment * alignment;
                let start = ((offset - base) / 4) as u32;
                (buffer, base, start, count)
            }
        };
        let source_bytes = u64::from(start + count) * 4;
        if count == 0 || offset + source_bytes > buffer.size() {
            return Err(RenderError::InvalidCall);
        }
        let guarded = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D predicated indirect arguments"),
            size: u64::from(count) * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D predicate comparison and argument range"),
                contents: bytemuck::bytes_of(&[u32::from(value), start, count, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.predicate_arguments.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Direct3D indirect predicate"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("predication.wgsl").into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Direct3D predicated command arguments"),
                    layout: None,
                    module: &module,
                    entry_point: Some("guard_arguments"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D predicated arguments resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scope.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset,
                        size: std::num::NonZeroU64::new(source_bytes),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: guarded.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(guarded)
    }
}
