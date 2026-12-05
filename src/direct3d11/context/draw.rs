use super::{
    AttachmentState, Bindings, CONSTANT_SLOTS, ContextState, Device, Error, FeatureLevel,
    ImmediateContext, LayoutState, Result,
    output::DrawOutput,
    sampling::{DRAW_RESOURCE_STAGES, SAMPLER_SLOTS, has_conditional_npot_wrap, resource_index},
    stage_index,
};
use crate::direct3d11::uav_slots::UavSlots;
use crate::{
    direct3d11::shader::{arbitrary_input_count, component_type, shader_error},
    graphics::{
        Renderer,
        modern::{self, InputTopology},
        programmable::IndexWidth,
    },
    shaders::dxbc,
};
use std::{ops::Range, rc::Rc};

struct IndirectDraw {
    prepared: Rc<PreparedDraw>,
    indexed: bool,
    occlusion: Rc<Vec<modern::BufferMemory>>,
    counted_occlusion: Rc<Vec<modern::BufferMemory>>,
    pipeline_statistics: Option<Rc<Vec<modern::BufferMemory>>>,
    stream_queries: Rc<Vec<modern::StreamOutputQueryScope>>,
    predicate: Option<modern::Predicate>,
}

impl IndirectDraw {
    fn packet(&self) -> Result<modern::Draw<'_>> {
        let indices = if self.indexed {
            Some(
                self.prepared
                    .indices
                    .as_ref()
                    .map_err(|&error| error)?
                    .as_ref()
                    .ok_or(Error::UNSUPPORTED)?,
            )
        } else {
            None
        };
        Ok(modern::Draw {
            occlusion_counts: &self.counted_occlusion,
            pipeline_statistics: self
                .pipeline_statistics
                .as_deref()
                .map_or(&[], Vec::as_slice),
            predicate: self.predicate.as_ref(),
            ..self
                .prepared
                .packet(indices, 0..0, 0, 0..0, &self.stream_queries)
        })
    }
}

pub(super) struct PreparedDraw {
    targets: [Option<Rc<AttachmentState>>; modern::COLOR_TARGET_SLOTS],
    depth: Option<Rc<AttachmentState>>,
    pipeline: Rc<modern::Pipeline>,
    raster_enabled: bool,
    geometry: Option<PreparedGeometry>,
    tessellation: Option<PreparedTessellation>,
    streams: Vec<Option<modern::VertexStream>>,
    indices: Result<Option<modern::IndexBuffer>>,
    constants: [[Option<modern::BufferData>; CONSTANT_SLOTS]; 2],
    textures: [Vec<Option<modern::TextureView>>; DRAW_RESOURCE_STAGES],
    rotating_srvs: Vec<(Rc<crate::direct3d11::texture::ViewState>, usize)>,
    keyed_resources: Vec<Rc<crate::dxgi::KeyedState>>,
    shader_resources: [Vec<Option<modern::StorageView>>; DRAW_RESOURCE_STAGES],
    pixel_uavs: UavSlots<modern::StorageView>,
    pixel_storage_textures: Vec<Option<modern::StorageTextureView>>,
    samplers: [[Option<modern::SamplerBinding>; SAMPLER_SLOTS]; DRAW_RESOURCE_STAGES],
    viewport: modern::Viewport,
    viewports: Rc<[modern::Viewport]>,
    output: DrawOutput,
}

struct PreparedGeometry {
    plan: Rc<modern::GeometryPipeline>,
    vertex_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
    geometry_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
    stream_outputs: [Option<modern::StreamOutputBuffer>; 4],
}

struct PreparedTessellation {
    plan: Rc<modern::TessellationPipeline>,
    vertex_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
    hull_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
    domain_constants: [Option<modern::BufferMemory>; CONSTANT_SLOTS],
}

#[derive(Clone)]
struct Program {
    raster: Rc<modern::Pipeline>,
    geometry: Option<Rc<modern::GeometryPipeline>>,
    tessellation: Option<Rc<modern::TessellationPipeline>>,
}

pub(super) struct ProgramVariant {
    vertex: Rc<dxbc::Shader>,
    pixel: Option<Rc<dxbc::Shader>>,
    layout: Option<Rc<LayoutState>>,
    program: Program,
    topology: InputTopology,
    null_inputs: u32,
    geometry: Option<Rc<super::super::geometry::Program>>,
    hull: Option<Rc<dxbc::HullShader>>,
    domain: Option<Rc<dxbc::DomainShader>>,
}

fn same_binding<T>(a: Option<&Rc<T>>, b: Option<&Rc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

impl ContextState {
    fn program(&self, bindings: &Bindings, topology: InputTopology) -> Result<Program> {
        let vertex = bindings
            .vertex_shader
            .as_ref()
            .map(|shader| &shader.program)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let layout = bindings.layout.as_ref();
        let geometry = bindings
            .geometry
            .shader
            .as_ref()
            .map(|shader| &shader.program);
        let pixel = bindings
            .pixel_shader
            .as_ref()
            .map(|shader| &shader.program)
            .filter(|_| {
                geometry
                    .and_then(|program| program.stream_output.as_deref())
                    .is_none_or(|stream| stream.rasterized_stream.is_some())
            });
        let hull = bindings
            .tessellation
            .hull
            .as_ref()
            .map(|shader| &shader.program);
        let domain = bindings
            .tessellation
            .domain
            .as_ref()
            .map(|shader| &shader.program);
        let null_inputs = layout.map_or(0, |layout| {
            layout.inputs.iter().fold(0, |mask, input| {
                mask | (u32::from(bindings.vertex[input.slot as usize].is_none()) << input.slot)
            })
        });
        let mut programs = self.programs.borrow_mut();
        if let Some(variant) = programs.iter().find(|variant| {
            variant.topology == topology
                && variant.null_inputs == null_inputs
                && same_binding(variant.geometry.as_ref(), geometry)
                && same_binding(variant.hull.as_ref(), hull)
                && same_binding(variant.domain.as_ref(), domain)
                && Rc::ptr_eq(&variant.vertex, vertex)
                && same_binding(variant.pixel.as_ref(), pixel)
                && same_binding(variant.layout.as_ref(), layout)
        }) {
            return Ok(variant.program.clone());
        }

        if !layout.map_or_else(
            || arbitrary_input_count(vertex) == 0,
            |layout| layout.accepts(vertex),
        ) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut inputs = layout.map_or_else(Vec::new, |layout| layout.inputs.clone());
        for input in &mut inputs {
            if null_inputs & (1 << input.slot) != 0 {
                // Null D3D inputs return zero in all lanes, including the missing W of a narrow format.
                for attribute in &mut input.attributes {
                    attribute.offset = 0;
                    attribute.format = match component_type(attribute.format) {
                        dxbc::ComponentType::Float => modern::VertexFormat::Float4,
                        dxbc::ComponentType::Uint => modern::VertexFormat::Uint4,
                        dxbc::ComponentType::Sint => modern::VertexFormat::Sint4,
                    };
                }
            }
        }
        let instance_steps =
            layout.map_or([1; super::VERTEX_SLOTS], |layout| layout.instance_steps);
        let (raster, geometry_plan, tessellation) = match (topology, hull, domain, geometry) {
            (topology, None, None, Some(geometry)) => {
                let (raster, plan) = crate::direct3d11::geometry::link(
                    vertex,
                    geometry,
                    pixel.map(Rc::as_ref),
                    inputs,
                    topology,
                    instance_steps,
                )?;
                (raster, Some(Rc::new(plan)), None)
            }
            (InputTopology::Adjacency(_), None, None, None) => {
                let program = crate::direct3d11::geometry::Program {
                    stage: modern::GeometryStage::Passthrough(Rc::from(vertex.outputs())),
                    stream_output: None,
                };
                let (raster, plan) = crate::direct3d11::geometry::link(
                    vertex,
                    &program,
                    pixel.map(Rc::as_ref),
                    inputs,
                    topology,
                    instance_steps,
                )?;
                (raster, Some(Rc::new(plan)), None)
            }
            (InputTopology::Regular(topology), None, None, None) => {
                let program = match pixel {
                    Some(pixel) => dxbc::Pipeline::link(vertex, pixel),
                    None => dxbc::Pipeline::link_without_pixel(vertex),
                }
                .map_err(shader_error)?;
                (
                    modern::Pipeline::from_dxbc(&program, inputs, topology),
                    None,
                    None,
                )
            }
            (InputTopology::Patch(points), Some(hull), Some(domain), geometry) => {
                let (raster, plan, geometry) = crate::direct3d11::tessellation::link(
                    vertex,
                    hull,
                    domain,
                    geometry,
                    pixel.map(Rc::as_ref),
                    inputs,
                    points,
                )?;
                (raster, geometry.map(Rc::new), Some(Rc::new(plan)))
            }
            _ => return Err(Error::INVALID_CALL),
        };
        let mut raster = modern::Pipeline {
            instance_steps,
            ..raster
        };
        let gs = geometry_plan
            .as_ref()
            .and_then(|plan| plan.stage.shader())
            .and_then(|shader| shader.uav_shader());
        let hs = tessellation
            .as_ref()
            .map_or(&[][..], |plan| plan.hull.buffer_uavs());
        let ds = tessellation
            .as_ref()
            .and_then(|plan| plan.domain.uav_shader());
        if vertex.has_unordered_access() || gs.is_some() || !hs.is_empty() || ds.is_some() {
            raster.pixel_uavs = dxbc::merge_graphics_uavs(
                raster
                    .pixel_uavs
                    .iter()
                    .copied()
                    .chain(vertex.buffer_uavs())
                    .chain(gs.into_iter().flat_map(dxbc::Shader::buffer_uavs))
                    .chain(hs.iter().copied())
                    .chain(ds.into_iter().flat_map(dxbc::Shader::buffer_uavs)),
            )
            .map_err(shader_error)?;
        }
        if gs.is_some()
            || tessellation.is_some()
            || geometry_plan.is_some() && vertex.has_unordered_access()
        {
            let textures = [Some(vertex.as_ref()), pixel.map(Rc::as_ref), gs, ds]
                .into_iter()
                .flatten()
                .flat_map(dxbc::Shader::texture_uavs)
                .chain(
                    tessellation
                        .iter()
                        .flat_map(|plan| plan.hull.texture_uavs()),
                )
                .copied();
            raster.pixel_storage_textures =
                dxbc::merge_graphics_texture_uavs(textures, &raster.pixel_uavs)
                    .map_err(shader_error)?;
        }
        if !raster.pixel_uavs.is_empty() {
            raster.buffer_uav_data_mask |= vertex.buffer_uav_data_mask()
                | gs.map_or(0, dxbc::Shader::buffer_uav_data_mask)
                | ds.map_or(0, dxbc::Shader::buffer_uav_data_mask)
                | tessellation
                    .as_ref()
                    .map_or(0, |plan| plan.hull.buffer_uav_data_mask);
            let counters = [Some(vertex.as_ref()), pixel.map(Rc::as_ref), gs, ds]
                .into_iter()
                .flatten()
                .flat_map(dxbc::Shader::unordered_access_counters)
                .chain(
                    tessellation
                        .iter()
                        .flat_map(|plan| plan.hull.uav_counters()),
                )
                .copied();
            raster.graphics_counters =
                dxbc::merge_graphics_uav_counters(counters).map_err(shader_error)?;
            raster.pixel_counter_mask = raster.graphics_counters.iter().fold(0, |mask, counter| {
                mask | (u64::from(counter.increment.is_some()) << counter.slot)
            });
        }
        #[cfg(target_arch = "wasm32")]
        let raster = {
            let captured = if let Some(plan) = &geometry_plan {
                if plan.raster_outputs().is_empty() && plan.stage.shader().is_none() {
                    let outputs = tessellation
                        .as_ref()
                        .map_or_else(|| vertex.outputs(), |plan| plan.domain.outputs());
                    Some((
                        outputs,
                        outputs
                            .iter()
                            .map(|output| output.location + 1)
                            .max()
                            .unwrap_or(0),
                    ))
                } else {
                    Some((plan.raster_outputs(), plan.output_register_count()))
                }
            } else {
                tessellation
                    .as_ref()
                    .map(|plan| (plan.domain.outputs(), plan.domain.output_register_count()))
            };
            let vertex = match captured {
                Some((outputs, registers)) => modern::SoftwareVertex::Captured {
                    outputs: Rc::from(outputs),
                    registers,
                },
                None => modern::SoftwareVertex::Guest(vertex.clone()),
            };
            let clips_or_culls = vertex
                .outputs()
                .iter()
                .any(|output| output.system_value.is_clip_or_cull());
            modern::Pipeline {
                software: Some(modern::SoftwareStages {
                    vertex,
                    pixel: pixel.cloned(),
                    clips_or_culls,
                }),
                ..raster
            }
        };
        let program = Program {
            raster: Rc::new(raster),
            geometry: geometry_plan,
            tessellation,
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
            null_inputs,
            geometry: geometry.cloned(),
            hull: hull.cloned(),
            domain: domain.cloned(),
        });
        Ok(program)
    }

    fn prepared(&self, device: &Device, downlevel: bool) -> Result<Option<Rc<PreparedDraw>>> {
        let mut bindings = self.bindings.borrow_mut();
        if let Some(prepared) = &bindings.prepared
            && prepared
                .rotating_srvs
                .iter()
                .all(|(view, slot)| view.back_buffer_slot() == Some(*slot))
        {
            prepared.check_keyed(self)?;
            return Ok(Some(prepared.clone()));
        }
        let stream_output = bindings
            .geometry
            .shader
            .as_ref()
            .and_then(|geometry| geometry.program.stream_output.as_ref())
            .is_some_and(|layout| {
                let scopes = self.stream_output_queries.borrow();
                layout
                    .slots
                    .iter()
                    .zip(&bindings.stream_outputs)
                    .any(|(slot, target)| {
                        slot.as_ref().is_some_and(|slot| {
                            target.is_some()
                                || scopes.iter().any(|scope| {
                                    scope.stream.is_none_or(|stream| stream == slot.stream)
                                })
                        })
                    })
            });
        let Some(topology) = bindings.topology else {
            return Ok(None);
        };
        let measuring = self.pipeline_statistics.borrow().is_some();
        let preraster_writes = bindings
            .vertex_shader
            .as_ref()
            .is_some_and(|vertex| vertex.program.has_unordered_access())
            || bindings
                .tessellation
                .hull
                .as_ref()
                .is_some_and(|hull| hull.program.has_unordered_access())
            || bindings
                .tessellation
                .domain
                .as_ref()
                .is_some_and(|domain| domain.program.has_unordered_access())
            || bindings
                .geometry
                .shader
                .as_ref()
                .and_then(|shader| shader.program.stage.shader())
                .and_then(|shader| shader.uav_shader())
                .is_some();
        let viewport = match bindings.viewports.first().copied() {
            Some(viewport) => viewport,
            None if stream_output || measuring || preraster_writes => modern::Viewport {
                x: 0.,
                y: 0.,
                width: 0.,
                height: 0.,
                near: 0.,
                far: 1.,
            },
            None => return Ok(None),
        };
        let no_viewport_area = (viewport.width == 0.0 || viewport.height == 0.0)
            && !bindings
                .viewports
                .iter()
                .skip(1)
                .any(|v| v.width > 0.0 && v.height > 0.0);
        let occlusion =
            !self.occlusion.borrow().is_empty() || !self.counted_occlusion.borrow().is_empty();
        if !stream_output
            && !measuring
            && !preraster_writes
            && (no_viewport_area
                || (bindings.targets.iter().all(Option::is_none)
                    && bindings.depth.is_none()
                    && !occlusion
                    && !bindings
                        .pixel_shader
                        .as_ref()
                        .is_some_and(|pixel| pixel.program.has_unordered_access())))
        {
            return Ok(None);
        }
        let forced = bindings.output.forced_sample_count();
        if let Some(level) = device.feature_level() {
            if forced > 1
                && level < FeatureLevel::Level11_1
                && bindings.targets.iter().any(Option::is_some)
            {
                return Err(Error::UNSUPPORTED);
            }
            if forced == 1
                && !device.supports_multisample_forced_one_and_no_overwrite_srv()
                && bindings
                    .targets
                    .iter()
                    .flatten()
                    .any(|target| target.image().sample_count() > 1)
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        if forced != 0
            && (bindings.depth.is_some()
                || bindings.output.depth_stencil_enabled()
                || bindings
                    .pixel_shader
                    .as_ref()
                    .is_some_and(|shader| shader.program.sample_frequency())
                || forced > 1
                    && bindings
                        .targets
                        .iter()
                        .flatten()
                        .any(|target| target.image().sample_count() > 1))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let Program {
            raster: pipeline,
            geometry,
            tessellation,
        } = self.program(&bindings, topology)?;
        if forced != 0 && pipeline.writes_depth() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let conservative = bindings.output.conservative_rasterization();
        if conservative
            && !matches!(
                pipeline.topology,
                crate::graphics::programmable::Assembly::Triangles
                    | crate::graphics::programmable::Assembly::TriangleStrip
            )
            || !conservative
                && bindings
                    .pixel_shader
                    .as_ref()
                    .is_some_and(|shader| shader.program.reads_inner_coverage())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let inputs = if let Some(plan) = &tessellation {
            &plan.inputs
        } else if let Some(plan) = &geometry {
            &plan.inputs
        } else {
            pipeline.inputs()
        };
        let len = inputs.last().map_or(0, |input| input.slot as usize + 1);
        let mut streams = vec![None; len];
        for input in inputs {
            let (data, byte_offset, stride) = match &bindings.vertex[input.slot as usize] {
                Some(binding) => (
                    binding.resource.draw_data()?,
                    binding.offset,
                    binding.stride,
                ),
                None => (
                    modern::BufferData::Host(
                        self.null_vertex_data
                            .get_or_init(|| Rc::from([0; 16]))
                            .clone(),
                    ),
                    0,
                    0,
                ),
            };
            streams[input.slot as usize] = Some(modern::VertexStream {
                slot: input.slot,
                data,
                byte_offset,
                stride,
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
        let vertex_capture = tessellation
            .as_ref()
            .map(|plan| plan.capture.as_ref())
            .or_else(|| geometry.as_ref().map(|plan| plan.capture.as_ref()));
        let stages = [
            geometry
                .as_ref()
                .and_then(|plan| plan.stage.shader())
                .map(|shader| shader.sampled_resources()),
            tessellation
                .as_ref()
                .map(|plan| plan.hull.sampled_resources()),
            tessellation
                .as_ref()
                .map(|plan| plan.domain.sampled_resources()),
        ];
        let mut textures: [Vec<_>; DRAW_RESOURCE_STAGES] = Default::default();
        let mut rotating_srvs = Vec::new();
        let mut keyed_resources: Vec<_> = bindings
            .targets
            .iter()
            .flatten()
            .chain(bindings.depth.iter())
            .filter_map(|view| view.texture()?.keyed_state().cloned())
            .collect();
        for texture in pipeline
            .textures()
            .iter()
            .chain(
                vertex_capture
                    .into_iter()
                    .flat_map(dxbc::ComputeShader::textures),
            )
            .chain(
                stages
                    .iter()
                    .flatten()
                    .flat_map(|resources| resources.textures),
            )
        {
            let (stage, slot) = (resource_index(texture.stage)?, texture.slot as usize);
            if let Some(crate::direct3d11::compute::ShaderResource::Texture(view)) =
                bindings.resources.views[stage]
                    .get(slot)
                    .and_then(Option::as_ref)
            {
                if view.levels().iter().any(|level| level.leased()) {
                    return Err(Error::INVALID_CALL);
                }
                if textures[stage].len() <= slot {
                    textures[stage].resize(slot + 1, None);
                }
                textures[stage][slot] = Some(view.texture_view());
                if let Some(keyed) = view
                    .allocation()
                    .and_then(|allocation| allocation.keyed_state())
                {
                    keyed_resources.push(keyed.clone());
                }
                if let Some(physical_slot) = view.back_buffer_slot() {
                    rotating_srvs.push((view.clone(), physical_slot));
                }
            }
        }
        let mut shader_resources: [Vec<_>; DRAW_RESOURCE_STAGES] = Default::default();
        let storage_stages = [
            Some(
                vertex_capture.map_or(pipeline.buffer_srvs[0].as_slice(), |capture| {
                    &capture.storage_buffers()[2..]
                }),
            ),
            Some(pipeline.buffer_srvs[1].as_slice()),
            geometry
                .as_ref()
                .and_then(|plan| plan.stage.shader())
                .map(|shader| shader.storage_buffers()),
            tessellation
                .as_ref()
                .map(|plan| plan.hull.storage_buffers()),
            tessellation
                .as_ref()
                .map(|plan| plan.domain.storage_buffers()),
        ];
        for (index, declarations) in storage_stages.into_iter().enumerate() {
            let bindings = &bindings.resources.views[index];
            let views = &mut shader_resources[index];
            for declaration in declarations.into_iter().flatten() {
                let slot = declaration.slot as usize;
                if let Some(crate::direct3d11::compute::ShaderResource::Buffer(view)) =
                    bindings.get(slot).and_then(Option::as_ref)
                {
                    if views.len() <= slot {
                        views.resize(slot + 1, None);
                    }
                    views[slot] = Some(view.packet(declaration.kind, None)?);
                }
            }
        }
        let mut pixel_uavs = UavSlots::default();
        for usage in &pipeline.pixel_uavs {
            let counter = pipeline
                .graphics_counters
                .iter()
                .find(|counter| counter.slot == usage.slot)
                .copied();
            if let Some(view) = bindings.om.buffer_packet(*usage, counter)? {
                let slot = usage.slot as usize;
                pixel_uavs.reserve_slot(slot)?;
                pixel_uavs.set(slot, Some(view));
            }
        }
        let mut pixel_storage_textures = Vec::new();
        for usage in &pipeline.pixel_storage_textures {
            let slot = usage.slot as usize;
            if let Some(view) = bindings.om.texture_packet(usage.slot)? {
                if pixel_storage_textures.len() <= slot {
                    pixel_storage_textures.resize(slot + 1, None);
                }
                pixel_storage_textures[slot] = Some(view);
                if let Some(keyed) = bindings.om.keyed_texture(slot) {
                    keyed_resources.push(keyed.clone());
                }
            }
        }
        let mut samplers = [[None; SAMPLER_SLOTS]; DRAW_RESOURCE_STAGES];
        for sampler in pipeline
            .samplers()
            .iter()
            .chain(
                vertex_capture
                    .into_iter()
                    .flat_map(dxbc::ComputeShader::samplers),
            )
            .chain(
                stages
                    .iter()
                    .flatten()
                    .flat_map(|resources| resources.samplers),
            )
        {
            let (stage, slot) = (resource_index(sampler.stage)?, sampler.slot as usize);
            samplers[stage][slot] = bindings.resources.samplers[stage][slot].as_deref().copied();
        }
        if downlevel
            && pipeline.sample_pairs().iter().any(|pair| {
                let stage = stage_index(pair.stage.graphics().unwrap());
                has_conditional_npot_wrap(
                    textures[stage]
                        .get(pair.texture_slot as usize)
                        .and_then(Option::as_ref),
                    samplers[stage][pair.sampler_slot as usize].map(modern::SamplerBinding::desc),
                )
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let geometry = geometry
            .map(|plan| -> Result<_> {
                let stream_outputs = std::array::from_fn(|slot| {
                    let resource = bindings.stream_outputs[slot].as_ref()?;
                    let cursor = resource.stream_cursor.as_ref()?.clone();
                    Some(modern::StreamOutputBuffer {
                        memory: resource.memory.clone(),
                        cursor,
                    })
                });
                Ok(PreparedGeometry {
                    vertex_constants: capture_constants(
                        &bindings.constants[0],
                        plan.capture.constant_buffers(),
                    )?,
                    geometry_constants: capture_constants(
                        &bindings.constants[super::ConstantStage::Geometry as usize],
                        plan.stage
                            .shader()
                            .map_or(&[], |shader| shader.constant_buffers()),
                    )?,
                    plan,
                    stream_outputs,
                })
            })
            .transpose()?;
        let tessellation = tessellation
            .map(|plan| -> Result<_> {
                Ok(PreparedTessellation {
                    vertex_constants: capture_constants(
                        &bindings.constants[0],
                        plan.capture.constant_buffers(),
                    )?,
                    hull_constants: capture_constants(
                        &bindings.constants[super::ConstantStage::Hull as usize],
                        plan.hull.constant_buffers(),
                    )?,
                    domain_constants: capture_constants(
                        &bindings.constants[super::ConstantStage::Domain as usize],
                        plan.domain.constant_buffers(),
                    )?,
                    plan,
                })
            })
            .transpose()?;
        let output = bindings.output.prepare(
            bindings.cull,
            bindings.depth.as_ref().map(|depth| depth.image().format()),
            bindings
                .targets
                .iter()
                .flatten()
                .next()
                .or(bindings.depth.as_ref())
                .map_or(1, |view| view.image().sample_count()),
            bindings
                .depth
                .as_ref()
                .map(|view| view.read_only)
                .unwrap_or_default(),
        );
        if output.color_outputs[0].uses_second_source()
            && bindings.targets.iter().any(Option::is_some)
        {
            let [first, second, others @ ..] = pipeline.pixel_target_components();
            use dxbc::ComponentType::Float;
            if first != Some(Float)
                || second != Some(Float)
                || others.iter().any(Option::is_some)
                || bindings.targets[1..].iter().any(Option::is_some)
            {
                return Err(Error::INVALID_CALL);
            }
        }
        let prepared = Rc::new(PreparedDraw {
            targets: bindings.targets.clone(),
            depth: bindings.depth.clone(),
            pipeline,
            raster_enabled: (bindings.pixel_shader.is_some()
                || bindings.output.depth_stencil_enabled())
                && geometry.as_ref().is_none_or(|geometry| {
                    geometry
                        .plan
                        .stream_output()
                        .is_none_or(|output| output.rasterized_stream.is_some())
                }),
            geometry,
            tessellation,
            streams,
            indices: bindings
                .index
                .as_ref()
                .map(|bound| {
                    bound.resource.draw_data().map(|data| modern::IndexBuffer {
                        data,
                        byte_offset: bound.offset,
                        format: bound.format,
                    })
                })
                .transpose(),
            constants,
            textures,
            rotating_srvs,
            keyed_resources,
            shader_resources,
            pixel_uavs,
            pixel_storage_textures,
            samplers,
            viewport,
            viewports: bindings.viewports.clone(),
            output,
        });
        prepared.check_keyed(self)?;
        bindings.prepared = Some(prepared.clone());
        Ok(Some(prepared))
    }

    fn null_index(&self, count: u32) -> Result<modern::IndexBuffer> {
        // Every element is zero, so StartIndexLocation has no effect on the addressed values.
        let needed = (u64::from(count) * 2).next_multiple_of(4);
        let max = self.limits.buffer_bytes.min(u64::from(u32::MAX)) & !3;
        if needed > max {
            return Err(Error::UNSUPPORTED);
        }
        let mut cached = self.null_index_data.borrow_mut();
        if cached
            .as_ref()
            .is_none_or(|data| u64::from(data.size()) < needed)
        {
            let size = needed.next_power_of_two().min(max) as u32;
            *cached = Some(modern::BufferMemory::zeroed(size));
        }
        Ok(modern::IndexBuffer {
            data: modern::BufferData::Device(cached.as_ref().unwrap().clone()),
            byte_offset: 0,
            format: IndexWidth::U16,
        })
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
            .execution_feature_level()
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
            .execution_feature_level()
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

    pub fn draw_auto(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        let (cursor, offset_stride_capacity) = {
            let bindings = self.context_state().bindings.borrow();
            let buffer = bindings.vertex[0].as_ref().ok_or(Error::INVALID_CALL)?;
            if buffer.stride == 0 {
                return Err(Error::INVALID_CALL);
            }
            let cursor = buffer
                .resource
                .stream_cursor
                .clone()
                .ok_or(Error::INVALID_CALL)?;
            (
                cursor,
                [
                    buffer.offset,
                    buffer.stride,
                    buffer.resource.desc.byte_width,
                ],
            )
        };
        let Some(prepared) = self.context_state().prepared(&self.0, false)? else {
            return Ok(());
        };
        let active_counts = self.context_state().counted_occlusion.borrow().clone();
        let pipeline_statistics = self.context_state().pipeline_statistics.borrow().clone();
        let stream_queries = self.context_state().stream_output_queries.borrow().clone();
        let predicate = self.active_predication()?;
        let draw = modern::Draw {
            occlusion_counts: &active_counts,
            pipeline_statistics: pipeline_statistics.as_deref().map_or(&[], Vec::as_slice),
            predicate: predicate.as_ref(),
            ..prepared.packet(None, 0..0, 0, 0..0, &stream_queries)
        };
        let scopes = self.context_state().occlusion.borrow().clone();
        renderer
            .draw_modern_auto(&draw, &cursor, offset_stride_capacity, &scopes)
            .map_err(|error| self.0.render_error(error))
    }

    pub fn draw_instanced_indirect(
        &self,
        renderer: &mut impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
    ) -> Result<()> {
        self.submit_indirect_draw(renderer, arguments, offset, false)
    }

    pub fn draw_indexed_instanced_indirect(
        &self,
        renderer: &mut impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
    ) -> Result<()> {
        self.submit_indirect_draw(renderer, arguments, offset, true)
    }

    fn submit_indirect_draw(
        &self,
        renderer: &mut impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
        indexed: bool,
    ) -> Result<()> {
        let Some(draw) = self.prepare_indirect_draw(renderer, arguments, offset, indexed)? else {
            return Ok(());
        };
        renderer
            .draw_modern_indirect(
                &draw.packet()?,
                &arguments.1.memory,
                offset,
                &draw.occlusion,
            )
            .map_err(|error| self.0.render_error(error))
    }

    pub async fn draw_instanced_indirect_with_readback(
        &self,
        renderer: &mut impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
    ) -> Result<()> {
        self.submit_indirect_draw_with_readback(renderer, arguments, offset, false)
            .await
    }

    pub async fn draw_indexed_instanced_indirect_with_readback(
        &self,
        renderer: &mut impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
    ) -> Result<()> {
        self.submit_indirect_draw_with_readback(renderer, arguments, offset, true)
            .await
    }

    pub(in crate::direct3d11) async fn submit_indirect_draw_with_readback(
        &self,
        renderer: &mut impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
        indexed: bool,
    ) -> Result<()> {
        let Some(draw) = self.prepare_indirect_draw(renderer, arguments, offset, indexed)? else {
            return Ok(());
        };
        renderer
            .draw_modern_indirect_with_readback(
                &draw.packet()?,
                &arguments.1.memory,
                offset,
                &draw.occlusion,
            )
            .await
            .map_err(|error| self.0.render_error(error))
    }

    fn prepare_indirect_draw(
        &self,
        renderer: &impl Renderer,
        arguments: &crate::direct3d11::Buffer,
        offset: u32,
        indexed: bool,
    ) -> Result<Option<IndirectDraw>> {
        self.0.dxgi_device().check_renderer(renderer)?;
        arguments.check_indirect(&self.0, offset, if indexed { 20 } else { 16 })?;
        let state = self.context_state();
        let Some(prepared) = state.prepared(&self.0, false)? else {
            return Ok(None);
        };
        Ok(Some(IndirectDraw {
            prepared,
            indexed,
            occlusion: state.occlusion.borrow().clone(),
            counted_occlusion: state.counted_occlusion.borrow().clone(),
            pipeline_statistics: state.pipeline_statistics.borrow().clone(),
            stream_queries: state.stream_output_queries.borrow().clone(),
            predicate: self.active_predication()?,
        }))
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
            .execution_feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3);
        let Some(prepared) = self.context_state().prepared(&self.0, downlevel)? else {
            return Ok(());
        };
        let null_index;
        let (indices, range) = if base_vertex.is_some() {
            match prepared.indices.as_ref().map_err(|&error| error)? {
                Some(indices) => (Some(indices), range),
                None => {
                    let count = range.end - range.start;
                    null_index = self.context_state().null_index(count)?;
                    (Some(&null_index), 0..count)
                }
            }
        } else {
            (None, range)
        };
        let active_counts = self.context_state().counted_occlusion.borrow().clone();
        let pipeline_statistics = self.context_state().pipeline_statistics.borrow().clone();
        let stream_queries = self.context_state().stream_output_queries.borrow().clone();
        let predicate = self.active_predication()?;
        let draw = modern::Draw {
            occlusion_counts: &active_counts,
            pipeline_statistics: pipeline_statistics.as_deref().map_or(&[], Vec::as_slice),
            predicate: predicate.as_ref(),
            ..prepared.packet(
                indices,
                range,
                base_vertex.unwrap_or(0),
                instances,
                &stream_queries,
            )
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

impl PreparedDraw {
    fn check_keyed(&self, context: &ContextState) -> Result<()> {
        if self
            .keyed_resources
            .iter()
            .any(|keyed| !keyed.allows(context))
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    fn texture_bindings(&self, stage: dxbc::ResourceStage) -> modern::TextureBindings<'_> {
        let stage = resource_index(stage).unwrap();
        modern::TextureBindings {
            textures: &self.textures[stage],
            samplers: &self.samplers[stage],
        }
    }

    fn packet<'a>(
        &'a self,
        indices: Option<&'a modern::IndexBuffer>,
        range: Range<u32>,
        base_vertex: i32,
        instances: Range<u32>,
        stream_queries: &'a [modern::StreamOutputQueryScope],
    ) -> modern::Draw<'a> {
        let raster_regions =
            modern::RasterRegions::new(&self.viewports, self.output.scissors.as_deref());
        let render_layers = modern::RenderLayers::new(
            std::array::from_fn(|slot| self.targets[slot].as_ref().map(|view| view.images())),
            self.depth.as_ref().map(|view| view.images()),
        );
        let attachments = render_layers.select(0);
        modern::Draw {
            predicate: None,
            targets: attachments.targets,
            buffer_targets: std::array::from_fn(|i| {
                self.targets[i]
                    .as_ref()?
                    .buffer()
                    .map(|target| &target.target)
            }),
            depth: attachments.depth,
            render_layers,
            depth_read_only: self
                .depth
                .as_ref()
                .map(|depth| depth.read_only)
                .unwrap_or_default(),
            sample_pattern: self
                .targets
                .iter()
                .flatten()
                .next()
                .or(self.depth.as_ref())
                .map(|view| view.sample_pattern())
                .unwrap_or_default(),
            pipeline: &self.pipeline,
            occlusion_counts: &[],
            pipeline_statistics: &[],
            raster_enabled: self.raster_enabled,
            geometry: self.geometry.as_ref().map(|pass| modern::GeometryDraw {
                pipeline: &pass.plan,
                vertex_constants: &pass.vertex_constants,
                geometry_constants: &pass.geometry_constants,
                resources: self.texture_bindings(dxbc::ResourceStage::Geometry),
                shader_resources: &self.shader_resources[2],
                stream_outputs: &pass.stream_outputs,
                queries: stream_queries,
            }),
            tessellation: self
                .tessellation
                .as_ref()
                .map(|pass| modern::TessellationDraw {
                    pipeline: &pass.plan,
                    vertex_constants: &pass.vertex_constants,
                    hull_constants: &pass.hull_constants,
                    domain_constants: &pass.domain_constants,
                    hull_resources: self.texture_bindings(dxbc::ResourceStage::Hull),
                    domain_resources: self.texture_bindings(dxbc::ResourceStage::Domain),
                    hull_buffers: &self.shader_resources[3],
                    domain_buffers: &self.shader_resources[4],
                }),
            streams: &self.streams,
            indices,
            constants: [&self.constants[0], &self.constants[1]],
            textures: [&self.textures[0], &self.textures[1]],
            pixel_uavs: &self.pixel_uavs,
            buffer_srvs: [&self.shader_resources[0], &self.shader_resources[1]],
            pixel_storage_textures: &self.pixel_storage_textures,
            samplers: [&self.samplers[0], &self.samplers[1]],
            range,
            base_vertex,
            instances,
            viewport: self.viewport,
            raster_regions,
            raster: self.output.raster.clone(),
            color_outputs: self.output.color_outputs,
            alpha_to_coverage: self.output.alpha_to_coverage,
            depth_bias_slope: self.output.depth_bias_slope,
            depth_bias_clamp: self.output.depth_bias_clamp,
            depth_clip_enable: self.output.depth_clip_enable,
            front_counter_clockwise: self.output.front_counter_clockwise,
            line_rasterization: self.output.line_rasterization,
            stencil_reference: self.output.stencil_reference,
            blend_constant: self.output.blend_constant,
            scissor: self.output.scissor,
        }
    }
}

fn capture_constants(
    memory: &[Option<super::ConstantBinding>; CONSTANT_SLOTS],
    constants: &[dxbc::ComputeConstantBuffer],
) -> Result<[Option<modern::BufferMemory>; CONSTANT_SLOTS]> {
    let mut result = std::array::from_fn(|_| None);
    for constant in constants {
        let slot = constant.slot as usize;
        if let Some(bound) = &memory[slot] {
            result[slot] = Some(bound.memory()?);
        }
    }
    Ok(result)
}

pub(in crate::direct3d11) fn range(first: u32, count: u32) -> Result<Range<u32>> {
    Ok(first..first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?)
}
