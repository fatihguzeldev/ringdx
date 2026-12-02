use super::{Renderer, Result, bind, encode, kernel};
use crate::graphics::{PipelineStatistics, RenderError, modern::BufferMemory};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn measure_hull_bounds(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        words: [u32; 4],
        draw_count: &wgpu::Buffer,
        corners: u32,
    ) -> wgpu::Buffer {
        let config = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D measured hull constants"),
                contents: bytemuck::bytes_of(&words),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE,
            });
        let corners = self.tessellation_uniform(&[corners, 0, 0, 0]);
        let pipeline = self
            .tessellation
            .limit_measured_hull
            .get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D bound measured hull",
                    include_str!("statistics.wgsl"),
                    "limit_hull",
                    None,
                )
            });
        let group = bind(
            &self.device,
            &pipeline.get_bind_group_layout(0),
            [draw_count, &config, &corners],
        );
        encode(encoder, pipeline, &group, [1, 1]);
        config
    }

    pub(super) fn record_tessellation_statistics(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scopes: &[BufferMemory],
        hull_config: &wgpu::Buffer,
        domain_config: &wgpu::Buffer,
        params: &wgpu::Buffer,
    ) -> Result<()> {
        if scopes.is_empty() {
            return Ok(());
        }
        let pipeline = self
            .tessellation
            .statistics
            .get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D measured hull and domain invocations",
                    include_str!("statistics.wgsl"),
                    "count_tessellation",
                    None,
                )
            })
            .clone();
        for scope in scopes {
            if scope.size() as usize != PipelineStatistics::SIZE {
                return Err(RenderError::InvalidCall);
            }
            let target = self.realize_buffer_memory(scope)?;
            super::dispatch_slots(
                &self.device,
                encoder,
                &pipeline,
                [
                    (3, hull_config),
                    (4, domain_config),
                    (5, params),
                    (6, &target),
                ],
                [1, 1],
            );
        }
        Ok(())
    }
}
