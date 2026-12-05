use super::super::compute::typed;
use super::{
    RawPull, State,
    input::{self, INPUT_SLOTS},
    textures, uniforms,
};
use crate::graphics::{
    Cull, RenderError,
    modern::{COLOR_TARGET_SLOTS, Draw, Pipeline, VertexFormat},
    programmable::{Assembly, Blend, IndexWidth, Raster},
};
use crate::shaders::dxbc::ResourceStage;
use std::rc::{Rc, Weak};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    program: *const Pipeline,
    sampler_biases: [textures::SamplerSettings; 2],
    pub(super) sampled_atlas: textures::atlas::Mode,
    strides: [u32; INPUT_SLOTS],
    raster: Raster,
    depth_bias_slope: u32,
    depth_bias_clamp: u32,
    depth_clip_enable: bool,
    front_counter_clockwise: bool,
    viewport_depth: [u32; 2],
    depth: Option<wgpu::TextureFormat>,
    colors: [Option<wgpu::TextureFormat>; COLOR_TARGET_SLOTS],
    pub(super) write_masks: [u8; COLOR_TARGET_SLOTS],
    blends: [Option<[Blend; 2]>; COLOR_TARGET_SLOTS],
    alpha_to_coverage: bool,
    dual_source: bool,
    samples: u32,
    strip_index: Option<IndexWidth>,
    remap_vertex_id: bool,
    pub(super) pulled: bool,
    pub(super) pull_varyings: bool,
    pub(super) raw_pull: Option<RawPull>,
    pub(super) demand_vertex: Option<super::demand::Vertex>,
    storage_constants: u32,
    pub(super) storage_layout: Option<typed::Layout>,
}

impl Key {
    pub(super) fn new(
        draw: &Draw<'_>,
        strides: [u32; INPUT_SLOTS],
        depth: Option<wgpu::TextureFormat>,
        samples: u32,
        colors: [Option<wgpu::TextureFormat>; COLOR_TARGET_SLOTS],
        ([remap_vertex_id, pulled, pull_varyings], sampled_atlas): (
            [bool; 3],
            textures::atlas::Mode,
        ),
        storage_constants: u32,
    ) -> Self {
        let mut raster = draw.raster.clone();
        let triangle = matches!(
            draw.pipeline.topology,
            Assembly::Triangles | Assembly::TriangleStrip
        );
        if !triangle {
            raster.depth_bias = 0;
        }
        let output_masks = draw.pipeline.pixel_target_write_masks();
        let write_masks = std::array::from_fn(|slot| {
            draw.targets[slot].map_or(0, |target| {
                draw.color_outputs[slot].write_mask
                    & output_masks[slot]
                    & super::super::color_mask(target).bits() as u8
            })
        });
        Self {
            program: Rc::as_ptr(draw.pipeline),
            sampler_biases: [ResourceStage::Vertex, ResourceStage::Pixel]
                .map(|stage| textures::SamplerSettings::draw(draw, stage, sampled_atlas.enabled())),
            sampled_atlas,
            strides,
            raster,
            depth_bias_slope: if !triangle || depth.is_none() || draw.depth_bias_slope == 0.0 {
                0
            } else {
                draw.depth_bias_slope.to_bits()
            },
            depth_bias_clamp: if !triangle || depth.is_none() || draw.depth_bias_clamp == 0.0 {
                0
            } else {
                draw.depth_bias_clamp.to_bits()
            },
            depth_clip_enable: draw.depth_clip_enable,
            front_counter_clockwise: draw.front_counter_clockwise,
            viewport_depth: if depth.is_some()
                && (draw.pipeline.writes_depth()
                    || (samples == 1 && depth == Some(wgpu::TextureFormat::Depth24PlusStencil8)))
            {
                [draw.viewport.near, draw.viewport.far].map(f32::to_bits)
            } else {
                [0.0_f32.to_bits(), 1.0_f32.to_bits()]
            },
            depth,
            colors,
            write_masks,
            blends: std::array::from_fn(|slot| {
                (write_masks[slot] != 0)
                    .then_some(draw.color_outputs[slot].blend)
                    .flatten()
            }),
            dual_source: draw.uses_dual_source_blend(),
            alpha_to_coverage: draw.alpha_to_coverage
                && samples > 1
                && !draw.pipeline.writes_coverage(),
            samples,
            remap_vertex_id,
            pulled,
            pull_varyings,
            raw_pull: None,
            demand_vertex: None,
            storage_constants,
            storage_layout: None,
            strip_index: if input::strip(draw.pipeline.topology) {
                draw.indices.map(|index| index.format)
            } else {
                None
            },
        }
    }
}

pub(super) struct Cached {
    owner: Weak<Pipeline>,
    pipeline: wgpu::RenderPipeline,
    groups: [Option<wgpu::BindGroupLayout>; 2],
}

impl State {
    pub(super) fn index_remap_layout(&mut self, device: &wgpu::Device) -> &wgpu::BindGroupLayout {
        self.index_remap_layout.get_or_insert_with(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D original index lookup"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(4),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(16),
                        },
                        count: None,
                    },
                ],
            })
        })
    }

    pub(super) fn pipeline(
        &mut self,
        key: &Key,
        program: &Rc<Pipeline>,
        device: &wgpu::Device,
    ) -> Result<(wgpu::RenderPipeline, [Option<wgpu::BindGroupLayout>; 2]), RenderError> {
        if let Some(cached) = self.pipelines.get(key) {
            return Ok((cached.pipeline.clone(), cached.groups.clone()));
        }
        if self.pipelines.len() >= 256 {
            self.pipelines
                .retain(|_, cached| cached.owner.strong_count() != 0);
            if self.pipelines.len() >= 256 {
                self.pipelines.clear();
            }
        }
        self.pipelines
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        use crate::{graphics::modern::SoftwareVertex, shaders::dxbc};
        let mut source = if key.pull_varyings {
            let Some(stages) = program.software.as_ref() else {
                return Err(RenderError::InvalidCall);
            };
            let (SoftwareVertex::Captured { outputs, .. }, Some(pixel)) =
                (&stages.vertex, &stages.pixel)
            else {
                return Err(RenderError::InvalidCall);
            };
            let vertices = match program.topology {
                Assembly::Points => 1,
                Assembly::Lines => 2,
                Assembly::Triangles => 3,
                _ => return Err(RenderError::Unsupported),
            };
            std::borrow::Cow::Owned(
                dxbc::Pipeline::captured_interpolation_source(
                    outputs,
                    pixel,
                    vertices,
                    key.strides[0],
                    program.uses_texture_load(),
                )
                .map_err(|_| RenderError::InvalidCall)?,
            )
        } else {
            std::borrow::Cow::Borrowed(program.source.as_ref())
        };
        if let Some(layout) = key.storage_layout {
            source = std::borrow::Cow::Owned(crate::shaders::dxbc::specialize_pixel_storage(
                &source,
                &program.pixel_storage_textures,
                &layout.formats.map(|format| format.map(typed::Format::wgsl)),
                &layout.atomic_groups,
                textures::GROUP,
            ));
            if layout.uses_packed_color_codec() {
                source = super::super::software::with_color_encoding(&source).into();
            }
        }
        if key.pulled && !key.pull_varyings {
            let captured;
            let vertex = match program.software.as_ref().map(|stages| &stages.vertex) {
                Some(SoftwareVertex::Guest(vertex)) => vertex.as_ref(),
                Some(SoftwareVertex::Captured { outputs, .. }) => {
                    captured = crate::shaders::dxbc::Shader::from_captured_outputs(outputs)
                        .map_err(|_| RenderError::InvalidCall)?;
                    &captured
                }
                None => return Err(RenderError::Unsupported),
            };
            if let Some(pull) = key.raw_pull {
                source.to_mut().push_str(&vertex.vertex_raw_pull_source(
                    &program.inputs,
                    &program.instance_steps,
                    pull.mode.paged(),
                    pull.index_arity,
                    pull.remap_instance,
                ));
            } else {
                source.to_mut().push_str(&vertex.vertex_pull_source(
                    &program.inputs,
                    &key.strides,
                    key.remap_vertex_id,
                ));
            }
        }
        if key.storage_constants != 0 {
            source =
                std::borrow::Cow::Owned(uniforms::storage_source(&source, key.storage_constants));
        }
        for (biases, stage) in key
            .sampler_biases
            .iter()
            .zip([ResourceStage::Vertex, ResourceStage::Pixel])
        {
            source = biases.specialize(source, stage);
        }
        let mut source = key.sampled_atlas.source(source, textures::GROUP);
        if key.dual_source {
            // The DXBC outputs stay distinct in the body and share slot zero at the render entry.
            let source = source.to_mut();
            *source = source
                .replace("@location(0) color0:", "@location(0) @blend_src(0) color0:")
                .replace("@location(1) color1:", "@location(0) @blend_src(1) color1:");
            source.insert_str(0, "enable dual_source_blending;\n");
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D modern shaders"),
            source: wgpu::ShaderSource::Wgsl(source),
        });
        let attributes: Vec<Vec<_>> = if key.pulled {
            Vec::new()
        } else {
            program
                .inputs
                .iter()
                .map(|input| {
                    input
                        .attributes
                        .iter()
                        .map(|attribute| wgpu::VertexAttribute {
                            format: vertex_format(attribute.format),
                            offset: attribute.offset.into(),
                            shader_location: attribute.location,
                        })
                        .collect()
                })
                .collect()
        };
        let buffers: Vec<_> = program
            .inputs
            .iter()
            .zip(&attributes)
            .zip(key.strides)
            .map(|((input, attributes), stride)| {
                Some(wgpu::VertexBufferLayout {
                    array_stride: stride.into(),
                    step_mode: if input.per_instance {
                        wgpu::VertexStepMode::Instance
                    } else {
                        wgpu::VertexStepMode::Vertex
                    },
                    attributes,
                })
            })
            .collect();
        let constants = uniforms::layout(device, &program.constants, key.storage_constants);
        let textures = self.texture_cache.layout(
            device,
            program,
            key.storage_layout.as_ref(),
            key.sampled_atlas,
        );
        let ids = (key.demand_vertex.is_some()
            || key.raw_pull.is_some()
            || program.uses_vertex_id()
            || program.uses_instance_id())
        .then(|| {
            self.draw_ids
                .layout_with_mesh(
                    device,
                    key.demand_vertex == Some(super::demand::Vertex::Mesh),
                )
                .clone()
        });
        let auxiliary = if let Some(pull) = key.raw_pull {
            Some(
                self.pull
                    .raw_layout(device, pull.mode, pull.index_arity != 0),
            )
        } else if key.pulled {
            Some(self.pull.layout(device, key.pull_varyings))
        } else {
            key.remap_vertex_id.then(|| self.index_remap_layout(device))
        };
        let groups = [
            constants.as_ref(),
            ids.as_ref(),
            textures.as_ref(),
            auxiliary,
        ];
        let layout = groups.iter().rposition(Option::is_some).map(|last| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Direct3D modern bindings"),
                bind_group_layouts: &groups[..=last],
                immediate_size: 0,
            })
        });
        let targets: [_; COLOR_TARGET_SLOTS] = std::array::from_fn(|slot| {
            key.colors[slot].map(|format| wgpu::ColorTargetState {
                format,
                blend: key.blends[slot].map(super::super::pipeline::blend_state),
                write_mask: wgpu::ColorWrites::from_bits_truncate(key.write_masks[slot].into()),
            })
        });
        let target_count = targets
            .iter()
            .rposition(Option::is_some)
            .map_or(0, |slot| slot + 1);
        let quantize_depth =
            key.depth == Some(wgpu::TextureFormat::Depth24PlusStencil8) && key.samples == 1;
        let depth_constants = [
            (
                "dx_viewport_near",
                f64::from(f32::from_bits(key.viewport_depth[0])),
            ),
            (
                "dx_viewport_far",
                f64::from(f32::from_bits(key.viewport_depth[1])),
            ),
            (
                "dx_depth_bias",
                f64::from(key.raster.depth_bias as f32 / 16_777_215.0),
            ),
            (
                "dx_slope_bias",
                f64::from(f32::from_bits(key.depth_bias_slope)),
            ),
            (
                "dx_depth_bias_clamp",
                f64::from(f32::from_bits(key.depth_bias_clamp)),
            ),
        ];
        let mut fragment_constants = Vec::new();
        if quantize_depth {
            fragment_constants.extend(depth_constants);
        } else if key.depth.is_some() && program.writes_depth() {
            fragment_constants.extend(&depth_constants[..2]);
        }
        if program.reads_coverage() {
            fragment_constants.push(("dx_input_sample_mask", f64::from(key.raster.sample_mask)));
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Direct3D modern draw"),
            layout: layout.as_ref(),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(if key.demand_vertex.is_some() {
                    "vertex_demand"
                } else if key.raw_pull.is_some() {
                    "vertex_raw_pulled"
                } else if key.pulled {
                    "vertex_pulled"
                } else if key.remap_vertex_id {
                    "vertex_remapped"
                } else {
                    "vertex_main"
                }),
                compilation_options: Default::default(),
                buffers: if key.pulled { &[] } else { &buffers },
            },
            primitive: wgpu::PrimitiveState {
                topology: primitive_topology(program.topology),
                strip_index_format: key.strip_index.map(index_format),
                unclipped_depth: !key.depth_clip_enable,
                front_face: if key.front_counter_clockwise {
                    wgpu::FrontFace::Ccw
                } else {
                    wgpu::FrontFace::Cw
                },
                cull_mode: match (key.raster.cull, key.front_counter_clockwise) {
                    (Cull::None, _) => None,
                    (Cull::Clockwise, true) | (Cull::CounterClockwise, false) => {
                        Some(wgpu::Face::Back)
                    }
                    (Cull::Clockwise, false) | (Cull::CounterClockwise, true) => {
                        Some(wgpu::Face::Front)
                    }
                },
                ..Default::default()
            },
            depth_stencil: key.depth.map(|format| {
                use super::super::pipeline::{compare, stencil_state};
                wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(key.raster.depth_write),
                    depth_compare: Some(compare(key.raster.depth_test)),
                    stencil: key
                        .raster
                        .stencil
                        .map(|cw| {
                            let ccw = key.raster.ccw_stencil.unwrap_or(cw);
                            if key.front_counter_clockwise {
                                stencil_state(ccw, cw)
                            } else {
                                stencil_state(cw, ccw)
                            }
                        })
                        .unwrap_or_default(),
                    bias: if quantize_depth {
                        Default::default()
                    } else {
                        wgpu::DepthBiasState {
                            constant: key.raster.depth_bias,
                            slope_scale: f32::from_bits(key.depth_bias_slope),
                            clamp: f32::from_bits(key.depth_bias_clamp),
                        }
                    },
                }
            }),
            multisample: wgpu::MultisampleState {
                count: key.samples,
                mask: u64::from(key.raster.sample_mask),
                alpha_to_coverage_enabled: key.alpha_to_coverage,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(if quantize_depth {
                    "pixel_depth24_main"
                } else {
                    "pixel_main"
                }),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &fragment_constants,
                    ..Default::default()
                },
                targets: &targets[..target_count],
            }),
            multiview_mask: None,
            cache: None,
        });
        let groups = [constants, textures];
        self.pipelines.insert(
            key.clone(),
            Cached {
                owner: Rc::downgrade(program),
                pipeline: pipeline.clone(),
                groups: groups.clone(),
            },
        );
        Ok((pipeline, groups))
    }
}

fn primitive_topology(topology: Assembly) -> wgpu::PrimitiveTopology {
    match topology {
        Assembly::Points => wgpu::PrimitiveTopology::PointList,
        Assembly::Lines => wgpu::PrimitiveTopology::LineList,
        Assembly::LineStrip => wgpu::PrimitiveTopology::LineStrip,
        Assembly::Triangles => wgpu::PrimitiveTopology::TriangleList,
        Assembly::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
    }
}

pub(super) fn index_format(format: IndexWidth) -> wgpu::IndexFormat {
    match format {
        IndexWidth::U16 => wgpu::IndexFormat::Uint16,
        IndexWidth::U32 => wgpu::IndexFormat::Uint32,
    }
}

fn vertex_format(format: VertexFormat) -> wgpu::VertexFormat {
    use VertexFormat as D;
    use wgpu::VertexFormat as W;
    match format {
        D::Packed(_) => unreachable!("packed attributes are read through storage"),
        D::Float1 => W::Float32,
        D::Float2 => W::Float32x2,
        D::Float3 => W::Float32x3,
        D::Float4 => W::Float32x4,
        D::Uint1 => W::Uint32,
        D::Uint2 => W::Uint32x2,
        D::Uint3 => W::Uint32x3,
        D::Uint4 => W::Uint32x4,
        D::Sint1 => W::Sint32,
        D::Sint2 => W::Sint32x2,
        D::Sint3 => W::Sint32x3,
        D::Sint4 => W::Sint32x4,
        D::Unorm8x4 => W::Unorm8x4,
        D::Uint8x4 => W::Uint8x4,
        D::Sint16x2 => W::Sint16x2,
        D::Sint16x4 => W::Sint16x4,
        D::Snorm16x2 => W::Snorm16x2,
        D::Snorm16x4 => W::Snorm16x4,
    }
}
