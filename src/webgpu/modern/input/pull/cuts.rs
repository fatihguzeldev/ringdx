use super::raw::{RawMode, raw_data_binding_type};
use crate::graphics::RenderError;

const BLOCK: u32 = 128;
const THREADS: u32 = 64;

pub(super) fn table_size(rows: u32) -> u64 {
    (u64::from(rows.div_ceil(BLOCK).max(1)) + 1) * 16
}

pub(super) fn group_count(rows: u32) -> u32 {
    rows.div_ceil(BLOCK).div_ceil(THREADS)
}

#[derive(Default)]
pub(super) struct Cache([Option<Kernels>; 6]);

struct Kernels {
    layout: wgpu::BindGroupLayout,
    scan: wgpu::ComputePipeline,
    prefix: wgpu::ComputePipeline,
}

impl Cache {
    pub(super) fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        (mode, index_arity): (RawMode, u32),
        (raw_data, metadata): (wgpu::BindingResource<'_>, &wgpu::Buffer),
        (rows, max_groups): (u32, u32),
    ) -> Result<wgpu::Buffer, RenderError> {
        let table = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D raw index cut summary"),
            size: table_size(rows),
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        if rows == 0 {
            return Ok(table);
        }
        let index = usize::from(mode.paged()) * 3 + (index_arity - 1) as usize;
        let kernels = self.0[index].get_or_insert_with(|| Kernels::new(device, mode, index_arity));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D raw index cut summary"),
            layout: &kernels.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: raw_data,
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: metadata.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: table.as_entire_binding(),
                },
            ],
        });
        let workgroups = group_count(rows);
        let x = workgroups.min(max_groups);
        let y = workgroups.div_ceil(x);
        if y > max_groups {
            return Err(RenderError::Unsupported);
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&kernels.scan);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&kernels.prefix);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        Ok(table)
    }
}

impl Kernels {
    fn new(device: &wgpu::Device, mode: RawMode, arity: u32) -> Self {
        use crate::shaders::dxbc::BUFFER_SRV_PAGE_EDGE as EDGE;
        let source = if mode.paged() {
            format!(
                "@group(0) @binding(0) var pages: texture_2d_array<u32>;\n\
                 fn dx_read_index_word(word: u32) -> u32 {{\n\
                     return textureLoad(pages, vec2i(i32(word % {EDGE}u), \
                         i32((word / {EDGE}u) % {EDGE}u)), i32(word / {}u), 0).x;\n}}",
                EDGE * EDGE,
            )
        } else {
            "@group(0) @binding(0) var<storage, read> words: array<u32>;\n\
             fn dx_read_index_word(word: u32) -> u32 { return words[word]; }"
                .into()
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D raw index cut summary"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "const DX_INDEX_ARITY = {arity}u;\n{source}\n{}",
                    include_str!("raw_cuts.wgsl")
                )
                .into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D raw index cut layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: raw_data_binding_type(mode),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(33 * 16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(table_size(0)),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Direct3D raw index cut pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Direct3D raw index cut summary"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            layout,
            scan: pipeline("scan_blocks"),
            prefix: pipeline("prefix_blocks"),
        }
    }
}
