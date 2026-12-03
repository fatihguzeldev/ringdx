use std::cell::OnceCell;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(in crate::webgpu::compute) struct TransferCache([OnceCell<[wgpu::ComputePipeline; 2]>; 2]);

pub(super) struct Copy {
    pipelines: [wgpu::ComputePipeline; 2],
    bindings: [wgpu::BindGroup; 2],
    groups: [u32; 2],
    write: bool,
}

const LABEL: &str = "Direct3D compact atomic texture transfer";

impl Copy {
    pub(super) fn new(
        device: &wgpu::Device,
        cache: &TransferCache,
        data: &wgpu::Buffer,
        texture: &wgpu::Texture,
        [width, rows, start_y, offset]: [u32; 4],
        write: bool,
    ) -> Self {
        let (index, scalar, format) = match texture.format() {
            wgpu::TextureFormat::R32Uint => (0, "u32", "r32uint"),
            wgpu::TextureFormat::R32Sint => (1, "i32", "r32sint"),
            _ => unreachable!("validated texture atomic format"),
        };
        let pipelines = cache.0[index].get_or_init(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(LABEL),
                source: wgpu::ShaderSource::Wgsl(
                    include_str!("transfer.wgsl")
                        .replace("PIXEL_TYPE", scalar)
                        .replace("PIXEL_FORMAT", format)
                        .into(),
                ),
            });
            ["gather", "scatter"].map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(LABEL),
                    layout: None,
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
        });
        let region = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(LABEL),
            contents: bytemuck::bytes_of(&[width, rows, start_y, offset]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let view = texture.create_view(&Default::default());
        let bindings = [0, 1].map(|index| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(LABEL),
                layout: &pipelines[index].get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: data.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1 + index as u32,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: region.as_entire_binding(),
                    },
                ],
            })
        });
        Self {
            pipelines: pipelines.clone(),
            bindings,
            groups: [width.div_ceil(8), rows.div_ceil(8)],
            write,
        }
    }

    pub(super) fn encode_all(copies: &[Self], encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        let mut copies = copies
            .iter()
            .filter(|copy| copy_in || copy.write)
            .peekable();
        if copies.peek().is_none() {
            return;
        }
        let index = usize::from(!copy_in);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(LABEL),
            ..Default::default()
        });
        let mut pipeline = None;
        for copy in copies {
            let next = &copy.pipelines[index];
            if pipeline != Some(next) {
                pass.set_pipeline(next);
                pipeline = Some(next);
            }
            pass.set_bind_group(0, &copy.bindings[index], &[]);
            pass.dispatch_workgroups(copy.groups[0], copy.groups[1], 1);
        }
    }
}
