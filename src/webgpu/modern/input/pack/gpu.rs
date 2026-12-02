use super::{BufferData, GROUPS, Layout, RenderError, Renderer, Result, VertexStream};
use std::ops::Range;
use wgpu::util::DeviceExt;

impl Layout {
    pub(super) fn pack_gpu(
        &self,
        renderer: &mut Renderer,
        cached_pipeline: &mut Option<wgpu::ComputePipeline>,
        streams: &[Option<VertexStream>],
        ranges: &[Range<u64>; GROUPS],
    ) -> Result<[Option<VertexStream>; GROUPS]> {
        renderer.flush()?;
        let pipeline = cached_pipeline.get_or_insert_with(|| {
            let module = renderer
                .device
                .create_shader_module(wgpu::include_wgsl!("gpu.wgsl"));
            renderer
                .device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Direct3D vertex stream packing"),
                    layout: None,
                    module: &module,
                    entry_point: Some("pack_stream"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let limit = renderer
            .limits
            .max_storage_buffer_binding_size
            .min(renderer.limits.max_buffer_size);
        let layout = pipeline.get_bind_group_layout(0);
        let mut packed = [None, None];
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        for (group, range) in ranges.iter().enumerate() {
            let stride = self.stride[group];
            if stride == 0 {
                continue;
            }
            let copies = self.copies.iter().filter(|copy| copy.group == group);
            let constant = copies
                .clone()
                .all(|copy| streams[copy.slot].as_ref().unwrap().stride == 0);
            let count = if constant {
                1
            } else {
                (range.end - range.start).max(1)
            };
            let size = count
                .checked_mul(u64::from(stride))
                .filter(|&size| size <= limit)
                .and_then(|size| u32::try_from(size).ok())
                .ok_or(RenderError::Unsupported)?;
            let output = renderer.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D packed vertices"),
                size: u64::from(size),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
            if !range.is_empty() {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                for (slot, stream) in streams.iter().enumerate().filter_map(|(slot, stream)| {
                    stream
                        .as_ref()
                        .filter(|stream| usize::from(stream.per_instance) == group)
                        .map(|stream| (slot, stream))
                }) {
                    let mut fields = [[0u32; 4]; 32];
                    let mut count_fields = 0;
                    for copy in copies.clone().filter(|copy| copy.slot == slot) {
                        fields[count_fields] = [
                            copy.src as u32,
                            (copy.dst / 4) as u32,
                            (copy.bytes / 4) as u32,
                            0,
                        ];
                        count_fields += 1;
                    }
                    if count_fields == 0 {
                        continue;
                    }
                    let source = match &stream.data {
                        BufferData::Host(data) => renderer.bind_program_buffer(data)?,
                        BufferData::Device(data) => renderer.realize_buffer_memory(data)?,
                    };
                    if source.size() > limit {
                        return Err(RenderError::Unsupported);
                    }
                    let groups = (count as u32).div_ceil(64);
                    let maximum = renderer.limits.max_compute_workgroups_per_dimension;
                    let x = groups.min(maximum);
                    let y = groups.div_ceil(x);
                    if y > maximum {
                        return Err(RenderError::Unsupported);
                    }
                    let base = stream
                        .byte_offset
                        .wrapping_add((range.start as u32).wrapping_mul(stream.stride));
                    let mut params = [[0u32; 4]; 34];
                    params[0] = [base, stream.stride, stride / 4, count as u32];
                    params[1] = [
                        count_fields as u32,
                        x * 64,
                        stream.byte_offset,
                        stream.data.size(),
                    ];
                    params[2..].copy_from_slice(&fields);
                    let uniforms =
                        renderer
                            .device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Direct3D vertex attribute copy ranges"),
                                contents: bytemuck::cast_slice(&params),
                                usage: wgpu::BufferUsages::UNIFORM,
                            });
                    let bindings = renderer
                        .device
                        .create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("Direct3D vertex stream packing"),
                            layout: &layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: source.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: output.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: uniforms.as_entire_binding(),
                                },
                            ],
                        });
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.dispatch_workgroups(x, y, 1);
                }
            }
            packed[group] = Some(VertexStream {
                slot: group as u32,
                data: BufferData::Device(renderer.adopt_buffer_memory(output, size)?),
                byte_offset: 0,
                stride: if constant { 0 } else { stride },
                per_instance: group == 1,
            });
        }
        renderer.queue.submit([encoder.finish()]);
        Ok(packed)
    }
}
