use super::{StreamOutputLayout, kernel};
use std::fmt::Write;
use wgpu::util::DeviceExt;

pub(super) const EDGE: u32 = 1024;
const THREADS: u32 = 64;
const PAGE_BYTES: u32 = EDGE * EDGE * 4;

pub(super) fn layers(bytes: u32) -> u32 {
    bytes.div_ceil(PAGE_BYTES)
}

pub(super) fn target_layout(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: wgpu::TextureFormat::R32Uint,
            view_dimension: wgpu::TextureViewDimension::D2Array,
        },
        count: None,
    }
}

pub(super) fn specialize(mut source: String, paged: u32) -> String {
    for slot in 0..4 {
        if paged & (1 << slot) != 0 {
            let binding = slot + 2;
            let name = format!("dx_capture_target{slot}");
            source = source.replace(
                &format!("@group(0) @binding({binding}) var<storage, read_write> {name}: array<u32>;"),
                &format!("@group(0) @binding({binding}) var {name}: texture_storage_2d_array<r32uint, write>;"),
            );
            source = source.replace(
                &format!("{name}[address] = value;"),
                &format!("textureStore({name}, so_page_xy(address), so_page_layer(address), vec4u(value, 0u, 0u, 0u));"),
            );
        }
    }
    source.push_str(&coordinates());
    source
}

fn coordinates() -> String {
    format!(
        "fn so_page_xy(word: u32) -> vec2i {{ return vec2i(i32(word % {EDGE}u), i32(word / {EDGE}u % {EDGE}u)); }}\n
         fn so_page_layer(word: u32) -> i32 {{ return i32(word / {}u); }}\n",
        EDGE * EDGE,
    )
}

pub(super) struct Output {
    pub(super) view: wgpu::TextureView,
    layers: u32,
}

impl Output {
    pub(super) fn get<'a>(
        cache: &'a mut Option<Self>,
        device: &wgpu::Device,
        bytes: u32,
    ) -> &'a Self {
        let needed = layers(bytes);
        if cache
            .as_ref()
            .is_none_or(|previous| previous.layers < needed)
        {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Direct3D paged stream output"),
                size: wgpu::Extent3d {
                    width: EDGE,
                    height: EDGE,
                    depth_or_array_layers: needed,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Uint,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            *cache = Some(Self {
                view,
                layers: needed,
            });
        }
        cache.as_ref().unwrap()
    }
}

pub(super) struct CopyOutput {
    gather: wgpu::ComputePipeline,
    publish: wgpu::ComputePipeline,
    dispatch: wgpu::Buffer,
    window: u64,
}

pub(super) struct Transfer<'a> {
    pub(super) layout: &'a StreamOutputLayout,
    pub(super) slot: usize,
    pub(super) output: &'a Output,
    pub(super) capture: &'a wgpu::Buffer,
    pub(super) cursor: &'a wgpu::Buffer,
    pub(super) buffer: &'a wgpu::Buffer,
    pub(super) bytes: u32,
}

impl CopyOutput {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let limits = device.limits();
        let mut source = coordinates();
        writeln!(source, "const SO_COPY_THREADS = {THREADS}u;").unwrap();
        source.push_str(include_str!("../../../graphics/stream_output_demand.wgsl"));
        source.push_str(include_str!("paged.wgsl"));
        let compile = |entry| {
            kernel(
                device,
                "Direct3D paged stream output copy",
                &source,
                entry,
                None,
            )
        };
        let window = limits
            .max_storage_buffer_binding_size
            .min(u64::from(limits.max_compute_workgroups_per_dimension) * u64::from(THREADS) * 4);
        let alignment = u64::from(limits.min_storage_buffer_offset_alignment);
        let window = window / alignment * alignment;
        let windows = limits
            .max_buffer_size
            .min(u64::from(u32::MAX) + 1)
            .div_ceil(window);
        Self {
            gather: compile("plan_writeback"),
            publish: compile("writeback"),
            dispatch: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D stream output page writeback dispatch"),
                size: 16 * windows,
                usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            window,
        }
    }

    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        transfer: Transfer<'_>,
    ) {
        let Transfer {
            layout,
            slot,
            output,
            capture,
            cursor,
            buffer,
            bytes,
        } = transfer;
        let layout = layout.slots[slot].as_ref().unwrap();
        let mut fields = [0u32; 4];
        for &[_, lane] in &layout.components {
            fields[lane as usize / 32] |= 1 << (lane % 32);
        }
        let bytes = u64::from(bytes).next_multiple_of(4);
        let windows = bytes.div_ceil(self.window) as u32;
        let plan = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Direct3D stream output writeback windows"),
            contents: bytemuck::bytes_of(&[
                [(self.window / 4) as u32, windows, slot as u32, 0],
                [0; 4],
            ]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let gather = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D stream output page writeback plan"),
            layout: &self.gather.get_bind_group_layout(0),
            entries: &[capture, cursor, &plan, &self.dispatch]
                .into_iter()
                .zip([0, 1, 2, 5])
                .map(|(buffer, binding)| wgpu::BindGroupEntry {
                    binding,
                    resource: buffer.as_entire_binding(),
                })
                .collect::<Vec<_>>(),
        });
        super::encode(
            encoder,
            &self.gather,
            &gather,
            [windows.div_ceil(THREADS), 1],
        );
        for index in 0..u64::from(windows) {
            let start = index * self.window;
            let size = self.window.min(bytes - start);
            let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D stream output page writeback range"),
                contents: bytemuck::bytes_of(&[
                    [
                        start as u32 / 4,
                        size as u32 / 4,
                        slot as u32,
                        layout.stride / 4,
                    ],
                    fields,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let common =
                [capture, cursor, &params]
                    .into_iter()
                    .enumerate()
                    .map(|(binding, buffer)| wgpu::BindGroupEntry {
                        binding: binding as u32,
                        resource: buffer.as_entire_binding(),
                    });
            let write = common
                .chain([
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&output.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer,
                            offset: start,
                            size: wgpu::BufferSize::new(size),
                        }),
                    },
                ])
                .collect::<Vec<_>>();
            let write = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D stream output page writeback"),
                layout: &self.publish.get_bind_group_layout(0),
                entries: &write,
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.publish);
            pass.set_bind_group(0, &write, &[]);
            pass.dispatch_workgroups_indirect(&self.dispatch, index * 16);
        }
    }
}
