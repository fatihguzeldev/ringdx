use super::{Renderer, Result, Workgroups};
use crate::graphics::{PipelineStatistics, RenderError, modern::BufferMemory};
use wgpu::util::DeviceExt;

pub(super) struct Command {
    pipeline: wgpu::ComputePipeline,
    arguments: wgpu::Buffer,
    source: Option<(wgpu::Buffer, u64)>,
    groups: Vec<wgpu::BindGroup>,
}

impl Command {
    pub(super) fn prepare(
        renderer: &mut Renderer,
        workgroups: &Workgroups,
        workgroup_size: u32,
        scopes: &[BufferMemory],
    ) -> Result<Option<Self>> {
        if scopes.is_empty() {
            return Ok(None);
        }
        let (groups, source) = match workgroups {
            Workgroups::Direct(groups) => (*groups, None),
            Workgroups::Indirect { buffer, offset } => ([0; 3], Some((buffer.clone(), *offset))),
        };
        let [x, y, z] = groups;
        let arguments = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D measured compute arguments"),
                contents: bytemuck::bytes_of(&[x, y, z, workgroup_size]),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
        let pipeline = renderer
            .compute
            .statistics
            .get_or_insert_with(|| {
                let module = renderer
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Direct3D dispatch invocation counts"),
                        source: wgpu::ShaderSource::Wgsl(include_str!("statistics.wgsl").into()),
                    });
                renderer
                    .device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D dispatch invocation counts"),
                        layout: None,
                        module: &module,
                        entry_point: Some("add_compute_invocations"),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            })
            .clone();
        let layout = pipeline.get_bind_group_layout(0);
        let mut groups = Vec::new();
        groups
            .try_reserve_exact(scopes.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for scope in scopes {
            if scope.size() as usize != PipelineStatistics::SIZE {
                return Err(RenderError::InvalidCall);
            }
            let target = renderer.realize_buffer_memory(scope)?;
            groups.push(
                renderer
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Direct3D dispatch statistics scope"),
                        layout: &layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: arguments.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: target.as_entire_binding(),
                            },
                        ],
                    }),
            );
        }
        Ok(Some(Self {
            pipeline,
            arguments,
            source,
            groups,
        }))
    }

    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some((source, offset)) = &self.source {
            encoder.copy_buffer_to_buffer(source, *offset, &self.arguments, 0, 12);
        }
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        for group in &self.groups {
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
    }
}
