use super::{
    AttachmentState, Bindings, CONSTANT_SLOTS, ContextState, Error, FeatureLevel, ImmediateContext,
    LayoutState, Result,
    output::DrawOutput,
    sampling::{SAMPLER_SLOTS, has_conditional_npot_wrap},
    stage_index,
};
use crate::{
    direct3d11::shader::{arbitrary_input_count, shader_error},
    graphics::{Renderer, modern, programmable::Assembly},
    shaders::dxbc,
};
use std::{ops::Range, rc::Rc};

pub(super) struct PreparedDraw {
    targets: [Option<Rc<AttachmentState>>; modern::COLOR_TARGET_SLOTS],
    depth: Option<Rc<AttachmentState>>,
    pipeline: Rc<modern::Pipeline>,
    geometry: Option<PreparedGeometry>,
    streams: Vec<Option<modern::VertexStream>>,
    indices: Option<modern::IndexBuffer>,
    constants: [[Option<modern::BufferData>; CONSTANT_SLOTS]; 2],
    textures: [Vec<Option<modern::TextureView>>; 2],
    samplers: [[Option<modern::SamplerDesc>; SAMPLER_SLOTS]; 2],
    viewport: modern::Viewport,
    output: DrawOutput,
}

struct PreparedGeometry {
    plan: Rc<modern::GeometryPipeline>,
    vertex_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
    geometry_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
}

#[derive(Clone)]
struct Program {
    raster: Rc<modern::Pipeline>,
    geometry: Option<Rc<modern::GeometryPipeline>>,
}

pub(super) struct ProgramVariant {
    vertex: Rc<dxbc::Shader>,
    pixel: Option<Rc<dxbc::Shader>>,
    layout: Option<Rc<LayoutState>>,
    program: Program,
    topology: Assembly,
    geometry: Option<Rc<dxbc::GeometryShader>>,
}

impl ContextState {
    fn program(&self, bindings: &Bindings, topology: Assembly) -> Result<Program> {
        let vertex = bindings
            .vertex_shader
            .as_ref()
            .ok_or(Error::INVALID_ARGUMENT)?;
        let pixel = bindings.pixel_shader.as_ref();
        let layout = bindings.layout.as_ref();
        let geometry = bindings.geometry.shader.as_ref();
        let mut programs = self.programs.borrow_mut();
        if let Some(variant) = programs.iter().find(|variant| {
            variant.topology == topology
                && match (&variant.geometry, geometry) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                }
                && Rc::ptr_eq(&variant.vertex, vertex)
                && match (variant.pixel.as_ref(), pixel) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                }
                && match (variant.layout.as_ref(), layout) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                }
        }) {
            return Ok(variant.program.clone());
        }

        if !layout.map_or_else(
            || arbitrary_input_count(vertex) == 0,
            |layout| layout.accepts(vertex),
        ) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let inputs = layout.map_or_else(Vec::new, |layout| layout.inputs.clone());
        let (raster, linked_geometry) = if let Some(geometry) = geometry {
            let (raster, plan) = crate::direct3d11::geometry::link(
                vertex,
                geometry,
                pixel.map(Rc::as_ref),
                inputs,
                topology,
            )?;
            (raster, Some(Rc::new(plan)))
        } else {
            let program = match pixel {
                Some(pixel) => dxbc::Pipeline::link(vertex, pixel),
                None => dxbc::Pipeline::link_without_pixel(vertex),
            }
            .map_err(shader_error)?;
            (
                modern::Pipeline::from_dxbc(&program, inputs, topology),
                None,
            )
        };
        let program = Program {
            raster: Rc::new(raster),
            geometry: linked_geometry,
        };
        if programs.len() == 16 {
            programs.remove(0);
        }
        programs.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        programs.push(ProgramVariant {
            vertex: vertex.clone(),
            pixel: pixel.cloned(),
            layout: layout.cloned(),
            program: program.clone(),
            topology,
            geometry: geometry.cloned(),
        });
        Ok(program)
    }

    fn prepared(&self, downlevel: bool) -> Result<Option<Rc<PreparedDraw>>> {
        let mut bindings = self.bindings.borrow_mut();
        if let Some(prepared) = &bindings.prepared {
            return Ok(Some(prepared.clone()));
        }
        let (Some(viewport), Some(topology)) = (bindings.viewport, bindings.topology) else {
            return Ok(None);
        };
        if viewport.width == 0.0
            || viewport.height == 0.0
            || (bindings.targets.iter().all(Option::is_none) && bindings.depth.is_none())
        {
            return Ok(None);
        }
        let Program {
            raster: pipeline,
            geometry,
        } = self.program(&bindings, topology)?;
        let inputs = geometry
            .as_ref()
            .map_or(pipeline.inputs(), |plan| plan.inputs.as_slice());
        let len = inputs.last().map_or(0, |input| input.slot as usize + 1);
        let mut streams = vec![None; len];
        for input in inputs {
            let binding = bindings.vertex[input.slot as usize]
                .as_ref()
                .ok_or(Error::INVALID_ARGUMENT)?;
            streams[input.slot as usize] = Some(modern::VertexStream {
                slot: input.slot,
                data: binding.resource.draw_data()?,
                byte_offset: binding.offset,
                stride: binding.stride,
                per_instance: input.per_instance,
            });
        }
        let mut constants = Default::default();
        let slots: &mut [[Option<modern::BufferData>; CONSTANT_SLOTS]; 2] = &mut constants;
        for buffer in &pipeline.constants {
            let stage = stage_index(buffer.stage);
            let slot = buffer.slot as usize;
            slots[stage][slot] = bindings.constants[stage][slot]
                .as_ref()
                .map(|resource| resource.draw_data())
                .transpose()?;
        }
        let mut textures: [Vec<_>; 2] = Default::default();
        for texture in pipeline.textures() {
            let (stage, slot) = (stage_index(texture.stage), texture.slot as usize);
            if let Some(view) = bindings.resources.textures[stage]
                .get(slot)
                .and_then(Option::as_ref)
            {
                if view.levels.iter().any(|level| level.leased()) {
                    return Err(Error::INVALID_CALL);
                }
                if textures[stage].len() <= slot {
                    textures[stage].resize(slot + 1, None);
                }
                textures[stage][slot] = Some(view.texture_view());
            }
        }
        let mut samplers = [[None; SAMPLER_SLOTS]; 2];
        for sampler in pipeline.samplers() {
            let (stage, slot) = (stage_index(sampler.stage), sampler.slot as usize);
            samplers[stage][slot] = bindings.resources.samplers[stage][slot].as_deref().copied();
        }
        if downlevel
            && pipeline.sample_pairs().iter().any(|pair| {
                let stage = stage_index(pair.stage);
                has_conditional_npot_wrap(
                    textures[stage]
                        .get(pair.texture_slot as usize)
                        .and_then(Option::as_ref),
                    samplers[stage][pair.sampler_slot as usize],
                )
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let geometry = geometry
            .map(|plan| -> Result<_> {
                let capture = |memory: &[Option<Rc<super::super::resources::BufferStorage>>;
                                    CONSTANT_SLOTS],
                               constants: &[dxbc::ComputeConstantBuffer]|
                 -> Result<_> {
                    let mut result = std::array::from_fn(|_| None);
                    for constant in constants {
                        let slot = constant.slot as usize;
                        if let Some(bound) = &memory[slot] {
                            if bound.is_mapped() {
                                return Err(Error::INVALID_CALL);
                            }
                            result[slot] = Some(bound.memory.clone());
                        }
                    }
                    Ok(result)
                };
                Ok(PreparedGeometry {
                    vertex_constants: capture(
                        &bindings.constants[0],
                        plan.capture.constant_buffers(),
                    )?,
                    geometry_constants: capture(
                        &bindings.geometry.constants,
                        plan.shader.constant_buffers(),
                    )?,
                    plan,
                })
            })
            .transpose()?;
        let prepared = Rc::new(PreparedDraw {
            targets: bindings.targets.clone(),
            depth: bindings.depth.clone(),
            pipeline,
            geometry,
            streams,
            indices: bindings.index.as_ref().and_then(|bound| {
                bound
                    .resource
                    .draw_data()
                    .ok()
                    .map(|data| modern::IndexBuffer {
                        data,
                        byte_offset: bound.offset,
                        format: bound.format,
                    })
            }),
            constants,
            textures,
            samplers,
            viewport,
            output: bindings.output.prepare(
                bindings.cull,
                bindings.depth.as_ref().map(|depth| depth.image().format()),
                bindings
                    .targets
                    .iter()
                    .flatten()
                    .next()
                    .or(bindings.depth.as_ref())
                    .map_or(1, |view| view.image().sample_count()),
            ),
        });
        bindings.prepared = Some(prepared.clone());
        Ok(Some(prepared))
    }
}

impl ImmediateContext {
    pub fn draw(
        &self,
        renderer: &mut impl Renderer,
        vertex_count: u32,
        start_vertex: u32,
    ) -> Result<()> {
        self.submit_draw(renderer, range(start_vertex, vertex_count)?, None, 0..1)
    }

    pub fn draw_indexed(
        &self,
        renderer: &mut impl Renderer,
        index_count: u32,
        start_index: u32,
        base_vertex: i32,
    ) -> Result<()> {
        self.submit_draw(
            renderer,
            range(start_index, index_count)?,
            Some(base_vertex),
            0..1,
        )
    }

    pub fn draw_instanced(
        &self,
        renderer: &mut impl Renderer,
        vertex_count: u32,
        instance_count: u32,
        start_vertex: u32,
        start_instance: u32,
    ) -> Result<()> {
        if self
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
        {
            self.0.dxgi_device().check_renderer(renderer)?;
            return Err(Error::UNSUPPORTED);
        }
        self.submit_draw(
            renderer,
            range(start_vertex, vertex_count)?,
            None,
            range(start_instance, instance_count)?,
        )
    }

    pub fn draw_indexed_instanced(
        &self,
        renderer: &mut impl Renderer,
        index_count: u32,
        instance_count: u32,
        start_index: u32,
        base_vertex: i32,
        start_instance: u32,
    ) -> Result<()> {
        if self
            .0
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level9_3)
        {
            self.0.dxgi_device().check_renderer(renderer)?;
            return Err(Error::UNSUPPORTED);
        }
        self.submit_draw(
            renderer,
            range(start_index, index_count)?,
            Some(base_vertex),
            range(start_instance, instance_count)?,
        )
    }

    pub(in crate::direct3d11) fn submit_draw(
        &self,
        renderer: &mut impl Renderer,
        range: Range<u32>,
        base_vertex: Option<i32>,
        instances: Range<u32>,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if range.is_empty() || instances.is_empty() {
            return Ok(());
        }
        let downlevel = self
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3);
        let Some(prepared) = self.context_state().prepared(downlevel)? else {
            return Ok(());
        };
        let indices = if base_vertex.is_some() {
            Some(prepared.indices.as_ref().ok_or(Error::INVALID_ARGUMENT)?)
        } else {
            None
        };
        let draw = modern::Draw {
            targets: std::array::from_fn(|slot| {
                prepared.targets[slot].as_ref().map(|view| view.image())
            }),
            depth: prepared.depth.as_ref().map(|depth| depth.image()),
            pipeline: &prepared.pipeline,
            geometry: prepared.geometry.as_ref().map(|pass| modern::GeometryDraw {
                pipeline: &pass.plan,
                vertex_constants: &pass.vertex_constants,
                geometry_constants: &pass.geometry_constants,
            }),
            streams: &prepared.streams,
            indices,
            constants: [&prepared.constants[0], &prepared.constants[1]],
            textures: [&prepared.textures[0], &prepared.textures[1]],
            samplers: [&prepared.samplers[0], &prepared.samplers[1]],
            range,
            base_vertex: base_vertex.unwrap_or(0),
            instances,
            viewport: prepared.viewport,
            raster: prepared.output.raster.clone(),
            color_outputs: prepared.output.color_outputs,
            alpha_to_coverage: prepared.output.alpha_to_coverage,
            depth_bias_slope: prepared.output.depth_bias_slope,
            stencil_reference: prepared.output.stencil_reference,
            blend_constant: prepared.output.blend_constant,
            scissor: prepared.output.scissor,
        };
        let scopes = {
            let active = self.context_state().occlusion.borrow();
            (!active.is_empty()).then(|| active.clone())
        };
        let result = match scopes {
            None => renderer.draw_modern(&draw),
            Some(scopes) => renderer.draw_modern_with_occlusion(&draw, &scopes),
        };
        result.map_err(|error| self.0.render_error(error))
    }
}

pub(in crate::direct3d11) fn range(first: u32, count: u32) -> Result<Range<u32>> {
    Ok(first..first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?)
}
