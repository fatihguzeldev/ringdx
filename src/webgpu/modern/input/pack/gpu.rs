use super::{
    BufferData, GROUPS, IndexSource, Layout, OriginalIds, PackedData, Remapped, RenderError,
    Renderer, Result, VertexStream,
};
use crate::graphics::{
    modern::{Draw, IndexBuffer},
    programmable::IndexWidth,
};
use std::ops::Range;
use wgpu::util::DeviceExt;

const SOURCE: &str = concat!(
    include_str!("../../../../graphics/ia_index.wgsl"),
    include_str!("../../../../graphics/ia_vertex.wgsl"),
    include_str!("gpu.wgsl")
);

#[derive(Default)]
pub(super) struct Pipelines {
    ordinary: Option<Kernel>,
    gathered: Option<Kernel>,
    strip: Option<Kernel>,
}

struct Kernel {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

impl Kernel {
    fn new(device: &wgpu::Device, entry: &'static str) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D vertex stream materialization"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Direct3D vertex stream materialization"),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        Self { pipeline, layout }
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        source: Option<&wgpu::Buffer>,
        output: &wgpu::Buffer,
        uniforms: &wgpu::Buffer,
        indices: Option<&wgpu::Buffer>,
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = [source, Some(output), Some(uniforms), indices]
            .into_iter()
            .enumerate()
            .filter_map(|(binding, buffer)| {
                Some(wgpu::BindGroupEntry {
                    binding: binding as u32,
                    resource: buffer?.as_entire_binding(),
                })
            })
            .collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D vertex stream materialization"),
            layout: &self.layout,
            entries: &entries,
        })
    }
}

impl Layout {
    pub(super) fn pack_gpu(
        &self,
        renderer: &mut Renderer,
        pipelines: &mut Pipelines,
        draw: &Draw<'_>,
        ranges: &[Range<u64>; GROUPS],
        indices: Option<&IndexSource<'_>>,
    ) -> Result<PackedData> {
        renderer.flush()?;
        let limit = renderer
            .limits
            .max_storage_buffer_binding_size
            .min(renderer.limits.max_buffer_size);
        let index_buffer = indices
            .map(|index| source(renderer, &index.index.data, limit))
            .transpose()?;
        let mut packed = [None, None];
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        for (group, range) in ranges.iter().enumerate() {
            let stride = self.stride[group];
            if stride == 0 {
                continue;
            }
            let copies = self.copies.iter().filter(|copy| copy.group == group);
            let constant = copies.clone().all(|copy| {
                copy.instance_step == 0 || draw.streams[copy.slot].as_ref().unwrap().stride == 0
            });
            let count = if constant {
                1
            } else {
                (range.end - range.start).max(1)
            };
            let size = size(count, stride, limit)?;
            let output = allocate(&renderer.device, size, wgpu::BufferUsages::VERTEX);
            if !range.is_empty() {
                // A zero-stride group has the same contents at every index.
                let gather = indices.filter(|_| group == 0 && !constant);
                let (kernel, index) = if gather.is_some() {
                    (
                        pipelines
                            .gathered
                            .get_or_insert_with(|| Kernel::new(&renderer.device, "gather_stream")),
                        index_buffer.as_ref(),
                    )
                } else {
                    (
                        pipelines
                            .ordinary
                            .get_or_insert_with(|| Kernel::new(&renderer.device, "pack_stream")),
                        None,
                    )
                };
                let [x, y] = grid(
                    count as u32,
                    renderer.limits.max_compute_workgroups_per_dimension,
                )?;
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&kernel.pipeline);
                for (slot, stream) in
                    draw.streams
                        .iter()
                        .enumerate()
                        .filter_map(|(slot, stream)| {
                            stream
                                .as_ref()
                                .filter(|stream| usize::from(stream.per_instance) == group)
                                .map(|stream| (slot, stream))
                        })
                {
                    let mut params = [[0u32; 4]; 36];
                    let mut count_fields = 0;
                    for copy in copies.clone().filter(|copy| copy.slot == slot) {
                        params[4 + count_fields] =
                            [copy.src as u32, (copy.dst / 4) as u32, copy.bytes as u32, 0];
                        count_fields += 1;
                    }
                    if count_fields == 0 {
                        continue;
                    }
                    let source = source(renderer, &stream.data, limit)?;
                    let first = gather.map_or(range.start as u32, |input| input.base_vertex as u32);
                    let base = stream
                        .byte_offset
                        .wrapping_add(first.wrapping_mul(stream.stride));
                    params[0] = [base, stream.stride, stride / 4, count as u32];
                    params[1] = [
                        count_fields as u32,
                        x * 64,
                        stream.byte_offset,
                        stream.data.size(),
                    ];
                    if let Some(input) = gather {
                        params[2] = input.bounds;
                    }
                    params[3][0] = if group == 1 {
                        draw.pipeline.instance_steps[slot]
                    } else {
                        1
                    };
                    let uniforms = uniforms(&renderer.device, bytemuck::cast_slice(&params));
                    let bindings =
                        kernel.bind(&renderer.device, Some(&source), &output, &uniforms, index);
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
        let indices = indices
            .zip(index_buffer.as_ref())
            .map(|(input, index)| -> Result<_> {
                let ids = if draw.pipeline.uses_vertex_id() {
                    if renderer.limits.max_bind_groups < 4
                        || renderer.limits.max_storage_buffers_per_shader_stage == 0
                    {
                        return Err(RenderError::Unsupported);
                    }
                    let uniforms = uniforms(&renderer.device, bytemuck::bytes_of(&input.bounds));
                    let layout = renderer.modern.index_remap_layout(&renderer.device);
                    Some(OriginalIds {
                        indices: index.clone(),
                        group: renderer
                            .device
                            .create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("Direct3D original vertex indices"),
                                layout,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: index.as_entire_binding(),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: uniforms.as_entire_binding(),
                                    },
                                ],
                            }),
                        bounds: uniforms,
                    })
                } else {
                    None
                };
                let strip_indices = if draw.pipeline.index_cut
                    && super::super::strip(draw.pipeline.topology)
                {
                    let count = draw.range.end - draw.range.start;
                    let size = size(u64::from(count), 4, limit)?;
                    let output = allocate(&renderer.device, size, wgpu::BufferUsages::INDEX);
                    let [x, y] = grid(count, renderer.limits.max_compute_workgroups_per_dimension)?;
                    let mut params = [[0u32; 4]; 36];
                    params[0][3] = count;
                    params[1][1] = x * 64;
                    params[2] = input.bounds;
                    let uniforms = uniforms(&renderer.device, bytemuck::cast_slice(&params));
                    let kernel = pipelines
                        .strip
                        .get_or_insert_with(|| Kernel::new(&renderer.device, "remap_strip"));
                    let bindings =
                        kernel.bind(&renderer.device, None, &output, &uniforms, Some(index));
                    {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&kernel.pipeline);
                        pass.set_bind_group(0, &bindings, &[]);
                        pass.dispatch_workgroups(x, y, 1);
                    }
                    Some(IndexBuffer {
                        data: BufferData::Device(renderer.adopt_buffer_memory(output, size)?),
                        byte_offset: 0,
                        format: IndexWidth::U32,
                    })
                } else {
                    None
                };
                Ok(Remapped { strip_indices, ids })
            })
            .transpose()?;
        renderer.queue.submit([encoder.finish()]);
        Ok(PackedData {
            streams: packed,
            indices,
        })
    }
}

fn source(renderer: &mut Renderer, data: &BufferData, limit: u64) -> Result<wgpu::Buffer> {
    if u64::from(data.size()).next_multiple_of(4) > limit {
        return Err(RenderError::Unsupported);
    }
    match data {
        BufferData::Host(data) => renderer.bind_program_buffer(data),
        BufferData::Device(data) => renderer.realize_buffer_memory(data),
    }
}

fn size(count: u64, stride: u32, limit: u64) -> Result<u32> {
    count
        .checked_mul(u64::from(stride))
        .filter(|&size| size <= limit)
        .and_then(|size| u32::try_from(size).ok())
        .ok_or(RenderError::Unsupported)
}

fn grid(count: u32, maximum: u32) -> Result<[u32; 2]> {
    let groups = count.div_ceil(64);
    let x = groups.min(maximum);
    let y = groups.div_ceil(x);
    if y > maximum {
        return Err(RenderError::Unsupported);
    }
    Ok([x, y])
}

fn allocate(device: &wgpu::Device, size: u32, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Direct3D materialized input"),
        size: u64::from(size),
        usage: wgpu::BufferUsages::STORAGE | usage,
        mapped_at_creation: false,
    })
}

fn uniforms(device: &wgpu::Device, contents: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Direct3D vertex attribute copy ranges"),
        contents,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}
