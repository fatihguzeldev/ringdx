use crate::graphics::{
    AddressMode, BlendFactor, Compare, Cull, DrawState, DrawTopology, DrawVertex, SamplerState,
    StageProgram,
};
use wgpu::{BlendComponent, ColorWrites, TextureFormat};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub state: DrawState,
    pub depth: Option<TextureFormat>,
    pub samples: u32,
    pub color_mask: ColorWrites,
    pub stages: [StageProgram; 2],
    pub packed_green_bits: u8,
    pub replace_stencil: bool,
}

impl Key {
    fn canonical(mut self) -> Self {
        if matches!(self.state.alpha_test, Compare::Always | Compare::Never) {
            self.state.alpha_ref = 0;
        }
        if self.state.blend == Some((BlendFactor::One, BlendFactor::Zero)) {
            self.state.blend = None;
        }
        if self.state.topology != DrawTopology::TriangleList {
            self.state.cull = Cull::None;
        }
        if let Some(mut stencil) = self.state.stencil {
            if matches!(stencil.test, Compare::Always | Compare::Never) {
                stencil.read_mask = 0;
            }
            if !stencil.writes() {
                stencil.write_mask = 0;
                stencil.fail = crate::graphics::StencilOp::Keep;
                stencil.pass = crate::graphics::StencilOp::Keep;
                stencil.depth_fail = crate::graphics::StencilOp::Keep;
            }
            self.state.stencil =
                (stencil.test != Compare::Always || stencil.write_mask != 0).then_some(stencil);
        }
        fn operands(bits: u32) -> u32 {
            match bits & 255 {
                2 | 17 => bits & 0x3fff,
                3 => bits & 0x3f00ff,
                _ => bits,
            }
        }
        for s in &mut self.stages {
            if s.rgb == 0 {
                s.alpha = 0;
            } else {
                s.rgb = operands(s.rgb);
                s.alpha = operands(s.alpha);
            }
        }
        self
    }

    pub fn packed_blend(self) -> Option<(BlendFactor, BlendFactor)> {
        self.state.blend.filter(|pair| {
            self.packed_green_bits != 0 && *pair != (BlendFactor::One, BlendFactor::Zero)
        })
    }
}
#[derive(Default)]
pub(super) struct PipelineCache {
    recent: [Option<(Key, wgpu::RenderPipeline)>; 2],
    entries: std::collections::HashMap<Key, (wgpu::RenderPipeline, u64)>,
    tick: u64,
}
impl PipelineCache {
    pub fn get(
        &mut self,
        device: &wgpu::Device,
        shaders: &Shaders,
        key: Key,
    ) -> wgpu::RenderPipeline {
        const CAPACITY: usize = 128;
        if let Some((_, pipeline)) = self.recent.iter().flatten().find(|(last, _)| *last == key) {
            return pipeline.clone();
        }
        let request = key;
        let key = key.canonical();
        self.tick = self.tick.wrapping_add(1);
        let pipeline = if let Some((pipeline, used)) = self.entries.get_mut(&key) {
            *used = self.tick;
            pipeline.clone()
        } else {
            if self.entries.len() >= CAPACITY
                && let Some((&old, _)) = self.entries.iter().min_by_key(|(_, (_, used))| *used)
            {
                self.entries.remove(&old);
            }
            let pipeline = shaders.pipeline(device, super::image::COLOR, Some(key));
            self.entries.insert(key, (pipeline.clone(), self.tick));
            pipeline
        };
        self.recent[1] = self.recent[0].take();
        self.recent[0] = Some((request, pipeline.clone()));
        pipeline
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}
pub(super) struct Shaders {
    module: wgpu::ShaderModule,
    variants: [std::cell::OnceCell<CubePipeline>; 4],
    cube_bindings: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    pub bindings: wgpu::BindGroupLayout,
    present_layout: wgpu::PipelineLayout,
    packed_layout: wgpu::PipelineLayout,
    constants: wgpu::BindGroupLayout,
    pub sampler: wgpu::Sampler,
}

struct CubePipeline {
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    packed_layout: wgpu::PipelineLayout,
}

impl Shaders {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("fixed.wgsl"));
        let sampled = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let make_bindings = |dimension| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("legacy texture"),
                entries: &[
                    sampled(0, dimension),
                    sampled(2, dimension),
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            })
        };
        let bindings = make_bindings(wgpu::TextureViewDimension::D2);
        let cube_bindings = make_bindings(wgpu::TextureViewDimension::Cube);
        let constants = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fixed-function colors"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let present_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present"),
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("legacy draw"),
            bind_group_layouts: &[Some(&bindings), Some(&bindings), Some(&constants)],
            immediate_size: 0,
        });
        let packed_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("packed destination blend"),
            bind_group_layouts: &[
                Some(&bindings),
                Some(&bindings),
                Some(&constants),
                Some(&bindings),
            ],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            ..Default::default()
        });
        Self {
            cube_bindings,
            variants: Default::default(),
            module,
            layout,
            bindings,
            present_layout,
            packed_layout,
            constants,
            sampler,
        }
    }

    pub fn texture(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.bind_texture(device, view, &self.sampler, view, false)
    }
    pub fn bind_texture(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        coverage: &wgpu::TextureView,
        cube: bool,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sampled backing"),
            layout: if cube {
                &self.cube_bindings
            } else {
                &self.bindings
            },
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(coverage),
                },
            ],
        })
    }

    pub fn sampler(device: &wgpu::Device, state: SamplerState) -> wgpu::Sampler {
        let address = |v| match v {
            AddressMode::Wrap => wgpu::AddressMode::Repeat,
            AddressMode::Mirror => wgpu::AddressMode::MirrorRepeat,
            AddressMode::Clamp | AddressMode::Border => wgpu::AddressMode::ClampToEdge,
        };
        let filter = |linear| {
            if linear {
                wgpu::FilterMode::Linear
            } else {
                wgpu::FilterMode::Nearest
            }
        };
        device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: address(state.address_u),
            address_mode_v: address(state.address_v),
            min_filter: filter(state.linear_min || state.border_filter() != 0),
            mipmap_filter: if state.linear_mip {
                wgpu::MipmapFilterMode::Linear
            } else {
                wgpu::MipmapFilterMode::Nearest
            },
            mag_filter: filter(state.linear_mag || state.border_filter() != 0),
            ..Default::default()
        })
    }
    pub fn colors(
        &self,
        device: &wgpu::Device,
        colors: [u32; 4],
        bump: [u32; 8],
    ) -> wgpu::BindGroup {
        use wgpu::util::DeviceExt;
        let rgba = |x: u32| [16, 8, 0, 24].map(|n| ((x >> n) & 255u32) as f32 / 255.);
        let [factor, fog, border0, border1] = colors.map(rgba);
        let bump = bump.map(f32::from_bits);
        let bytes = [
            factor,
            fog,
            border0,
            border1,
            bump[..4].try_into().unwrap(),
            bump[4..].try_into().unwrap(),
        ];
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("fixed-function colors"),
            contents: bytemuck::cast_slice(&bytes),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fixed-function colors"),
            layout: &self.constants,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buf.as_entire_binding(),
            }],
        })
    }
    fn cube_pipeline(&self, device: &wgpu::Device, cube: [bool; 2]) -> &CubePipeline {
        let index = usize::from(cube[0]) | usize::from(cube[1]) << 1;
        self.variants[index].get_or_init(|| {
            // Keep the standalone WGSL usable by the independent 2D reference.
            let (prefix, rest) = include_str!("fixed.wgsl")
                .split_once("// BEGIN STAGE TYPES")
                .unwrap();
            let (_, suffix) = rest.split_once("// END STAGE TYPES").unwrap();
            let mut shader = prefix.to_owned();
            for (stage, cube) in cube.into_iter().enumerate() {
                use std::fmt::Write;
                let uv = if stage == 0 { "v.uv" } else { "v.uv1" };
                let z = if stage == 0 {
                    "v.coord_z.x"
                } else {
                    "v.coord_z.y"
                };
                let (texture, coord, expression) = if cube {
                    ("texture_cube", "vec3f", format!("vec3f({uv},{z})"))
                } else {
                    ("texture_2d", "vec2f", uv.to_owned())
                };
                writeln!(&mut shader, "alias StageImage{stage} = {texture}<f32>;").unwrap();
                writeln!(
                    &mut shader,
                    "fn coords{stage}(v:Vertex) -> {coord} {{ return {expression}; }}"
                )
                .unwrap();
                let sampler=if stage==0 {"sample_state"} else {"sample_state1"};
                let sampled=if cube {format!("textureSampleBias(t,{sampler},vec3f(uv,z),stage{stage}_bias)")} else {
                    format!("sample_flat(t,{sampler},uv,stage{stage}_bias,stage{stage}_border,border)")
                };
                writeln!(&mut shader,"fn sample{stage}(t:StageImage{stage}, uv:vec2f, z:f32, border:vec4f)->vec4f {{return {sampled};}}").unwrap();
            }
            shader.push_str(suffix);
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("cube texture stages"),
                source: wgpu::ShaderSource::Wgsl(shader.into()),
            });
            let [a, b] = cube.map(|v| {
                Some(if v {
                    &self.cube_bindings
                } else {
                    &self.bindings
                })
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("cube texture stages"),
                bind_group_layouts: &[a, b, Some(&self.constants)],
                immediate_size: 0,
            });
            let packed_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("packed cube texture stages"),
                bind_group_layouts: &[a, b, Some(&self.constants), Some(&self.bindings)],
                immediate_size: 0,
            });
            CubePipeline {
                module,
                layout,
                packed_layout,
            }
        })
    }
    pub fn pipeline(
        &self,
        device: &wgpu::Device,
        format: TextureFormat,
        key: Option<Key>,
    ) -> wgpu::RenderPipeline {
        self.make_pipeline(device, format, key, "present")
    }

    pub(super) fn presentation_pipeline(
        &self,
        device: &wgpu::Device,
        format: TextureFormat,
        fragment: &str,
    ) -> wgpu::RenderPipeline {
        self.make_pipeline(device, format, None, fragment)
    }

    pub(super) fn filtered_key_pipeline(&self, device: &wgpu::Device) -> wgpu::RenderPipeline {
        self.make_pipeline(
            device,
            super::mip::FILTERED_KEY_FORMAT,
            None,
            "filtered_key_mask",
        )
    }

    fn make_pipeline(
        &self,
        device: &wgpu::Device,
        format: TextureFormat,
        key: Option<Key>,
        fullscreen_fragment: &str,
    ) -> wgpu::RenderPipeline {
        const ATTRS: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x2,3=>Float32x2,4=>Float32x4,5=>Float32x2];
        let cube = key.map(|k| k.stages.map(|s| s.cube)).unwrap_or_default();
        let variant = cube
            .contains(&true)
            .then(|| self.cube_pipeline(device, cube));
        let module = variant.map_or(&self.module, |v| &v.module);
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<DrawVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: if variant.is_some() {
                &ATTRS
            } else {
                &ATTRS[..5]
            },
        })];
        let state = key.map(|k| k.state).unwrap_or_default();
        let stages = key.map(|k| k.stages).unwrap_or_default();
        let mut constants = vec![
            ("specular_add", f64::from(state.specular_add)),
            ("stage0_rgb", stages[0].rgb as f64),
            ("stage0_a", stages[0].alpha as f64),
            (
                "stage0_bias",
                f64::from(f32::from_bits(stages[0].lod_bias_bits).clamp(-32., 32.)),
            ),
            (
                "stage1_bias",
                f64::from(f32::from_bits(stages[1].lod_bias_bits).clamp(-32., 32.)),
            ),
            ("stage0_border", f64::from(stages[0].border_filter)),
            ("stage1_border", f64::from(stages[1].border_filter)),
            ("stage0_key", f64::from(stages[0].color_key)),
            ("stage1_rgb", stages[1].rgb as f64),
            ("stage1_a", stages[1].alpha as f64),
            ("stage1_key", f64::from(stages[1].color_key)),
            (
                "alpha_compare",
                compare(state.alpha_test) as u32 as f64 - 1.0,
            ),
            ("alpha_reference", state.alpha_ref as f64),
            (
                "packed_green_bits",
                key.map_or(0., |k| f64::from(k.packed_green_bits)),
            ),
        ];
        let packed = key.and_then(Key::packed_blend);
        if let Some((src, dst)) = packed {
            constants.push(("src_blend", blend_number(src)));
            constants.push(("dst_blend", blend_number(dst)));
        }
        let blend = state
            .blend
            .filter(|_| packed.is_none())
            .map(|(src, dst)| wgpu::BlendState {
                color: BlendComponent {
                    src_factor: factor(src, false),
                    dst_factor: factor(dst, false),
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: factor(src, true),
                    dst_factor: factor(dst, true),
                    operation: wgpu::BlendOperation::Add,
                },
            });
        let mut stencil = state.stencil.map_or_else(wgpu::StencilState::default, |s| {
            let face = wgpu::StencilFaceState {
                compare: compare(s.test),
                fail_op: stencil_op(s.fail),
                depth_fail_op: stencil_op(s.depth_fail),
                pass_op: stencil_op(s.pass),
            };
            wgpu::StencilState {
                front: face,
                back: face,
                read_mask: u32::from(s.read_mask),
                write_mask: u32::from(s.write_mask),
            }
        });
        if key.is_some_and(|k| k.replace_stencil) {
            let replace = wgpu::StencilFaceState {
                pass_op: wgpu::StencilOperation::Replace,
                ..Default::default()
            };
            stencil = wgpu::StencilState {
                front: replace,
                back: replace,
                read_mask: 255,
                write_mask: 255,
            };
        }
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("legacy pipeline"),
            layout: Some(if packed.is_some() {
                variant.map_or(&self.packed_layout, |v| &v.packed_layout)
            } else if key.is_some() {
                variant.map_or(&self.layout, |v| &v.layout)
            } else {
                &self.present_layout
            }),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(if variant.is_some() {
                    "vs_cube"
                } else if key.is_some() {
                    "vs"
                } else {
                    "screen"
                }),
                compilation_options: Default::default(),
                buffers: if key.is_some() { &buffers } else { &[] },
            },
            primitive: wgpu::PrimitiveState {
                topology: match state.topology {
                    DrawTopology::PointList => wgpu::PrimitiveTopology::PointList,
                    DrawTopology::LineList => wgpu::PrimitiveTopology::LineList,
                    DrawTopology::TriangleList => wgpu::PrimitiveTopology::TriangleList,
                },
                cull_mode: match state.cull {
                    Cull::None => None,
                    Cull::Clockwise => Some(wgpu::Face::Back),
                    Cull::CounterClockwise => Some(wgpu::Face::Front),
                },
                ..Default::default()
            },
            depth_stencil: key
                .and_then(|k| k.depth)
                .map(|format| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(state.depth_write),
                    depth_compare: Some(compare(state.depth_test)),
                    stencil,
                    bias: Default::default(),
                }),
            multisample: wgpu::MultisampleState {
                count: key.map_or(1, |key| key.samples),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(if packed.is_some() {
                    "fs_packed_blend"
                } else if key.is_some() {
                    "fs"
                } else {
                    fullscreen_fragment
                }),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: if key.is_some() { &constants } else { &[] },
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: key.map_or(ColorWrites::ALL, |k| k.color_mask),
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

pub(super) fn compare(value: Compare) -> wgpu::CompareFunction {
    use wgpu::CompareFunction as F;
    match value {
        Compare::Never => F::Never,
        Compare::Less => F::Less,
        Compare::Equal => F::Equal,
        Compare::LessEqual => F::LessEqual,
        Compare::Greater => F::Greater,
        Compare::NotEqual => F::NotEqual,
        Compare::GreaterEqual => F::GreaterEqual,
        Compare::Always => F::Always,
    }
}

pub(super) fn factor(value: BlendFactor, alpha: bool) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as F;
    match value {
        BlendFactor::Constant => F::Constant,
        BlendFactor::InvConstant => F::OneMinusConstant,
        BlendFactor::Zero => F::Zero,
        BlendFactor::One => F::One,
        BlendFactor::SrcColor if alpha => F::SrcAlpha,
        BlendFactor::SrcColor => F::Src,
        BlendFactor::InvSrcColor if alpha => F::OneMinusSrcAlpha,
        BlendFactor::InvSrcColor => F::OneMinusSrc,
        BlendFactor::DstColor if alpha => F::DstAlpha,
        BlendFactor::DstColor => F::Dst,
        BlendFactor::InvDstColor if alpha => F::OneMinusDstAlpha,
        BlendFactor::InvDstColor => F::OneMinusDst,
        BlendFactor::SrcAlpha => F::SrcAlpha,
        BlendFactor::InvSrcAlpha => F::OneMinusSrcAlpha,
        BlendFactor::DstAlpha => F::DstAlpha,
        BlendFactor::InvDstAlpha => F::OneMinusDstAlpha,
        BlendFactor::SrcAlphaSat if alpha => F::One,
        BlendFactor::SrcAlphaSat => F::SrcAlphaSaturated,
        BlendFactor::Src1Color if alpha => F::Src1Alpha,
        BlendFactor::Src1Color => F::Src1,
        BlendFactor::InvSrc1Color if alpha => F::OneMinusSrc1Alpha,
        BlendFactor::InvSrc1Color => F::OneMinusSrc1,
        BlendFactor::Src1Alpha => F::Src1Alpha,
        BlendFactor::InvSrc1Alpha => F::OneMinusSrc1Alpha,
    }
}

pub(super) fn blend_state(
    [rgb, alpha]: [crate::graphics::programmable::Blend; 2],
) -> wgpu::BlendState {
    use crate::graphics::programmable::{Blend, BlendOp};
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
    wgpu::BlendState {
        color: equation(rgb, false),
        alpha: equation(alpha, true),
    }
}

pub(super) fn stencil_state(
    front: crate::graphics::StencilState,
    back: crate::graphics::StencilState,
) -> wgpu::StencilState {
    let face = |state: crate::graphics::StencilState| wgpu::StencilFaceState {
        compare: compare(state.test),
        fail_op: stencil_op(state.fail),
        depth_fail_op: stencil_op(state.depth_fail),
        pass_op: stencil_op(state.pass),
    };
    wgpu::StencilState {
        front: face(front),
        back: face(back),
        read_mask: u32::from(back.read_mask),
        write_mask: u32::from(back.write_mask),
    }
}

pub(super) fn stencil_op(op: crate::graphics::StencilOp) -> wgpu::StencilOperation {
    use crate::graphics::StencilOp as S;
    use wgpu::StencilOperation as W;
    match op {
        S::Keep => W::Keep,
        S::Zero => W::Zero,
        S::Replace => W::Replace,
        S::IncrementClamp => W::IncrementClamp,
        S::DecrementClamp => W::DecrementClamp,
        S::Invert => W::Invert,
        S::IncrementWrap => W::IncrementWrap,
        S::DecrementWrap => W::DecrementWrap,
    }
}

fn blend_number(f: BlendFactor) -> f64 {
    use BlendFactor::*;
    match f {
        Zero => 1.,
        One => 2.,
        SrcColor => 3.,
        InvSrcColor => 4.,
        SrcAlpha => 5.,
        InvSrcAlpha => 6.,
        DstAlpha => 7.,
        InvDstAlpha => 8.,
        DstColor => 9.,
        InvDstColor => 10.,
        SrcAlphaSat => 11.,
        Constant => 14.,
        InvConstant => 15.,
        Src1Color | InvSrc1Color | Src1Alpha | InvSrc1Alpha => {
            unreachable!("fixed-function shaders have a single color source")
        }
    }
}
