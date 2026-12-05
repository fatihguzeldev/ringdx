use super::{PackedSurface, uniform};
use crate::{
    graphics::RenderError,
    webgpu::{Renderer, Result},
};
use std::{ops::Range, rc::Rc};

const WORKGROUP_WIDTH: u32 = 64;
const WORD_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;

pub(super) struct AttachmentSource<'a> {
    pub surface: &'a PackedSurface,
    pub rows: Range<u32>,
    pub writable: bool,
}

pub(super) struct AttachmentArena {
    pub view: wgpu::TextureView,
    pub bases: Vec<u32>,
    pub shifts: [u32; 2],
    _allocation: Rc<Texture>,
    transfer: [wgpu::ComputePipeline; 2],
    slabs: Vec<SlabCopy>,
}

struct SlabCopy {
    binding: wgpu::BindGroup,
    workgroups: [u32; 2],
    writable: bool,
}

struct Texture {
    view: wgpu::TextureView,
    extent: wgpu::Extent3d,
}

#[derive(Default)]
pub(super) struct State {
    transfer: Option<Transfer>,
    scratch: Option<Rc<Texture>>,
}

struct Transfer {
    layout: wgpu::BindGroupLayout,
    pipeline: [wgpu::ComputePipeline; 2],
}

pub(in crate::webgpu) fn supports_ordered_attachments(renderer: &Renderer) -> bool {
    renderer.read_write_storage_textures
        && WORD_FORMAT
            .guaranteed_format_features(renderer.features)
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::STORAGE_READ_WRITE)
}

impl AttachmentArena {
    pub(super) fn prepare(
        renderer: &mut Renderer,
        sources: &[AttachmentSource<'_>],
    ) -> Result<Self> {
        if !supports_ordered_attachments(renderer) {
            return Err(RenderError::Unsupported);
        }
        let mut bases = Vec::new();
        bases
            .try_reserve_exact(sources.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut total = 0u32;
        for source in sources {
            let first = source.surface.slabs().next().unwrap();
            let last = source.surface.slabs().last().unwrap();
            if source.rows.start >= source.rows.end || source.rows.end > last.first_row + last.rows
            {
                return Err(RenderError::InvalidCall);
            }
            let row_words = first.words.size() / u64::from(first.rows) / 4;
            let words = row_words * u64::from(source.rows.end - source.rows.start);
            bases.push(total);
            total = total
                .checked_add(u32::try_from(words).map_err(|_| RenderError::OutOfMemory)?)
                .ok_or(RenderError::OutOfMemory)?;
        }
        let (extent, shifts) = shape(total, &renderer.limits)?;
        let device = &renderer.device;
        let state = &mut renderer.software.attachment_arena;
        let allocation = if let Some(scratch) = &state.scratch
            && scratch.extent == extent
            && Rc::strong_count(scratch) == 1
        {
            scratch.clone()
        } else {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Direct3D ordered attachment words"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: WORD_FORMAT,
                usage: wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            let texture = Rc::new(Texture {
                view: texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                }),
                extent,
            });
            if u64::from(total) * 4 <= 64 << 20 {
                state.scratch = Some(texture.clone());
            }
            texture
        };
        let pipeline = state.transfer.get_or_insert_with(|| Transfer::new(device));
        let mut slabs = Vec::new();
        let grid_limit = renderer.limits.max_compute_workgroups_per_dimension;
        for (&base, source) in bases.iter().zip(sources) {
            for slab in source.surface.slabs() {
                let start = source.rows.start.max(slab.first_row);
                let end = source.rows.end.min(slab.first_row + slab.rows);
                if start >= end {
                    continue;
                }
                let row_words = (slab.words.size() / u64::from(slab.rows) / 4) as u32;
                let count = (end - start) * row_words;
                let groups = count.div_ceil(WORKGROUP_WIDTH);
                let x = groups.min(grid_limit);
                let y = groups.div_ceil(x);
                if y > grid_limit {
                    return Err(RenderError::Unsupported);
                }
                let settings = uniform(
                    device,
                    &[
                        (start - slab.first_row) * row_words,
                        base + (start - source.rows.start) * row_words,
                        count,
                        x * WORKGROUP_WIDTH,
                        shifts[0],
                        shifts[1],
                        0,
                        0,
                    ],
                );
                let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Direct3D ordered attachment slab transfer"),
                    layout: &pipeline.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: slab.words.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&allocation.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: settings.as_entire_binding(),
                        },
                    ],
                });
                slabs.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                slabs.push(SlabCopy {
                    binding,
                    workgroups: [x, y],
                    writable: source.writable,
                });
            }
        }
        Ok(Self {
            view: allocation.view.clone(),
            bases,
            shifts,
            _allocation: allocation,
            transfer: pipeline.pipeline.clone(),
            slabs,
        })
    }

    pub(super) fn transfer(&self, encoder: &mut wgpu::CommandEncoder, import: bool) {
        if self.slabs.is_empty() || (!import && !self.slabs.iter().any(|copy| copy.writable)) {
            return;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&self.transfer[usize::from(!import)]);
        for copy in self.slabs.iter().filter(|copy| import || copy.writable) {
            pass.set_bind_group(0, &copy.binding, &[]);
            pass.dispatch_workgroups(copy.workgroups[0], copy.workgroups[1], 1);
        }
    }
}

fn shape(words: u32, limits: &wgpu::Limits) -> Result<(wgpu::Extent3d, [u32; 2])> {
    let shift = limits
        .max_texture_dimension_2d
        .checked_ilog2()
        .ok_or(RenderError::Unsupported)?;
    let axis = 1 << shift;
    let words = u64::from(words.max(1));
    let width = words.next_power_of_two().min(axis);
    let height = words.div_ceil(width).next_power_of_two().min(axis);
    let layers = words.div_ceil(width * height) as u32;
    if layers > limits.max_texture_array_layers {
        return Err(RenderError::OutOfMemory);
    }
    Ok((
        wgpu::Extent3d {
            width: width as u32,
            height: height as u32,
            depth_or_array_layers: layers,
        },
        [width.ilog2(), height.ilog2()],
    ))
}

impl Transfer {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D attachment word transfer"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Storage { read_only: false }),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::ReadWrite,
                        format: WORD_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                    },
                    count: None,
                },
                buffer(2, wgpu::BufferBindingType::Uniform),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D attachment word transfer"),
            source: wgpu::ShaderSource::Wgsl(include_str!("attachment_arena.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Direct3D attachment word transfer"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = ["gather_attachment", "scatter_attachment"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Direct3D attachment word transfer"),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        Self { layout, pipeline }
    }
}
