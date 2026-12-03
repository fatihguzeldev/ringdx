use super::{Renderer, Workgroups};
use wgpu::util::DeviceExt;

pub(super) const COHERENT_ARGS_BYTES: u64 = 48;
const ORDERED_INVOCATIONS_PER_PASS: u64 = 16_384;
pub(super) const ORDERED_PASSES_PER_COMMAND: u64 = 1_024;
const INDIRECT_PASSES: u32 = 32;

pub(super) struct CoherentGroups {
    pub(super) arguments: wgpu::Buffer,
    indirect: Option<IndirectPacket>,
    pub(super) passes: u32,
    pub(super) stride: u32,
}

impl CoherentGroups {
    pub(super) fn new(
        renderer: &mut Renderer,
        groups: &Workgroups,
        known_grid: Option<[u32; 3]>,
        workgroup_size: [u32; 3],
    ) -> Self {
        let lanes = workgroup_size.into_iter().map(u64::from).product::<u64>();
        let target = ORDERED_INVOCATIONS_PER_PASS / lanes;
        match groups {
            Workgroups::Direct(dimensions) => {
                Self::direct(&renderer.device, &renderer.limits, *dimensions, target)
            }
            Workgroups::Indirect { buffer, offset } => {
                if known_grid
                    .and_then(group_count)
                    .is_some_and(|groups| groups <= target)
                {
                    // A GPU predicate can turn a host-owned grid off, but cannot enlarge it.
                    let mut range =
                        Self::direct(&renderer.device, &renderer.limits, [0; 3], target);
                    range.indirect = Some(IndirectPacket {
                        source: buffer.clone(),
                        offset: *offset,
                        ranges: None,
                    });
                    range
                } else {
                    Self::indirect(renderer, buffer, *offset, target as u32)
                }
            }
        }
    }

    fn direct(
        device: &wgpu::Device,
        limits: &wgpu::Limits,
        dimensions: [u32; 3],
        target: u64,
    ) -> Self {
        let [x, y, _] = dimensions.map(u64::from);
        let groups = group_count(dimensions);
        let stride = COHERENT_ARGS_BYTES
            .next_multiple_of(u64::from(limits.min_uniform_buffer_offset_alignment));
        let max_passes = ORDERED_PASSES_PER_COMMAND
            .min((limits.max_buffer_size - COHERENT_ARGS_BYTES) / stride + 1)
            .min(u64::from(u32::MAX) / stride + 1);
        let upload = |contents| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D coherent dispatch ranges"),
                contents,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        if let Some(groups) = groups {
            // Bound CPU encoding work too. Increase the range of each pass for very large dispatches.
            let groups_per_pass = target.max(groups.div_ceil(max_passes));
            if groups > groups_per_pass {
                let passes = groups.div_ceil(groups_per_pass);
                let mut bytes = vec![0; ((passes - 1) * stride + COHERENT_ARGS_BYTES) as usize];
                let coordinate = |index| {
                    [
                        (index % x) as u32,
                        (index / x % y) as u32,
                        (index / (x * y)) as u32,
                    ]
                };
                let [x, y, z] = dimensions;
                for pass in 0..passes {
                    let start = pass * groups_per_pass;
                    let [first_x, first_y, first_z] = coordinate(start);
                    let [end_x, end_y, end_z] =
                        coordinate(start.saturating_add(groups_per_pass).min(groups));
                    let range = [
                        x, y, z, 0, first_x, first_y, first_z, 0, end_x, end_y, end_z, 1,
                    ];
                    let offset = (pass * stride) as usize;
                    bytes[offset..offset + COHERENT_ARGS_BYTES as usize]
                        .copy_from_slice(bytemuck::bytes_of(&range));
                }
                return Self {
                    arguments: upload(&bytes),
                    indirect: None,
                    passes: passes as u32,
                    stride: stride as u32,
                };
            }
        }
        let [x, y, z] = dimensions;
        Self {
            arguments: upload(bytemuck::bytes_of(&[x, y, z, 0, 0, 0, 0, 0, 0, 0, 0, 0])),
            indirect: None,
            passes: 1,
            stride: 0,
        }
    }

    fn indirect(renderer: &mut Renderer, source: &wgpu::Buffer, offset: u64, target: u32) -> Self {
        let stride = (COHERENT_ARGS_BYTES + 12).next_multiple_of(u64::from(
            renderer.limits.min_uniform_buffer_offset_alignment,
        ));
        let arguments = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D coherent dispatch ranges"),
            size: stride * u64::from(INDIRECT_PASSES),
            usage: wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let packet = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D opaque coherent packet"),
                contents: bytemuck::bytes_of(&[0u32, 0, 0, target]),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
        let pipeline = renderer
            .compute
            .ranges
            .get_or_insert_with(|| {
                let module = renderer
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Direct3D coherent dispatch range preparation"),
                        source: wgpu::ShaderSource::Wgsl(include_str!("ranges.wgsl").into()),
                    });
                renderer
                    .device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D coherent dispatch range preparation"),
                        layout: None,
                        module: &module,
                        entry_point: Some("prepare_ranges"),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &[
                                ("stride_words", (stride / 4) as f64),
                                ("ranges", f64::from(INDIRECT_PASSES)),
                            ],
                            ..Default::default()
                        },
                        cache: None,
                    })
            })
            .clone();
        let group = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D coherent dispatch range preparation"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: packet.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: arguments.as_entire_binding(),
                    },
                ],
            });
        Self {
            arguments,
            indirect: Some(IndirectPacket {
                source: source.clone(),
                offset,
                ranges: Some(IndirectRanges {
                    packet,
                    pipeline,
                    group,
                }),
            }),
            passes: INDIRECT_PASSES,
            stride: stride as u32,
        }
    }

    pub(super) fn prepare(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(indirect) = &self.indirect {
            let upload = indirect
                .ranges
                .as_ref()
                .map_or(&self.arguments, |ranges| &ranges.packet);
            encoder.copy_buffer_to_buffer(&indirect.source, indirect.offset, upload, 0, 12);
            if let Some(ranges) = &indirect.ranges {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&ranges.pipeline);
                pass.set_bind_group(0, &ranges.group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
    }

    pub(super) fn needs_prepare(&self) -> bool {
        self.indirect.is_some()
    }

    pub(super) fn dispatch(&self, pass: &mut wgpu::ComputePass<'_>, range: u32) {
        // A physical group orders UAV fences within the range. Passes order successive ranges.
        if self
            .indirect
            .as_ref()
            .is_some_and(|packet| packet.ranges.is_some())
        {
            let offset = u64::from(range * self.stride) + COHERENT_ARGS_BYTES;
            pass.dispatch_workgroups_indirect(&self.arguments, offset);
        } else {
            pass.dispatch_workgroups(1, 1, 1);
        }
    }
}

struct IndirectPacket {
    source: wgpu::Buffer,
    offset: u64,
    ranges: Option<IndirectRanges>,
}

struct IndirectRanges {
    packet: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}

fn group_count(dimensions: [u32; 3]) -> Option<u64> {
    let [x, y, z] = dimensions.map(u64::from);
    x.checked_mul(y)?.checked_mul(z)
}
