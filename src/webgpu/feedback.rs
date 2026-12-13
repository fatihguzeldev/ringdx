//! Sampler feedback stays in device memory across clears, dispatches,
//! transcodes and texture copies. Only explicit mappings publish CPU data.
use super::{Renderer, Result, predication::Arguments};
use crate::graphics::{
    RenderError,
    modern::{FeedbackPlane, FeedbackTranscode, Predicate},
};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn feedback_bindings(
        &self,
        plane: FeedbackPlane,
    ) -> Result<[std::ops::Range<u64>; 2]> {
        let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
        let ranges = plane
            .byte_ranges()
            .ok_or(RenderError::InvalidCall)?
            .map(|range| {
                let start = u64::from(range.start);
                start - start % alignment..u64::from(range.end).next_multiple_of(4)
            });
        if plane
            .extent
            .into_iter()
            .any(|n| n.div_ceil(8) > self.limits.max_compute_workgroups_per_dimension)
            || ranges
                .iter()
                .any(|r| r.end - r.start > self.limits.max_storage_buffer_binding_size)
        {
            return Err(RenderError::Unsupported);
        }
        Ok(ranges)
    }

    pub(super) fn encode_feedback(
        &mut self,
        request: FeedbackTranscode<'_>,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let r = request.plane;
        let [x, y] = r.map_origin;
        let [w, h] = r.extent;
        let [opaque, decoded] = self.feedback_bindings(r)?;
        if request.map.id() == request.decoded.id()
            || request.map.tiled_resource().is_some()
            || request.decoded.tiled_resource().is_some()
            || r.byte_ranges()
                .is_none_or(|[a, b]| a.end > request.map.size() || b.end > request.decoded.size())
        {
            return Err(RenderError::InvalidCall);
        }
        let grid = [w.div_ceil(8), h.div_ceil(8), 1];
        let map = self.realize_buffer_memory(request.map)?;
        let bytes = self.realize_buffer_memory(request.decoded)?;
        self.flush()?;
        let guard = predicate
            .map(|test| self.guard_arguments(test, Arguments::Direct(&grid)))
            .transpose()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let [size, layout] = request
            .map
            .feedback_layout()
            .ok_or(RenderError::InvalidCall)?;
        if request.encode && r.min_mip {
            // Encoding replaces the entire MinMip slice. Clear it before
            // multiple decoded cells contribute to a shared tail bit.
            let [range, _] = r.byte_ranges().ok_or(RenderError::InvalidCall)?;
            self.encode_buffer_clear(&mut encoder, &map, range, &[0], predicate)?;
        }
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
                    [
                        r.map_word - (opaque.start / 4) as u32,
                        r.map_pitch,
                        r.min_mip as u32,
                        request.encode as u32,
                    ],
                    [
                        r.byte_offset - decoded.start as u32,
                        r.byte_pitch,
                        size,
                        (layout >> 8) & 15,
                    ],
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Sampler feedback map and decoded bytes"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &map,
                        offset: opaque.start,
                        size: std::num::NonZeroU64::new(opaque.end - opaque.start),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &bytes,
                        offset: decoded.start,
                        size: std::num::NonZeroU64::new(decoded.end - decoded.start),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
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
        self.mark_buffer_memory_written(if request.encode {
            request.map
        } else {
            request.decoded
        });
        Ok(())
    }
}
