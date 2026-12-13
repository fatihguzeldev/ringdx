//! Sampler feedback stays in device memory across clears, dispatches,
//! transcodes and texture copies. Only explicit mappings publish CPU data.
use super::{Renderer, Result, predication::Arguments};
use crate::graphics::{
    RenderError,
    modern::{FeedbackTranscode, Predicate},
};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn encode_feedback(
        &mut self,
        request: FeedbackTranscode<'_>,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let r = request;
        let [x, y] = r.map_origin;
        let [w, h] = r.extent;
        if w == 0
            || h == 0
            || w > r.byte_pitch
            || r.map.id() == r.decoded.id()
            || x.checked_add(w).is_none_or(|end| end > r.map_pitch)
            || y.checked_add(h).is_none()
            || r.map.tiled_resource().is_some()
            || r.decoded.tiled_resource().is_some()
        {
            return Err(RenderError::InvalidCall);
        }
        let count = u64::from(y + h - 1) * u64::from(r.map_pitch) + u64::from(x + w);
        let words = if r.min_mip { count } else { count.div_ceil(32) };
        let end =
            u64::from(r.byte_offset) + u64::from(h - 1) * u64::from(r.byte_pitch) + u64::from(w);
        if words + u64::from(r.map_word) > u64::from(r.map.size() / 4)
            || end > u64::from(r.decoded.size())
        {
            return Err(RenderError::InvalidCall);
        }
        let grid = [w.div_ceil(8), h.div_ceil(8), 1];
        if grid[0].max(grid[1]) > self.limits.max_compute_workgroups_per_dimension
            || u64::from(r.map.size().max(r.decoded.size())).next_multiple_of(4)
                > self.limits.max_storage_buffer_binding_size
        {
            return Err(RenderError::Unsupported);
        }
        let map = self.realize_buffer_memory(r.map)?;
        let bytes = self.realize_buffer_memory(r.decoded)?;
        self.flush()?;
        let guard = predicate
            .map(|test| self.guard_arguments(test, Arguments::Direct(&grid)))
            .transpose()?;
        let pipeline = self.modern_buffers.feedback.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::include_wgsl!("feedback.wgsl"));
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Sampler feedback transcode"),
                    layout: None,
                    module: &module,
                    entry_point: Some("transcode"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Sampler feedback plane"),
                contents: bytemuck::bytes_of(&[
                    [x, y, w, h],
                    [r.map_word, r.map_pitch, r.min_mip as u32, r.encode as u32],
                    [r.byte_offset, r.byte_pitch, 0, 0],
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Sampler feedback map and decoded bytes"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: map.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: bytes.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(args) = guard {
                pass.dispatch_workgroups_indirect(&args, 0);
            } else {
                pass.dispatch_workgroups(grid[0], grid[1], 1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.mark_buffer_memory_written(if r.encode { r.map } else { r.decoded });
        Ok(())
    }
}
