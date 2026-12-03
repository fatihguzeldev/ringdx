use super::{Renderer, Result, bind, encode, kernel};
use crate::{
    graphics::{
        PipelineStatistics, RenderError,
        modern::{BufferMemory, Draw, GeometryDraw},
        programmable::IndexWidth,
    },
    shaders::dxbc::{CAPTURE_SRV_ARENA_BINDING, ResourceStage},
    webgpu::compute::{self, capture_buffers::Paging},
};
use std::rc::{Rc, Weak};
use wgpu::util::DeviceExt;

type Declaration = [[u32; 4]; 129];
type DemandDeclaration = [[u32; 4]; 135];
const PACKET_OFFSET: u64 = 32;
const CAPTURE_STATE_BYTES: u64 = 96;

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
            query: None,
            empty: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D unused stream output cursor"),
                size: 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            plan: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D stream output write window"),
                size: 32,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            }),
            demand: None,
        }
    }
}

struct DemandCapture {
    state: wgpu::Buffer,
    dummy: [wgpu::Buffer; 4],
    query: wgpu::ComputePipeline,
    programs: Vec<(Weak<str>, wgpu::ComputePipeline)>,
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
            query: kernel(
                device,
                "Direct3D indirect stream output queries",
                concat!(
                    include_str!("../../graphics/stream_output_demand.wgsl"),
                    include_str!("stream_output/demand_query.wgsl")
                ),
                "accumulate_capture",
                None,
            ),
            programs: Vec::new(),
        }
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        source: &Rc<str>,
        has_constants: bool,
    ) -> wgpu::ComputePipeline {
        if let Some((_, pipeline)) = self.programs.iter().find(|(entry, _)| {
            entry.strong_count() != 0 && std::ptr::addr_eq(entry.as_ptr(), Rc::as_ptr(source))
        }) {
            return pipeline.clone();
        }
        self.programs.retain(|(entry, _)| entry.strong_count() != 0);
        if self.programs.len() == 4 {
            self.programs.remove(0);
        }
        let layout = has_constants.then(|| {
            use wgpu::BufferBindingType::{Storage, Uniform};
            let read = Storage { read_only: true };
            let write = Storage { read_only: false };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D stream output with stage constants"),
                entries: &[
                    compute::buffer_layout(0, write, CAPTURE_STATE_BYTES),
                    compute::buffer_layout(1, Uniform, size_of::<DemandDeclaration>() as u64),
                    compute::buffer_layout(2, write, 4),
                    compute::buffer_layout(3, write, 4),
                    compute::buffer_layout(4, write, 4),
                    compute::buffer_layout(5, write, 4),
                    compute::buffer_layout(6, read, 4),
                    compute::buffer_layout(7, read, 0),
                ],
            });
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Direct3D indirect stream output constants layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            })
        });
        let pipeline = kernel(
            device,
            "Direct3D indirect stream output",
            source,
            "capture_stream_output",
            layout.as_ref(),
        );
        self.programs
            .push((Rc::downgrade(source), pipeline.clone()));
        pipeline
    }
}

impl Renderer {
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
        let geometry = draw.geometry?;
        let source = geometry.pipeline.capture_demand.as_ref()?;
        let layout = geometry.pipeline.stream_output()?;
        let constants = [
            (
                geometry.pipeline.capture.constant_buffers(),
                geometry.vertex_constants,
            ),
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
        if draw.tessellation.is_some()
            || layout.rasterized_stream.is_some()
            || constants_size != 0
                && (self.limits.max_storage_buffers_per_shader_stage < 7
                    || self.limits.max_bindings_per_bind_group <= CAPTURE_SRV_ARENA_BINDING
                    || constants_size
                        > self
                            .limits
                            .max_storage_buffer_binding_size
                            .min(self.limits.max_buffer_size))
            || self.limits.max_uniform_buffer_binding_size < size_of::<DemandDeclaration>() as u64
            || draw.indices.is_some_and(|index| {
                !index.byte_offset.is_multiple_of(index_width)
                    || u64::from(index.data.size()).next_multiple_of(4)
                        > self.limits.max_storage_buffer_binding_size
            })
            || layout
                .slots
                .iter()
                .zip(geometry.stream_outputs)
                .any(|(slot, bound)| {
                    slot.is_some()
                        && bound.as_ref().is_none_or(|bound| {
                            u64::from(bound.memory.size()).next_multiple_of(4)
                                > self.limits.max_storage_buffer_binding_size
                        })
                })
        {
            return None;
        }
        Some((|| {
            self.flush()?;
            let arguments = realize(self)?;
            let words = if draw.indices.is_some() { 5 } else { 4 };
            let (arguments, offset) = if let Some(predicate) = draw.predicate {
                (
                    self.guard_arguments(
                        predicate,
                        crate::webgpu::predication::Arguments::Indirect {
                            buffer: &arguments,
                            offset: u64::from(offset),
                            count: words,
                        },
                    )?,
                    0,
                )
            } else {
                (arguments, u64::from(offset))
            };
            let mut declaration: DemandDeclaration = [[0; 4]; 135];
            let measure = u32::from(!draw.pipeline_statistics.is_empty());
            declaration[134][3] = measure;
            let index_source = draw
                .indices
                .map(|index| {
                    declaration[134] = [index.byte_offset, index_width, index.data.size(), measure];
                    self.geometry_source(&index.data)
                })
                .transpose()?;
            let mut next = 0;
            let mut targets = Vec::new();
            for (slot, (slot_layout, target)) in
                layout.slots.iter().zip(geometry.stream_outputs).enumerate()
            {
                let (Some(slot_layout), Some(target)) = (slot_layout, target) else {
                    continue;
                };
                declaration[0][slot] = slot_layout.stride;
                declaration[1][slot] = target.memory.size();
                let end = next + slot_layout.components.len();
                declaration[2 + slot] = [next as u32, end as u32, 0, 0];
                for (index, &[from, to]) in slot_layout.components.iter().enumerate() {
                    declaration[6 + next + index] = [from, to, 0, 0];
                }
                next = end;
                targets.push((
                    slot,
                    target,
                    self.realize_buffer_memory(&target.memory)?,
                    self.realize_buffer_memory(&target.cursor)?,
                ));
            }
            if targets.is_empty() {
                return Ok(());
            }
            let constants = if constants_size == 0 {
                None
            } else {
                let mut copies = Vec::new();
                // The shader record contains the VS fields followed by the GS fields.
                for (used, bound) in constants {
                    for constant in used {
                        let memory = bound.get(constant.slot as usize).and_then(Option::as_ref);
                        let bytes = u64::from(constant.registers) * 16;
                        copies.push((self.compute_uniform(memory, bytes)?, bytes));
                    }
                }
                Some(self.compute_buffer_arena(
                    ResourceStage::Geometry,
                    std::iter::empty(),
                    &[],
                    copies,
                    &mut [],
                    Paging::Disabled,
                )?)
            };
            let mut queries = geometry
                .queries
                .iter()
                .filter(|scope| scope.stream.is_none_or(|id| id == 0))
                .map(|scope| {
                    self.realize_buffer_memory(&scope.memory)
                        .map(|buffer| (&scope.memory, buffer, usize::from(scope.overflow)))
                })
                .collect::<Result<Vec<_>>>()?;
            for scope in draw.pipeline_statistics {
                if scope.size() as usize != PipelineStatistics::SIZE {
                    return Err(RenderError::InvalidCall);
                }
                queries.push((scope, self.realize_buffer_memory(scope)?, 2));
            }
            let state = self
                .geometry
                .stream_output
                .get_or_insert_with(|| State::new(&self.device));
            let demand = state
                .demand
                .get_or_insert_with(|| DemandCapture::new(&self.device));
            let pipeline = demand.pipeline(&self.device, source, constants.is_some());
            let declaration = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D indirect stream output layout"),
                    contents: bytemuck::cast_slice(&declaration),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.clear_buffer(&demand.state, 0, None);
            encoder.copy_buffer_to_buffer(
                &arguments,
                offset,
                &demand.state,
                PACKET_OFFSET,
                u64::from(words) * 4,
            );
            let mut slots: [&wgpu::Buffer; 4] = std::array::from_fn(|slot| &demand.dummy[slot]);
            for (slot, _, target, cursor) in &targets {
                slots[*slot] = target;
                encoder.copy_buffer_to_buffer(cursor, 0, &demand.state, (*slot * 4) as u64, 4);
            }
            let group_layout = pipeline.get_bind_group_layout(0);
            let [slot0, slot1, slot2, slot3] = slots;
            let index = index_source.as_ref().unwrap_or(&state.empty);
            let group = if let Some(constants) = constants {
                constants.gather(&mut encoder);
                let packed = constants.buffer().unwrap();
                bind(
                    &self.device,
                    &group_layout,
                    [
                        &demand.state,
                        &declaration,
                        slot0,
                        slot1,
                        slot2,
                        slot3,
                        index,
                        packed,
                    ],
                )
            } else {
                bind(
                    &self.device,
                    &group_layout,
                    [
                        &demand.state,
                        &declaration,
                        slot0,
                        slot1,
                        slot2,
                        slot3,
                        index,
                    ],
                )
            };
            encode(&mut encoder, &pipeline, &group, [1, 1]);
            for (slot, _, _, cursor) in &targets {
                encoder.copy_buffer_to_buffer(&demand.state, (*slot * 4) as u64, cursor, 0, 4);
            }
            if !queries.is_empty() {
                let layout = demand.query.get_bind_group_layout(0);
                let mut query_kinds = [None, None, None];
                for (_, buffer, kind) in &queries {
                    let params = query_kinds[*kind].get_or_insert_with(|| {
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Direct3D indirect stream output query kind"),
                                contents: bytemuck::bytes_of(&[*kind as u32, 0, 0, 0]),
                                usage: wgpu::BufferUsages::UNIFORM,
                            })
                    });
                    let group = bind(&self.device, &layout, [&demand.state, buffer, params]);
                    encode(&mut encoder, &demand.query, &group, [1, 1]);
                }
            }
            self.queue.submit([encoder.finish()]);
            for (_, output, _, _) in &targets {
                self.mark_buffer_memory_written(&output.memory);
                self.mark_buffer_memory_written(&output.cursor);
            }
            for (scope, _, _) in &queries {
                self.mark_buffer_memory_written(scope);
            }
            Ok(())
        })())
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
        let mut resources = Vec::new();
        for (index, (layout, bound)) in layout.slots.iter().zip(geometry.stream_outputs).enumerate()
        {
            if let (Some(layout), Some(bound)) = (layout, bound)
                && layout.stream == stream
            {
                if u64::from(bound.memory.size()).next_multiple_of(4)
                    > self.limits.max_storage_buffer_binding_size
                {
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
        if resources.is_empty() {
            return Ok(());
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
