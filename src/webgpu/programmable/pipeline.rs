use super::{
    Draw,
    geometry::{self, Inputs},
};
use crate::graphics::{
    Cull,
    programmable::{Assembly, Blend, BlendOp, FillMode, IndexWidth, Raster},
};
use crate::shaders::{PipelineShader, SamplerDimension, ShaderStage};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

#[derive(Hash, Eq, PartialEq)]
struct Variant {
    inputs: Inputs,
    primitive: Assembly,
    index: Option<IndexWidth>,
    raster: Raster,
    colors: Vec<Option<wgpu::TextureFormat>>,
    depth: Option<wgpu::TextureFormat>,
    samples: u32,
}
struct Compiled {
    owner: Weak<PipelineShader>,
    module: wgpu::ShaderModule,
    samples: wgpu::BindGroupLayout,
    polygon: Option<wgpu::BindGroupLayout>,
    layout: wgpu::PipelineLayout,
    variants: HashMap<Variant, wgpu::RenderPipeline>,
}
#[derive(Default)]
pub(super) struct Pipelines(HashMap<(*const PipelineShader, Option<FillMode>), Compiled>);
impl Pipelines {
    pub(super) fn len(&self) -> usize {
        self.0.values().map(|s| s.variants.len()).sum()
    }
    pub(super) fn retire(&mut self) {
        self.0.retain(|_, c| c.owner.strong_count() != 0);
    }
    pub(super) fn get(
        &mut self,
        device: &wgpu::Device,
        constants: &wgpu::BindGroupLayout,
        draw: &Draw,
        inputs: Inputs,
        colors: Vec<Option<wgpu::TextureFormat>>,
        depth: Option<wgpu::TextureFormat>,
    ) -> (
        wgpu::RenderPipeline,
        wgpu::BindGroupLayout,
        Option<wgpu::BindGroupLayout>,
    ) {
        let fill = super::polygon::mode(draw);
        let compiled = self
            .0
            .entry((Rc::as_ptr(draw.shader), fill))
            .or_insert_with(|| {
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("translated shader stages"),
                    source: wgpu::ShaderSource::Wgsl(match fill {
                        Some(mode) => draw
                            .shader
                            .polygon_source(mode == FillMode::Wireframe)
                            .expect("triangle fill uses a triangle shader")
                            .into(),
                        None => draw.shader.source().into(),
                    }),
                });
                let mut entries = Vec::new();
                for sampled in draw.shader.textures() {
                    let visibility = match sampled.stage {
                        ShaderStage::Vertex => wgpu::ShaderStages::VERTEX,
                        ShaderStage::Pixel => wgpu::ShaderStages::FRAGMENT,
                    };
                    let dimension = match sampled.dimension {
                        SamplerDimension::D2 => wgpu::TextureViewDimension::D2,
                        SamplerDimension::Cube => wgpu::TextureViewDimension::Cube,
                        SamplerDimension::Volume => wgpu::TextureViewDimension::D3,
                    };
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: sampled.binding,
                        visibility,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: dimension,
                            multisampled: false,
                        },
                        count: None,
                    });
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: sampled.binding + 1,
                        visibility,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    });
                }
                if !entries.is_empty() {
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: 40,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    });
                }
                let samples = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("shader texture registers"),
                    entries: &entries,
                });
                let polygon = fill.map(|_| {
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("polygon vertex fetch"),
                        entries: &[wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::VERTEX,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        }],
                    })
                });
                let groups = [Some(constants), Some(&samples), polygon.as_ref()];
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: &groups[..if polygon.is_some() { 3 } else { 2 }],
                    immediate_size: 0,
                });
                Compiled {
                    owner: Rc::downgrade(draw.shader),
                    module,
                    samples,
                    polygon,
                    layout,
                    variants: HashMap::new(),
                }
            });
        let key = Variant {
            inputs,
            primitive: if draw.points.is_some() || fill.is_some() {
                Assembly::Triangles
            } else {
                draw.primitive
            },
            index: if fill.is_none()
                && matches!(
                    draw.primitive,
                    Assembly::LineStrip | Assembly::TriangleStrip
                ) {
                draw.indices.map(|i| i.format)
            } else {
                None
            },
            raster: {
                let mut raster = draw.raster.clone();
                let writes = draw.shader.active_color_outputs(draw.registers[1]);
                for (i, color) in draw.colors.iter().enumerate() {
                    if writes & (1 << i) == 0 {
                        raster.write_mask[i] = 0;
                    }
                    if color.as_ref().is_some_and(|c| {
                        matches!(
                            c.format(),
                            crate::graphics::PixelFormat::Xrgb8888
                                | crate::graphics::PixelFormat::Bgr24
                        )
                    }) {
                        raster.write_mask[i] &= 7;
                    }
                }
                if draw.points.is_some() {
                    raster.cull = Cull::None;
                }
                raster
            },
            colors,
            depth,
            samples: draw.colors[0].as_ref().unwrap().sample_count(),
        };
        if compiled.variants.len() >= 256 && !compiled.variants.contains_key(&key) {
            compiled.variants.clear();
        }
        let pipeline = compiled
            .variants
            .entry(key)
            .or_insert_with_key(|key| {
                build(device, draw.shader, &compiled.module, &compiled.layout, key)
            })
            .clone();
        (pipeline, compiled.samples.clone(), compiled.polygon.clone())
    }
}
pub(super) fn index(i: IndexWidth) -> wgpu::IndexFormat {
    match i {
        IndexWidth::U16 => wgpu::IndexFormat::Uint16,
        IndexWidth::U32 => wgpu::IndexFormat::Uint32,
    }
}
fn build(
    device: &wgpu::Device,
    shader: &PipelineShader,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    key: &Variant,
) -> wgpu::RenderPipeline {
    use crate::webgpu::pipeline::{compare, factor, stencil_op};
    let mut attrs = vec![vec![]; key.inputs.0.len()];
    for a in shader.inputs().iter().filter(|_| !key.inputs.0.is_empty()) {
        attrs[usize::from(a.field.stream)].push(wgpu::VertexAttribute {
            format: geometry::format(a.field.format),
            offset: u64::from(a.field.offset),
            shader_location: a.location,
        });
    }
    let buffers = key
        .inputs
        .0
        .iter()
        .zip(&attrs)
        .map(|(s, attr)| {
            s.map(|s| wgpu::VertexBufferLayout {
                array_stride: u64::from(s.stride),
                step_mode: if s.instanced {
                    wgpu::VertexStepMode::Instance
                } else {
                    wgpu::VertexStepMode::Vertex
                },
                attributes: attr,
            })
        })
        .collect::<Vec<_>>();
    let equation = |b: Blend, alpha| {
        use wgpu::BlendOperation as W;
        let operation = match b.op {
            BlendOp::Add => W::Add,
            BlendOp::Subtract => W::Subtract,
            BlendOp::ReverseSubtract => W::ReverseSubtract,
            BlendOp::Min => W::Min,
            BlendOp::Max => W::Max,
        };
        let (src_factor, dst_factor) = if matches!(b.op, BlendOp::Min | BlendOp::Max) {
            (wgpu::BlendFactor::One, wgpu::BlendFactor::One)
        } else {
            (factor(b.source, alpha), factor(b.destination, alpha))
        };
        wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation,
        }
    };
    let blend = key.raster.blend.map(|[rgb, a]| wgpu::BlendState {
        color: equation(rgb, false),
        alpha: equation(a, true),
    });
    let targets = key
        .colors
        .iter()
        .enumerate()
        .map(|(slot, f)| {
            f.map(|format| wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::from_bits_truncate(u32::from(
                    if shader.color_output_mask() & (1 << slot) != 0 {
                        key.raster.write_mask[slot]
                    } else {
                        0
                    },
                )),
            })
        })
        .collect::<Vec<_>>();
    let depth_stencil = key.depth.map(|format| {
        let stencil = key
            .raster
            .stencil
            .map(|s| {
                let face = |s: crate::graphics::StencilState| wgpu::StencilFaceState {
                    compare: compare(s.test),
                    fail_op: stencil_op(s.fail),
                    depth_fail_op: stencil_op(s.depth_fail),
                    pass_op: stencil_op(s.pass),
                };
                wgpu::StencilState {
                    front: face(key.raster.ccw_stencil.unwrap_or(s)),
                    back: face(s),
                    read_mask: u32::from(s.read_mask),
                    write_mask: u32::from(s.write_mask),
                }
            })
            .unwrap_or_default();
        wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(key.raster.depth_write),
            depth_compare: Some(compare(key.raster.depth_test)),
            stencil,
            bias: wgpu::DepthBiasState {
                constant: key.raster.depth_bias,
                ..Default::default()
            },
        }
    });
    let topology = match key.primitive {
        Assembly::Points => wgpu::PrimitiveTopology::PointList,
        Assembly::Lines => wgpu::PrimitiveTopology::LineList,
        Assembly::LineStrip => wgpu::PrimitiveTopology::LineStrip,
        Assembly::Triangles => wgpu::PrimitiveTopology::TriangleList,
        Assembly::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Direct3D programmable draw"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vertex_main"),
            compilation_options: Default::default(),
            buffers: &buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology,
            strip_index_format: key.index.map(index),
            cull_mode: match key.raster.cull {
                Cull::None => None,
                Cull::Clockwise => Some(wgpu::Face::Back),
                Cull::CounterClockwise => Some(wgpu::Face::Front),
            },
            ..Default::default()
        },
        depth_stencil,
        multisample: wgpu::MultisampleState {
            count: key.samples,
            mask: u64::from(key.raster.sample_mask),
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("pixel_main"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}
