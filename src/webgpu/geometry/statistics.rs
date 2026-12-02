use super::{Renderer, Result, Scratch, bind, encode, grid, kernel};
use crate::graphics::{PipelineStatistics, RenderError, modern::BufferMemory};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn record_passthrough_statistics(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scopes: &[BufferMemory],
        arguments: &wgpu::Buffer,
        config: [u32; 4],
    ) -> Result<()> {
        if scopes.is_empty() {
            return Ok(());
        }
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D stream-only frontend statistics"),
                contents: bytemuck::bytes_of(&[[0; 4], config]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self
            .geometry
            .passthrough_statistics
            .get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D stream-only frontend statistics",
                    include_str!("statistics.wgsl"),
                    "measure_passthrough",
                    None,
                )
            })
            .clone();
        let layout = pipeline.get_bind_group_layout(0);
        for scope in scopes {
            if scope.size() as usize != PipelineStatistics::SIZE {
                return Err(RenderError::InvalidCall);
            }
            let target = self.realize_buffer_memory(scope)?;
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D stream-only statistics scope"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: arguments.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: target.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: params.as_entire_binding(),
                    },
                ],
            });
            encode(encoder, &pipeline, &group, [1, 1]);
        }
        Ok(())
    }

    pub(super) fn record_geometry_statistics(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scopes: &[BufferMemory],
        scratch: &Scratch,
        draw_arguments: &wgpu::Buffer,
        expansion: [u32; 4],
        frontend: [u32; 4],
    ) -> Result<()> {
        if scopes.is_empty() {
            return Ok(());
        }
        let groups = grid(
            expansion[0],
            self.limits.max_compute_workgroups_per_dimension,
        )?;
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D geometry statistics parameters"),
                contents: bytemuck::bytes_of(&[expansion, frontend]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self
            .geometry
            .statistics
            .get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D geometry pipeline statistics",
                    include_str!("statistics.wgsl"),
                    "measure_geometry",
                    None,
                )
            })
            .clone();
        let layout = pipeline.get_bind_group_layout(0);
        for scope in scopes {
            if scope.size() as usize != PipelineStatistics::SIZE {
                return Err(RenderError::InvalidCall);
            }
            let target = self.realize_buffer_memory(scope)?;
            let group = bind(
                &self.device,
                &layout,
                [
                    &scratch.counts,
                    &scratch.geometry_output,
                    draw_arguments,
                    &target,
                    &params,
                ],
            );
            encode(encoder, &pipeline, &group, groups);
        }
        Ok(())
    }
}
