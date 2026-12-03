use crate::graphics::PixelFormat;
use std::cell::OnceCell;
use wgpu::util::DeviceExt;

pub(in crate::webgpu::compute) type Cache = OnceCell<wgpu::ComputePipeline>;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Packing {
    Native,
    Red,
    RedGreen,
    Alpha,
}

impl Packing {
    pub(super) fn for_image(format: PixelFormat) -> Self {
        match format {
            PixelFormat::R8Unorm => Self::Red,
            PixelFormat::Rg8Unorm => Self::RedGreen,
            PixelFormat::A8Unorm => Self::Alpha,
            _ => Self::Native,
        }
    }
}

pub(super) struct Request {
    pub group: usize,
    pub offset: u64,
    pub texture: wgpu::Texture,
    pub extent: wgpu::Extent3d,
    pub y: u32,
    pub pitch: u32,
    pub padded_pitch: u32,
    pub packing: Packing,
    pub write: bool,
}

pub(super) struct Copies {
    pipeline: wgpu::ComputePipeline,
    staging: wgpu::Buffer,
    commands: Vec<Command>,
}

struct Command {
    request: Request,
    bindings: [wgpu::BindGroup; 2],
}

const LABEL: &str = "Direct3D compact packed UAV transfers";

impl Copies {
    pub(super) fn new(
        device: &wgpu::Device,
        cache: &Cache,
        data: &[wgpu::Buffer],
        requests: Vec<Request>,
    ) -> Option<Self> {
        let capacity = requests
            .iter()
            .map(|request| u64::from(request.padded_pitch) * u64::from(request.extent.height))
            .max()?;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(LABEL),
            size: capacity,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let pipeline = cache.get_or_init(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(LABEL),
                source: wgpu::ShaderSource::Wgsl(include_str!("raw.wgsl").into()),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(LABEL),
                layout: None,
                module: &module,
                entry_point: Some("transfer_words"),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let layout = pipeline.get_bind_group_layout(0);
        let commands = requests
            .into_iter()
            .map(|request| {
                let bindings = [true, false].map(|copy_in| {
                    let parameters = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some(LABEL),
                        contents: bytemuck::bytes_of(&[
                            request.padded_pitch / 4,
                            request.pitch / 4,
                            request.extent.width,
                            request.packing as u32,
                            (request.offset / 4) as u32,
                            request.extent.height,
                            u32::from(copy_in),
                            0,
                        ]),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some(LABEL),
                        layout: &layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: staging.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: data[request.group].as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: parameters.as_entire_binding(),
                            },
                        ],
                    })
                });
                Command { request, bindings }
            })
            .collect();
        Some(Self {
            pipeline: pipeline.clone(),
            staging,
            commands,
        })
    }

    pub(super) fn bytes(&self) -> u64 {
        self.staging.size() + self.commands.len() as u64 * 64
    }

    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        for Command { request, bindings } in self
            .commands
            .iter()
            .filter(|command| copy_in || command.request.write)
        {
            let mut texture = request.texture.as_image_copy();
            texture.origin.y = request.y;
            let buffer = wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(request.padded_pitch),
                    rows_per_image: None,
                },
            };
            if copy_in {
                encoder.copy_texture_to_buffer(texture, buffer, request.extent);
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(LABEL),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bindings[usize::from(!copy_in)], &[]);
            pass.dispatch_workgroups(
                (request.pitch / 4).div_ceil(8),
                request.extent.height.div_ceil(8),
                1,
            );
            drop(pass);
            if !copy_in {
                encoder.copy_buffer_to_texture(buffer, texture, request.extent);
            }
        }
    }
}
