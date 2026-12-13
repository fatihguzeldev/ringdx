use super::{Renderer, Result, bind, encode, kernel};
use crate::{
    graphics::{
        PipelineStatistics, RenderError,
        modern::{
            BufferMemory, Draw, GeometryDraw, STREAM_OUTPUT_CURSOR_BYTES, StreamOutputLayout,
        },
        programmable::IndexWidth,
    },
    shaders::dxbc::{
        CAPTURE_SRV_ARENA_BINDING, ComputeConstantBuffer, PixelBufferArena, ResourceStage,
        SampledResources, emit_capture_buffer_srvs, texture_metadata_vectors,
    },
    webgpu::{
        compute::{self, capture_buffers::texture_layout, stage_buffers},
        modern::{
            InlineArena, InlineArenaMode,
            textures::{SamplerSettings, SoftwareSampledBindings, atlas, software_draw_atlas},
        },
        software::{
            capture_fetch_source, capture_index_source, prepare_input_arena,
            resident_stage_buffer_inputs,
        },
    },
};
use std::rc::{Rc, Weak};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) mod ordered;
mod paged;

type Declaration = [[u32; 4]; 129];
type DemandDeclaration = [[u32; 4]; 135];
fn stream_declaration(
    geometry: GeometryDraw<'_>,
    layout: &StreamOutputLayout,
) -> DemandDeclaration {
    let mut declaration = [[0; 4]; 135];
    let mut next = 0;
    for (slot, (slot_layout, target)) in
        layout.slots.iter().zip(geometry.stream_outputs).enumerate()
    {
        let Some(slot_layout) = slot_layout else {
            continue;
        };
        declaration[0][slot] = slot_layout.stride;
        declaration[1][slot] = target.as_ref().map_or(0, |target| target.memory.size());
        let end = next + slot_layout.components.len();
        declaration[2 + slot] = [next as u32, end as u32, u32::from(slot_layout.stream), 0];
        for (index, &[from, to]) in slot_layout.components.iter().enumerate() {
            let field = next + index;
            declaration[6 + field / 4][field % 4] = from | (to << 16);
        }
        next = end;
    }
    declaration
}

const CURSOR_BYTES: u64 = STREAM_OUTPUT_CURSOR_BYTES as u64;
const PACKET_OFFSET: u64 = 4 * CURSOR_BYTES + 64;
const CAPTURE_STATE_BYTES: u64 = 208;
const CAPTURE_MESH_BINDING: u32 = 10;
const CAPTURE_IA_BINDINGS: [u32; 2] = [8, 6];
const CAPTURE_SAMPLE_STAGES: [ResourceStage; 4] = [
    ResourceStage::Vertex,
    ResourceStage::Hull,
    ResourceStage::Domain,
    ResourceStage::Geometry,
];

type ConstantBindings<'a> = (&'a [ComputeConstantBuffer], &'a [Option<BufferMemory>]);

struct CapturePlan<'a> {
    geometry: GeometryDraw<'a>,
    source: &'a Rc<str>,
    layout: &'a StreamOutputLayout,
    constants: [ConstantBindings<'a>; 4],
    constants_size: u64,
    index_width: u32,
    mesh: bool,
    inputs: Option<InlineArenaMode>,
    sampled: SampledResources<'a>,
    paged_outputs: u32,
    stages: [stage_buffers::ResidentStage<'a>; 4],
    stage_modes: [PixelBufferArena; 4],
}

impl<'a> CapturePlan<'a> {
    fn new(renderer: &Renderer, draw: &Draw<'a>) -> Option<Self> {
        let limits = &renderer.limits;
        let geometry = draw.geometry?;
        let source = geometry.pipeline.capture_demand.as_ref()?;
        let layout = geometry.pipeline.stream_output()?;
        let sampled = geometry.pipeline.capture_samples.resources();
        let constants = [
            (
                geometry.pipeline.capture.constant_buffers(),
                geometry.vertex_constants,
            ),
            draw.tessellation
                .map_or((&[][..], &[][..]), |tessellation| {
                    (
                        tessellation.pipeline.hull.constant_buffers(),
                        tessellation.hull_constants,
                    )
                }),
            draw.tessellation
                .map_or((&[][..], &[][..]), |tessellation| {
                    (
                        tessellation.pipeline.domain.constant_buffers(),
                        tessellation.domain_constants,
                    )
                }),
            (
                geometry
                    .pipeline
                    .stage
                    .shader()
                    .map_or(&[][..], |shader| shader.constant_buffers()),
                geometry.geometry_constants,
            ),
        ];
        let constants_size = constants
            .iter()
            .flat_map(|(used, _)| used.iter())
            .map(|constant| u64::from(constant.registers) * 16)
            .sum::<u64>();
        let index_width = draw.indices.map_or(0, |index| match index.format {
            IndexWidth::U16 => 2,
            IndexWidth::U32 => 4,
        });
        let mesh = draw
            .tessellation
            .is_some_and(|tessellation| tessellation.pipeline.hull.resident_uses_pool());
        let mut paged_outputs = 0u32;
        for (slot, (declaration, target)) in
            layout.slots.iter().zip(geometry.stream_outputs).enumerate()
        {
            if declaration.is_some()
                && let Some(target) = target
            {
                let size = target.memory.size();
                if u64::from(size).next_multiple_of(4) > limits.max_storage_buffer_binding_size {
                    if limits.max_texture_dimension_2d < paged::EDGE
                        || paged::layers(size) > limits.max_texture_array_layers
                    {
                        return None;
                    }
                    paged_outputs |= 1 << slot;
                }
            }
        }
        let pages = paged_outputs.count_ones();
        if pages > limits.max_storage_textures_per_shader_stage {
            return None;
        }
        let storage = 5 - pages + u32::from(constants_size != 0) + u32::from(mesh);
        let paged_index = draw.indices.is_some_and(|index| {
            u64::from(index.data.size()).next_multiple_of(4)
                > limits.max_storage_buffer_binding_size
        });
        let stages = resident_stage_buffer_inputs(draw, &geometry.pipeline.capture_vertex_buffers);
        let choose_inputs = |allow_storage| {
            (geometry.pipeline.capture_vertex.is_some() || paged_index)
                .then(|| {
                    renderer.software_inline_arena_mode(
                        draw,
                        draw.tessellation
                            .map_or(&geometry.pipeline.inputs, |tessellation| {
                                &tessellation.pipeline.inputs
                            }),
                        allow_storage,
                    )
                })
                .transpose()
                .ok()
        };
        let fit = |inputs: Option<InlineArenaMode>| {
            let storage = storage + u32::from(inputs.is_none_or(|mode| !mode.paged()));
            stage_buffers::plan_resident(limits, stages, |stage_modes, costs, uniforms| {
                let pages = capture_sample_pages(inputs, stage_modes);
                if storage + costs.into_iter().sum::<u32>()
                    > limits.max_storage_buffers_per_shader_stage
                    || !supports_capture_sampling(
                        sampled,
                        uniforms + u32::from(inputs.is_some()),
                        pages,
                        limits,
                    )
                {
                    return Err(RenderError::Unsupported);
                }
                Ok((inputs, stage_modes))
            })
            .ok()
        };
        let inputs = choose_inputs(storage < limits.max_storage_buffers_per_shader_stage)?;
        let (inputs, stage_modes) = fit(inputs).or_else(|| {
            if inputs == Some(InlineArenaMode::Buffer) {
                fit(choose_inputs(false)?)
            } else {
                None
            }
        })?;
        if inputs.is_some_and(|mode| {
            limits.max_bindings_per_bind_group <= CAPTURE_IA_BINDINGS[0]
                || limits.max_uniform_buffers_per_shader_stage < 2
                || mode.paged() && limits.max_sampled_textures_per_shader_stage == 0
        }) || (mesh
            && (CAPTURE_MESH_BINDING >= limits.max_bindings_per_bind_group
                || super::super::tessellation::RESIDENT_MESH_BYTES
                    > limits
                        .max_storage_buffer_binding_size
                        .min(limits.max_buffer_size)))
            || constants_size != 0
                && (limits.max_bindings_per_bind_group <= CAPTURE_SRV_ARENA_BINDING
                    || constants_size
                        > limits
                            .max_storage_buffer_binding_size
                            .min(limits.max_buffer_size))
            || limits.max_uniform_buffer_binding_size < size_of::<DemandDeclaration>() as u64
            || draw
                .indices
                .is_some_and(|index| !index.byte_offset.is_multiple_of(index_width))
        {
            return None;
        }
        Some(Self {
            geometry,
            source,
            layout,
            constants,
            constants_size,
            index_width,
            mesh,
            inputs,
            sampled,
            paged_outputs,
            stages,
            stage_modes,
        })
    }
}

fn capture_sample_pages(inputs: Option<InlineArenaMode>, stages: [PixelBufferArena; 4]) -> u32 {
    stages
        .into_iter()
        .filter(|mode| *mode == PixelBufferArena::Paged)
        .count() as u32
        + u32::from(inputs.is_some_and(InlineArenaMode::paged))
}

fn supports_capture_sampling(
    sampled: SampledResources<'_>,
    uniforms: u32,
    pages: u32,
    limits: &wgpu::Limits,
) -> bool {
    let Some(sampled_limit) = limits
        .max_sampled_textures_per_shader_stage
        .checked_sub(pages)
    else {
        return false;
    };
    let requires_atlas = sampled.textures.len() as u32 > sampled_limit
        || sampled
            .samplers
            .iter()
            .filter(|sampler| sampler.native)
            .count() as u32
            > limits.max_samplers_per_shader_stage;
    let metadata = sampled.uses_texture_metadata();
    (!requires_atlas || sampled_limit >= 2)
        && uniforms + 1 + u32::from(metadata) <= limits.max_uniform_buffers_per_shader_stage
        && (!metadata
            || limits.max_uniform_buffer_binding_size
                >= (texture_metadata_vectors(sampled.textures) * 16) as u64)
}

pub(in crate::webgpu) fn supported(limits: &wgpu::Limits) -> bool {
    // The count pass binds the geometry arguments, four cursors and a write plan.
    limits.max_storage_buffers_per_shader_stage >= 6
        && limits.max_bindings_per_bind_group >= 7
        && limits.max_uniform_buffer_binding_size >= size_of::<Declaration>() as u64
        && limits.max_compute_workgroup_size_x >= 64
        && limits.max_compute_invocations_per_workgroup >= 64
}

pub(super) struct State {
    prepare: wgpu::ComputePipeline,
    store: wgpu::ComputePipeline,
    store_windowed: Option<wgpu::ComputePipeline>,
    query: Option<wgpu::ComputePipeline>,
    empty: wgpu::Buffer,
    plan: wgpu::Buffer,
    demand: Option<DemandCapture>,
}

impl State {
    fn new(device: &wgpu::Device) -> Self {
        let compile = |source, entry| kernel(device, "Direct3D stream output", source, entry, None);
        Self {
            prepare: compile(include_str!("stream_output/prepare.wgsl"), "prepare"),
            store: compile(include_str!("stream_output/write.wgsl"), "store"),
            store_windowed: None,
            query: None,
            empty: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D unused stream output cursor"),
                size: CURSOR_BYTES,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            plan: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D stream output write window"),
                size: 36,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            }),
            demand: None,
        }
    }

    fn encode_finite_windows(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        [vertices, target, cursor, declaration]: [&wgpu::Buffer; 4],
        window_size: u64,
    ) {
        let pipeline = self.store_windowed.get_or_insert_with(|| {
            kernel(
                device,
                "Direct3D windowed stream output",
                include_str!("stream_output/write.wgsl"),
                "store_window",
                None,
            )
        });
        let layout = pipeline.get_bind_group_layout(0);
        let mut start = 0;
        while start < target.size() {
            let size = window_size.min(target.size() - start);
            let window = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D stream output destination window"),
                contents: bytemuck::bytes_of(&[(start / 4) as u32, (size / 4) as u32, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let entries = [
                vertices.as_entire_binding(),
                self.plan.as_entire_binding(),
                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: target,
                    offset: start,
                    size: wgpu::BufferSize::new(size),
                }),
                cursor.as_entire_binding(),
                declaration.as_entire_binding(),
                window.as_entire_binding(),
            ]
            .into_iter()
            .enumerate()
            .map(|(binding, resource)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource,
            })
            .collect::<Vec<_>>();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D stream output destination window"),
                layout: &layout,
                entries: &entries,
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups_indirect(&self.plan, 20);
            start += size;
        }
    }
}

struct DemandCapture {
    state: wgpu::Buffer,
    dummy: [wgpu::Buffer; 4],
    queries: [Option<wgpu::ComputePipeline>; 3],
    mesh: Option<wgpu::Buffer>,
    constants: Option<wgpu::Buffer>,
    programs: Vec<Rc<DemandProgram>>,
    paged: [Option<paged::Output>; 4],
    copy_paged: Option<paged::CopyOutput>,
}

struct DemandProgram {
    source: Weak<str>,
    inputs: Option<(InlineArenaMode, bool)>,
    sampling: CaptureSampling,
    stage_modes: [PixelBufferArena; 4],
    pipeline: wgpu::ComputePipeline,
    sampled_bindings: SoftwareSampledBindings,
    sampled_layout: Option<wgpu::BindGroupLayout>,
    paged_outputs: u32,
}

#[derive(Default, PartialEq, Eq)]
struct CaptureSampling {
    atlas: atlas::Mode,
    samplers: [SamplerSettings; 4],
}

impl CaptureSampling {
    fn for_draw(renderer: &Renderer, plan: &CapturePlan<'_>, draw: &Draw<'_>) -> Self {
        let sampled = plan.sampled;
        if sampled.textures.is_empty() && sampled.samplers.is_empty() {
            return Self::default();
        }
        let mut limits = renderer.limits.clone();
        limits.max_sampled_textures_per_shader_stage -=
            capture_sample_pages(plan.inputs, plan.stage_modes);
        let atlas = software_draw_atlas(draw, sampled, &limits, renderer.features);
        Self {
            atlas,
            samplers: CAPTURE_SAMPLE_STAGES.map(|stage| {
                SamplerSettings::software_stage(draw, sampled, stage, atlas.enabled())
            }),
        }
    }
}

impl DemandCapture {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        Self {
            state: buffer(
                "Direct3D stream output GPU cursors, counts and packet",
                CAPTURE_STATE_BYTES,
                wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            ),
            dummy: std::array::from_fn(|_| {
                buffer(
                    "Direct3D unbound stream output",
                    4,
                    wgpu::BufferUsages::empty(),
                )
            }),
            queries: Default::default(),
            programs: Vec::new(),
            mesh: None,
            paged: Default::default(),
            copy_paged: None,
            constants: None,
        }
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        plan: &CapturePlan<'_>,
        draw: &Draw<'_>,
        sampling: CaptureSampling,
    ) -> Result<Rc<DemandProgram>> {
        let source = plan.source;
        let inputs = plan.inputs.map(|mode| (mode, draw.indices.is_some()));
        if let Some(entry) = self.programs.iter().find(|entry| {
            entry.source.strong_count() != 0
                && std::ptr::addr_eq(entry.source.as_ptr(), Rc::as_ptr(source))
                && entry.inputs == inputs
                && entry.stage_modes == plan.stage_modes
                && entry.sampling == sampling
                && entry.paged_outputs == plan.paged_outputs
        }) {
            return Ok(entry.clone());
        }
        self.programs
            .retain(|entry| entry.source.strong_count() != 0);
        if self.programs.len() == 4 {
            self.programs.remove(0);
        }
        let sampled_bindings = SoftwareSampledBindings::new(
            plan.sampled,
            sampling.atlas,
            device.limits().max_bindings_per_bind_group,
        )?;
        let sampled_layout = sampled_bindings.layout(device, plan.sampled, sampling.atlas);
        let has_constants = plan.constants_size != 0;
        let stages_bound = plan
            .stages
            .iter()
            .any(|stage| !stage.declarations.is_empty());
        let layout = (has_constants
            || plan.mesh
            || inputs.is_some()
            || stages_bound
            || sampled_layout.is_some()
            || plan.paged_outputs != 0)
            .then(|| {
                use wgpu::BufferBindingType::{Storage, Uniform};
                let read = Storage { read_only: true };
                let write = Storage { read_only: false };
                let mut entries = vec![
                    compute::buffer_layout(0, write, CAPTURE_STATE_BYTES),
                    compute::buffer_layout(1, Uniform, size_of::<DemandDeclaration>() as u64),
                ];
                entries.extend((0..4).map(|slot| {
                    if plan.paged_outputs & (1 << slot) == 0 {
                        compute::buffer_layout(slot + 2, write, 4)
                    } else {
                        paged::target_layout(slot + 2)
                    }
                }));
                let [metadata, data] = CAPTURE_IA_BINDINGS;
                if inputs.is_some_and(|(mode, _)| mode.paged()) {
                    entries.push(texture_layout(data));
                } else {
                    entries.push(compute::buffer_layout(data, read, 4));
                }
                if inputs.is_some() {
                    entries.push(compute::buffer_layout(metadata, Uniform, 33 * 16));
                }
                if has_constants {
                    entries.push(compute::buffer_layout(7, read, 0));
                }
                if plan.mesh {
                    entries.push(compute::buffer_layout(CAPTURE_MESH_BINDING, write, 4));
                }
                for (stage, mode) in plan.stages.into_iter().zip(plan.stage_modes) {
                    stage.extend_layout(&mut entries, mode);
                }
                let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Direct3D stream output producer bindings"),
                    entries: &entries,
                });
                let groups: Vec<_> = std::iter::once(&layout)
                    .chain(sampled_layout.as_ref())
                    .map(Some)
                    .collect();
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Direct3D indirect stream output layout"),
                    bind_group_layouts: &groups,
                    immediate_size: 0,
                })
            });
        let shader_source = inputs.map(|(mode, _)| {
            if let Some(vertex) = &plan.geometry.pipeline.capture_vertex {
                let mut wgsl = capture_fetch_source(draw, vertex, mode, CAPTURE_IA_BINDINGS);
                wgsl.push_str(source);
                wgsl
            } else {
                let direct = concat!(
                    include_str!("../../graphics/ia_index.wgsl"),
                    include_str!("../../shaders/dxbc/wgsl/geometry_stream_index.wgsl"),
                );
                source.replace(direct, &capture_index_source(mode, CAPTURE_IA_BINDINGS))
            }
        });
        let mut wgsl = shader_source.map_or_else(
            || std::borrow::Cow::Borrowed(source.as_ref()),
            std::borrow::Cow::Owned,
        );
        if stages_bound {
            emit_capture_buffer_srvs(
                wgsl.to_mut(),
                plan.stages.map(|stage| stage.declarations),
                plan.stage_modes,
            );
        }
        if sampled_layout.is_some() {
            wgsl = CAPTURE_SAMPLE_STAGES
                .into_iter()
                .zip(&sampling.samplers)
                .fold(wgsl, |source, (stage, settings)| {
                    settings.specialize(source, stage)
                });
            wgsl = std::borrow::Cow::Owned(
                sampled_bindings.specialize(sampling.atlas.source(wgsl, 1).into_owned()),
            );
        }
        if plan.paged_outputs != 0 {
            wgsl =
                std::borrow::Cow::Owned(paged::specialize(wgsl.into_owned(), plan.paged_outputs));
        }
        let pipeline = kernel(
            device,
            "Direct3D indirect stream output",
            &wgsl,
            "capture_stream_output",
            layout.as_ref(),
        );
        let entry = Rc::new(DemandProgram {
            source: Rc::downgrade(source),
            inputs,
            sampling,
            stage_modes: plan.stage_modes,
            pipeline,
            sampled_bindings,
            sampled_layout,
            paged_outputs: plan.paged_outputs,
        });
        self.programs.push(entry.clone());
        Ok(entry)
    }
}

impl Renderer {
    pub(in crate::webgpu) fn can_encode_geometry_stream(&self, draw: &Draw<'_>) -> bool {
        CapturePlan::new(self, draw).is_some()
    }

    pub(in crate::webgpu) fn render_geometry_stream_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        offset: u32,
    ) -> Option<Result<()>> {
        self.render_geometry_stream_packet(draw, offset, |renderer| {
            renderer.realize_buffer_memory(arguments)
        })
    }

    pub(in crate::webgpu) fn render_geometry_stream_packet(
        &mut self,
        draw: &Draw<'_>,
        offset: u32,
        realize: impl FnOnce(&mut Self) -> Result<wgpu::Buffer>,
    ) -> Option<Result<()>> {
        let plan = CapturePlan::new(self, draw)?;
        if plan.layout.rasterized_stream.is_some() && draw.raster_enabled {
            return None;
        }
        Some((|| {
            self.flush()?;
            let arguments = realize(self)?;
            self.render_geometry_capture_without_raster(draw, &arguments, u64::from(offset))
        })())
    }

    pub(in crate::webgpu) fn render_geometry_capture_without_raster(
        &mut self,
        draw: &Draw<'_>,
        arguments: &wgpu::Buffer,
        offset: u64,
    ) -> Result<()> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut pending = None;
        let (writes, _) = self.encode_geometry_stream_packet(
            &mut encoder,
            draw,
            arguments,
            offset,
            &mut pending,
        )?;
        self.queue.submit([encoder.finish()]);
        self.publish_inline_arena(pending);
        for memory in writes {
            self.mark_buffer_memory_written(&memory);
        }
        Ok(())
    }

    pub(in crate::webgpu) fn encode_geometry_stream_packet(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        arguments: &wgpu::Buffer,
        offset: u64,
        pending_arena: &mut Option<Rc<InlineArena>>,
    ) -> Result<(Vec<BufferMemory>, stage_buffers::PreparedResidentStages)> {
        let plan = CapturePlan::new(self, draw).ok_or(RenderError::Unsupported)?;
        let CapturePlan {
            geometry,
            layout,
            constants,
            constants_size,
            index_width,
            mesh,
            inputs,
            ..
        } = plan;
        let words = if draw.indices.is_some() { 5 } else { 4 };
        let guarded;
        let (arguments, offset) = if let Some(predicate) = draw.predicate {
            guarded = self.guard_arguments(
                predicate,
                crate::webgpu::predication::Arguments::Indirect {
                    buffer: arguments,
                    offset,
                    count: words,
                },
            )?;
            (&guarded, 0)
        } else {
            (arguments, offset)
        };
        let mut declaration = stream_declaration(geometry, layout);
        let flags = u32::from(!draw.pipeline_statistics.is_empty())
            | (u32::from(!draw.pipeline.index_cut) << 1);
        declaration[134][3] = flags;
        let index_source = draw
            .indices
            .map(|index| {
                declaration[134] = [index.byte_offset, index_width, index.data.size(), flags];
                inputs
                    .is_none()
                    .then(|| self.geometry_source(&index.data))
                    .transpose()
            })
            .transpose()?
            .flatten();
        let mut targets = Vec::new();
        for (slot, (slot_layout, target)) in
            layout.slots.iter().zip(geometry.stream_outputs).enumerate()
        {
            if slot_layout.is_none() {
                continue;
            }
            let Some(target) = target else {
                continue;
            };
            targets.push((
                slot,
                target,
                self.realize_buffer_memory(&target.memory)?,
                self.realize_buffer_memory(&target.cursor)?,
            ));
        }
        if targets.is_empty() && geometry.queries.is_empty() && draw.pipeline_statistics.is_empty()
        {
            return Ok(Default::default());
        }
        let mut constant_copies = Vec::new();
        // Shader fields follow the stage order of the capture plan.
        for (used, bound) in constants {
            for constant in used {
                let memory = bound.get(constant.slot as usize).and_then(Option::as_ref);
                let bytes = u64::from(constant.registers) * 16;
                constant_copies.push((self.compute_uniform(memory, bytes)?, bytes));
            }
        }
        let mut queries = geometry
            .queries
            .iter()
            .map(|scope| {
                self.realize_buffer_memory(&scope.memory).map(|buffer| {
                    (
                        &scope.memory,
                        buffer,
                        usize::from(scope.overflow),
                        usize::from(scope.stream.unwrap_or(4)),
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for scope in draw.pipeline_statistics {
            if scope.size() as usize != PipelineStatistics::SIZE {
                return Err(RenderError::InvalidCall);
            }
            queries.push((scope, self.realize_buffer_memory(scope)?, 2, 4));
        }
        let inputs = inputs
            .map(|mode| prepare_input_arena(self, draw, mode, encoder, pending_arena))
            .transpose()?;
        let mut stage_buffers = stage_buffers::PreparedResidentStages::default();
        stage_buffers.prepare(self, encoder, plan.stages, plan.stage_modes)?;
        let sampling = CaptureSampling::for_draw(self, &plan, draw);
        let program = self
            .geometry
            .stream_output
            .get_or_insert_with(|| State::new(&self.device))
            .demand
            .get_or_insert_with(|| DemandCapture::new(&self.device))
            .pipeline(&self.device, &plan, draw, sampling)?;
        let sampled = program
            .sampled_layout
            .as_ref()
            .map(|layout| {
                self.software_fragment_resources(
                    draw,
                    (plan.sampled, false),
                    (layout, &program.sampled_bindings),
                    None,
                    None,
                    program.sampling.atlas,
                )
            })
            .transpose()?;
        let pipeline = &program.pipeline;
        let state = self.geometry.stream_output.as_mut().unwrap();
        let demand = state.demand.as_mut().unwrap();
        let mesh = mesh.then(|| {
            demand.mesh.get_or_insert_with(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D tessellated stream output mesh"),
                    size: crate::webgpu::tessellation::RESIDENT_MESH_BYTES,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                })
            })
        });
        let declaration = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D indirect stream output layout"),
                contents: bytemuck::cast_slice(&declaration),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        encoder.clear_buffer(&demand.state, 0, None);
        encoder.copy_buffer_to_buffer(
            arguments,
            offset,
            &demand.state,
            PACKET_OFFSET,
            u64::from(words) * 4,
        );
        let mut slots: [_; 4] = std::array::from_fn(|slot| demand.dummy[slot].as_entire_binding());
        for (index, (resource, cached)) in slots.iter_mut().zip(&mut demand.paged).enumerate() {
            if let Some((_, target, buffer, _)) = targets.iter().find(|target| target.0 == index) {
                *resource = if plan.paged_outputs & (1 << index) != 0 {
                    let output = paged::Output::get(cached, &self.device, target.memory.size());
                    wgpu::BindingResource::TextureView(&output.view)
                } else {
                    buffer.as_entire_binding()
                };
            }
        }
        for (slot, _, _, cursor) in &targets {
            encoder.copy_buffer_to_buffer(
                cursor,
                0,
                &demand.state,
                *slot as u64 * CURSOR_BYTES,
                CURSOR_BYTES,
            );
        }
        let group_layout = pipeline.get_bind_group_layout(0);
        let index = index_source.as_ref().unwrap_or(&state.empty);
        let mut entries = [
            demand.state.as_entire_binding(),
            declaration.as_entire_binding(),
        ]
        .into_iter()
        .chain(slots)
        .enumerate()
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding: binding as u32,
            resource,
        })
        .collect::<Vec<_>>();
        let [metadata, data] = CAPTURE_IA_BINDINGS;
        if let Some(inputs) = &inputs {
            inputs.append(&mut entries, metadata, data);
        } else {
            entries.push(wgpu::BindGroupEntry {
                binding: data,
                resource: index.as_entire_binding(),
            });
        }
        if !constant_copies.is_empty() {
            let cache = &mut demand.constants;
            if cache
                .as_ref()
                .is_none_or(|buffer| buffer.size() < constants_size)
            {
                *cache = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D resident stream output constants"),
                    size: constants_size,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let constants = cache.as_ref().unwrap();
            let mut offset = 0;
            for (source, size) in constant_copies {
                encoder.copy_buffer_to_buffer(&source, 0, constants, offset, size);
                offset += size;
            }
            entries.push(wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: constants,
                    offset: 0,
                    size: wgpu::BufferSize::new(constants_size),
                }),
            });
        }
        stage_buffers.append(&mut entries);
        if let Some(mesh) = mesh {
            entries.push(wgpu::BindGroupEntry {
                binding: CAPTURE_MESH_BINDING,
                resource: mesh.as_entire_binding(),
            });
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D resident stream output resources"),
            layout: &group_layout,
            entries: &entries,
        });
        if let Some(sampled) = &sampled {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.set_bind_group(1, &sampled.group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        } else {
            encode(encoder, pipeline, &group, [1, 1]);
        }
        for (slot, target, buffer, cursor) in &targets {
            if plan.paged_outputs & (1 << slot) != 0 {
                let copy = demand
                    .copy_paged
                    .get_or_insert_with(|| paged::CopyOutput::new(&self.device));
                copy.encode(
                    &self.device,
                    encoder,
                    paged::Transfer {
                        layout,
                        slot: *slot,
                        output: demand.paged[*slot].as_ref().unwrap(),
                        capture: &demand.state,
                        cursor,
                        buffer,
                        bytes: target.memory.size(),
                    },
                );
            }
            encoder.copy_buffer_to_buffer(
                &demand.state,
                *slot as u64 * CURSOR_BYTES,
                cursor,
                0,
                CURSOR_BYTES,
            );
        }
        if !queries.is_empty() {
            let mut query_params: [Option<wgpu::Buffer>; 5] = Default::default();
            for (_, buffer, kind, stream) in &queries {
                let pipeline = demand.queries[*kind].get_or_insert_with(|| {
                    let entry = [
                        "accumulate_statistics",
                        "accumulate_overflow",
                        "accumulate_pipeline",
                    ][*kind];
                    kernel(
                        &self.device,
                        "Direct3D indirect stream output queries",
                        concat!(
                            include_str!("../../graphics/stream_output_demand.wgsl"),
                            include_str!("stream_output/demand_query.wgsl")
                        ),
                        entry,
                        None,
                    )
                });
                let layout = pipeline.get_bind_group_layout(0);
                let group = if *kind == 2 {
                    bind(&self.device, &layout, [&demand.state, buffer])
                } else {
                    let params = query_params[*stream].get_or_insert_with(|| {
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Direct3D indirect stream output query stream"),
                                contents: bytemuck::bytes_of(&[*stream as u32, 0, 0, 0]),
                                usage: wgpu::BufferUsages::UNIFORM,
                            })
                    });
                    bind(&self.device, &layout, [&demand.state, buffer, params])
                };
                encode(encoder, pipeline, &group, [1, 1]);
            }
        }
        let writes = targets
            .into_iter()
            .flat_map(|(_, target, _, _)| [target.memory.clone(), target.cursor.clone()])
            .chain(queries.into_iter().map(|(scope, _, _, _)| scope.clone()))
            .collect();
        Ok((writes, stage_buffers))
    }

    pub(super) fn encode_stream_output(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        geometry: GeometryDraw<'_>,
        [vertices, arguments]: [&wgpu::Buffer; 2],
        stream: u8,
        primitive_size: u32,
        registers: u32,
    ) -> Result<()> {
        let Some(layout) = geometry.pipeline.stream_output() else {
            return Ok(());
        };
        if !layout
            .slots
            .iter()
            .flatten()
            .any(|slot| slot.stream == stream)
        {
            return Ok(());
        }
        let limit = self.limits.max_storage_buffer_binding_size;
        let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment).max(4);
        let window_size = limit / alignment * alignment;
        let mut resources = Vec::new();
        for (index, (layout, bound)) in layout.slots.iter().zip(geometry.stream_outputs).enumerate()
        {
            if let (Some(layout), Some(bound)) = (layout, bound)
                && layout.stream == stream
            {
                if u64::from(bound.memory.size()).next_multiple_of(4) > limit && window_size == 0 {
                    return Err(RenderError::Unsupported);
                }
                resources.push((
                    index,
                    layout,
                    bound,
                    self.realize_buffer_memory(&bound.memory)?,
                    self.realize_buffer_memory(&bound.cursor)?,
                ));
            }
        }
        let query_resources = geometry
            .queries
            .iter()
            .filter(|scope| scope.stream.is_none_or(|selected| selected == stream))
            .map(|scope| {
                self.realize_buffer_memory(&scope.memory)
                    .map(|buffer| (scope, buffer))
            })
            .collect::<Result<Vec<_>>>()?;
        if resources.is_empty() && query_resources.is_empty() {
            return Ok(());
        }
        let state = self
            .geometry
            .stream_output
            .get_or_insert_with(|| State::new(&self.device));
        let mut params = [0u32; 12];
        for (slot, declaration) in layout.slots.iter().enumerate() {
            if let Some(declaration) = declaration
                && declaration.stream == stream
            {
                params[slot] = declaration.stride;
            }
        }
        params[8] = primitive_size;
        let mut cursors = [&state.empty; 4];
        for (slot, _, bound, _, cursor) in &resources {
            params[4 + *slot] = bound.memory.size();
            cursors[*slot] = cursor;
        }
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D stream output capacities"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = bind(
            &self.device,
            &state.prepare.get_bind_group_layout(0),
            [
                arguments,
                cursors[0],
                cursors[1],
                cursors[2],
                cursors[3],
                &state.plan,
                &params,
            ],
        );
        encode(encoder, &state.prepare, &group, [1, 1]);
        for (slot, layout, _, target, cursor) in &resources {
            let mut declaration: Declaration = [[0; 4]; 129];
            declaration[0] = [
                *slot as u32,
                layout.stride / 4,
                registers * 4,
                layout.components.len() as u32,
            ];
            for (entry, &[source, offset]) in declaration[1..].iter_mut().zip(&layout.components) {
                *entry = [source, offset, 0, 0];
            }
            let declaration = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D stream output declaration"),
                    contents: bytemuck::cast_slice(&declaration),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            if target.size() > limit {
                state.encode_finite_windows(
                    &self.device,
                    encoder,
                    [vertices, target, cursor, &declaration],
                    window_size,
                );
                continue;
            }
            let group = bind(
                &self.device,
                &state.store.get_bind_group_layout(0),
                [vertices, &state.plan, target, cursor, &declaration],
            );
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&state.store);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups_indirect(&state.plan, 20);
        }
        if !query_resources.is_empty() {
            let pipeline = state.query.get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D stream output queries",
                    include_str!("stream_output/query.wgsl"),
                    "count_primitives",
                    None,
                )
            });
            let layout = pipeline.get_bind_group_layout(0);
            let mut predicate_params = [None, None];
            for (scope, buffer) in &query_resources {
                let params =
                    predicate_params[usize::from(scope.overflow)].get_or_insert_with(|| {
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Direct3D stream output query kind"),
                                contents: bytemuck::bytes_of(&[
                                    primitive_size,
                                    u32::from(scope.overflow),
                                    0,
                                    0,
                                ]),
                                usage: wgpu::BufferUsages::UNIFORM,
                            })
                    });
                let group = bind(
                    &self.device,
                    &layout,
                    [arguments, &state.plan, buffer, params],
                );
                encode(encoder, pipeline, &group, [1, 1]);
            }
        }
        for (scope, _) in query_resources {
            self.mark_buffer_memory_written(&scope.memory);
        }
        for (_, _, bound, _, _) in resources {
            self.mark_buffer_memory_written(&bound.memory);
            self.mark_buffer_memory_written(&bound.cursor);
        }
        Ok(())
    }
}
