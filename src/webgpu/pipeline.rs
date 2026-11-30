use std::collections::HashMap;

use crate::graphics::{BlendState, RasterState, StencilState, Topology};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct DrawTarget {
    pub color: wgpu::TextureFormat,
    pub depth: Option<wgpu::TextureFormat>,
    pub destination_alpha: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct DrawKey {
    target: DrawTarget,
    topology: Topology,
    depth_test: bool,
    depth_write: bool,
    depth_func: u32,
    stencil: Option<StencilState>,
    blend: Option<BlendState>,
    cull: u32,
    color_write_mask: u32,
    depth_bias: i32,
}

pub(super) struct Pipelines {
    blit_module: wgpu::ShaderModule,
    scale_module: Option<wgpu::ShaderModule>,
    draw_module: wgpu::ShaderModule,
    fullscreen_module: wgpu::ShaderModule,
    present_module: wgpu::ShaderModule,
    clear_module: wgpu::ShaderModule,
    blit: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    scale: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    draw: HashMap<DrawKey, wgpu::RenderPipeline>,
    present: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    clear: HashMap<ClearKey, wgpu::RenderPipeline>,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct ClearKey {
    pub sample_count: u32,
    pub color: Option<wgpu::TextureFormat>,
    pub depth: Option<wgpu::TextureFormat>,
    pub write_depth: bool,
    pub write_stencil: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct SamplerKey {
    pub address_u: u32,
    pub address_v: u32,
    pub address_w: u32,
    pub mag: u32,
    pub min: u32,
    pub mip: u32,
}

impl Pipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let pixels = include_str!("pixel.wgsl");
        let source = |body| format!("{pixels}\n{body}");
        Self {
            blit_module: shader(device, "ringdx blit", source(include_str!("blit.wgsl"))),
            scale_module: None,
            draw_module: shader(
                device,
                "ringdx fixed function",
                format!(
                    "{pixels}\n{}\n{}",
                    include_str!("combine.wgsl"),
                    include_str!("draw.wgsl")
                ),
            ),
            fullscreen_module: shader(device, "ringdx fullscreen", pixels),
            present_module: shader(
                device,
                "ringdx present",
                source(include_str!("present.wgsl")),
            ),
            clear_module: shader(
                device,
                "ringdx clear",
                format!("{pixels}\n{}", include_str!("clear.wgsl")),
            ),
            blit: HashMap::new(),
            scale: HashMap::new(),
            draw: HashMap::new(),
            present: HashMap::new(),
            clear: HashMap::new(),
            samplers: HashMap::new(),
        }
    }

    pub(super) fn blit(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let vertex = &self.fullscreen_module;
        let fragment = &self.blit_module;
        self.blit
            .entry(format)
            .or_insert_with(|| {
                fullscreen_pipeline(
                    device,
                    "ringdx blit",
                    1,
                    (vertex, fragment),
                    "blit_fragment",
                    Some(format),
                    None,
                )
            })
            .clone()
    }

    pub(super) fn scale(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let module = self.scale_module.get_or_insert_with(|| {
            shader(
                device,
                "ringdx linear scale",
                format!(
                    "{}\n{}",
                    include_str!("pixel.wgsl"),
                    include_str!("scale.wgsl")
                ),
            )
        });
        self.scale
            .entry(format)
            .or_insert_with(|| {
                fullscreen_pipeline(
                    device,
                    "ringdx linear scale",
                    1,
                    (&self.fullscreen_module, module),
                    "scale_fragment",
                    Some(format),
                    None,
                )
            })
            .clone()
    }

    pub(super) fn present(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let vertex = &self.fullscreen_module;
        let fragment = &self.present_module;
        self.present
            .entry(format)
            .or_insert_with(|| {
                fullscreen_pipeline(
                    device,
                    "ringdx present",
                    1,
                    (vertex, fragment),
                    "present_fragment",
                    Some(format),
                    None,
                )
            })
            .clone()
    }

    pub(super) fn clear(&mut self, device: &wgpu::Device, key: ClearKey) -> wgpu::RenderPipeline {
        let vertex = &self.fullscreen_module;
        let fragment = &self.clear_module;
        self.clear
            .entry(key)
            .or_insert_with(|| {
                let depth = key.depth.map(|format| {
                    let face = wgpu::StencilFaceState {
                        pass_op: if key.write_stencil {
                            wgpu::StencilOperation::Replace
                        } else {
                            wgpu::StencilOperation::Keep
                        },
                        ..wgpu::StencilFaceState::IGNORE
                    };
                    wgpu::DepthStencilState {
                        format,
                        depth_write_enabled: Some(key.write_depth),
                        depth_compare: Some(wgpu::CompareFunction::Always),
                        stencil: wgpu::StencilState {
                            front: face,
                            back: face,
                            read_mask: u32::MAX,
                            write_mask: if key.write_stencil { u32::MAX } else { 0 },
                        },
                        bias: Default::default(),
                    }
                });
                let entry = match (key.color.is_some(), key.write_depth) {
                    (true, true) => "clear_both",
                    (true, false) => "clear_color",
                    (false, true) => "clear_depth",
                    (false, false) => "clear_stencil",
                };
                fullscreen_pipeline(
                    device,
                    "ringdx rect clear",
                    key.sample_count,
                    (vertex, fragment),
                    entry,
                    key.color,
                    depth,
                )
            })
            .clone()
    }

    pub(super) fn draw(
        &mut self,
        device: &wgpu::Device,
        target: DrawTarget,
        topology: Topology,
        state: &RasterState,
        cull: u32,
    ) -> wgpu::RenderPipeline {
        let key = DrawKey {
            target,
            topology,
            depth_test: state.depth_test,
            depth_write: state.depth_write,
            depth_func: state.depth_func,
            stencil: state.stencil.map(|state| StencilState {
                reference: 0,
                ..state
            }),
            blend: state.blend,
            cull,
            color_write_mask: state.color_write_mask,
            depth_bias: state.depth_bias,
        };
        let module = &self.draw_module;
        self.draw
            .entry(key)
            .or_insert_with(|| draw_pipeline(device, module, key))
            .clone()
    }

    pub(super) fn sampler(&mut self, device: &wgpu::Device, key: SamplerKey) -> wgpu::Sampler {
        self.samplers
            .entry(key)
            .or_insert_with(|| {
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("ringdx fixed function sampler"),
                    address_mode_u: address(key.address_u),
                    address_mode_v: address(key.address_v),
                    address_mode_w: address(key.address_w),
                    mag_filter: filter(key.mag),
                    min_filter: filter(key.min),
                    mipmap_filter: if key.mip == 3 {
                        wgpu::MipmapFilterMode::Linear
                    } else {
                        wgpu::MipmapFilterMode::Nearest
                    },
                    lod_max_clamp: if key.mip <= 1 { 0.0 } else { 32.0 },
                    ..Default::default()
                })
            })
            .clone()
    }
}

fn shader<'a>(
    device: &wgpu::Device,
    label: &'static str,
    source: impl Into<std::borrow::Cow<'a, str>>,
) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

pub(super) fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    samples: u32,
    (vertex, fragment): (&wgpu::ShaderModule, &wgpu::ShaderModule),
    entry: &'static str,
    color: Option<wgpu::TextureFormat>,
    depth: Option<wgpu::DepthStencilState>,
) -> wgpu::RenderPipeline {
    let targets = [color.map(|format| wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: None,
        vertex: wgpu::VertexState {
            module: vertex,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth,
        multisample: wgpu::MultisampleState {
            count: samples,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: fragment,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: if color.is_some() { &targets } else { &[] },
        }),
        multiview_mask: None,
        cache: None,
    })
}

const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 12] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4,
    4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4,
    8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32,
];

fn draw_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    key: DrawKey,
) -> wgpu::RenderPipeline {
    let stencil = key
        .stencil
        .map(|state| {
            let face = wgpu::StencilFaceState {
                compare: compare(state.function),
                fail_op: stencil_op(state.fail),
                depth_fail_op: stencil_op(state.depth_fail),
                pass_op: stencil_op(state.pass),
            };
            wgpu::StencilState {
                front: face,
                back: face,
                read_mask: state.read_mask,
                write_mask: state.write_mask,
            }
        })
        .unwrap_or_default();
    let depth = key.target.depth.map(|format| wgpu::DepthStencilState {
        format,
        depth_write_enabled: Some(key.depth_test && key.depth_write),
        depth_compare: Some(if key.depth_test {
            compare(key.depth_func)
        } else {
            wgpu::CompareFunction::Always
        }),
        stencil,
        bias: wgpu::DepthBiasState {
            constant: key.depth_bias,
            slope_scale: 0.0,
            clamp: 0.0,
        },
    });
    let target = Some(wgpu::ColorTargetState {
        format: key.target.color,
        blend: key
            .blend
            .map(|state| blend(state, key.target.destination_alpha)),
        write_mask: wgpu::ColorWrites::from_bits_truncate(
            key.color_write_mask & if key.target.destination_alpha { 15 } else { 7 },
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ringdx fixed function"),
        layout: None,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("legacy_vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<crate::graphics::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &VERTEX_ATTRIBUTES,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: match key.topology {
                Topology::PointList => wgpu::PrimitiveTopology::PointList,
                Topology::LineList => wgpu::PrimitiveTopology::LineList,
                Topology::TriangleList => wgpu::PrimitiveTopology::TriangleList,
            },
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: match key.cull {
                2 => Some(wgpu::Face::Back),
                3 => Some(wgpu::Face::Front),
                _ => None,
            },
            ..Default::default()
        },
        depth_stencil: depth,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("legacy_fragment"),
            compilation_options: Default::default(),
            targets: &[target],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) fn blend(state: BlendState, destination_alpha: bool) -> wgpu::BlendState {
    let (src_factor, dst_factor) = match state.source {
        12 => (
            wgpu::BlendFactor::SrcAlpha,
            wgpu::BlendFactor::OneMinusSrcAlpha,
        ),
        13 => (
            wgpu::BlendFactor::OneMinusSrcAlpha,
            wgpu::BlendFactor::SrcAlpha,
        ),
        _ => (blend_factor(state.source), blend_factor(state.destination)),
    };
    let (src_factor, dst_factor) = if destination_alpha {
        (src_factor, dst_factor)
    } else {
        let implicit_alpha = |factor| match factor {
            wgpu::BlendFactor::DstAlpha => wgpu::BlendFactor::One,
            wgpu::BlendFactor::OneMinusDstAlpha | wgpu::BlendFactor::SrcAlphaSaturated => {
                wgpu::BlendFactor::Zero
            }
            _ => factor,
        };
        (implicit_alpha(src_factor), implicit_alpha(dst_factor))
    };
    let operation = match state.operation {
        2 => wgpu::BlendOperation::Subtract,
        3 => wgpu::BlendOperation::ReverseSubtract,
        4 => wgpu::BlendOperation::Min,
        5 => wgpu::BlendOperation::Max,
        _ => wgpu::BlendOperation::Add,
    };
    let (src_factor, dst_factor) = if matches!(
        operation,
        wgpu::BlendOperation::Min | wgpu::BlendOperation::Max
    ) {
        (wgpu::BlendFactor::One, wgpu::BlendFactor::One)
    } else {
        (src_factor, dst_factor)
    };
    let color = wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation,
    };
    let alpha = wgpu::BlendComponent {
        src_factor: alpha_factor(src_factor),
        dst_factor: alpha_factor(dst_factor),
        operation,
    };
    wgpu::BlendState { color, alpha }
}

fn alpha_factor(factor: wgpu::BlendFactor) -> wgpu::BlendFactor {
    match factor {
        wgpu::BlendFactor::Src => wgpu::BlendFactor::SrcAlpha,
        wgpu::BlendFactor::OneMinusSrc => wgpu::BlendFactor::OneMinusSrcAlpha,
        wgpu::BlendFactor::Dst => wgpu::BlendFactor::DstAlpha,
        wgpu::BlendFactor::OneMinusDst => wgpu::BlendFactor::OneMinusDstAlpha,
        wgpu::BlendFactor::SrcAlphaSaturated => wgpu::BlendFactor::One,
        _ => factor,
    }
}

fn blend_factor(value: u32) -> wgpu::BlendFactor {
    match value {
        1 => wgpu::BlendFactor::Zero,
        3 => wgpu::BlendFactor::Src,
        4 => wgpu::BlendFactor::OneMinusSrc,
        5 => wgpu::BlendFactor::SrcAlpha,
        6 => wgpu::BlendFactor::OneMinusSrcAlpha,
        7 => wgpu::BlendFactor::DstAlpha,
        8 => wgpu::BlendFactor::OneMinusDstAlpha,
        9 => wgpu::BlendFactor::Dst,
        10 => wgpu::BlendFactor::OneMinusDst,
        11 => wgpu::BlendFactor::SrcAlphaSaturated,
        14 => wgpu::BlendFactor::Constant,
        15 => wgpu::BlendFactor::OneMinusConstant,
        _ => wgpu::BlendFactor::One,
    }
}

pub(super) fn compare(value: u32) -> wgpu::CompareFunction {
    match value {
        1 => wgpu::CompareFunction::Never,
        2 => wgpu::CompareFunction::Less,
        3 => wgpu::CompareFunction::Equal,
        4 => wgpu::CompareFunction::LessEqual,
        5 => wgpu::CompareFunction::Greater,
        6 => wgpu::CompareFunction::NotEqual,
        7 => wgpu::CompareFunction::GreaterEqual,
        _ => wgpu::CompareFunction::Always,
    }
}

pub(super) fn stencil_op(value: u32) -> wgpu::StencilOperation {
    match value {
        2 => wgpu::StencilOperation::Zero,
        3 => wgpu::StencilOperation::Replace,
        4 => wgpu::StencilOperation::IncrementClamp,
        5 => wgpu::StencilOperation::DecrementClamp,
        6 => wgpu::StencilOperation::Invert,
        7 => wgpu::StencilOperation::IncrementWrap,
        8 => wgpu::StencilOperation::DecrementWrap,
        _ => wgpu::StencilOperation::Keep,
    }
}

fn address(value: u32) -> wgpu::AddressMode {
    match value {
        1 => wgpu::AddressMode::Repeat,
        2 => wgpu::AddressMode::MirrorRepeat,
        _ => wgpu::AddressMode::ClampToEdge,
    }
}

fn filter(value: u32) -> wgpu::FilterMode {
    if value == 2 {
        wgpu::FilterMode::Linear
    } else {
        wgpu::FilterMode::Nearest
    }
}
