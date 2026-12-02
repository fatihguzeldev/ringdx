use super::{Renderer, Result, bind, encode, kernel};
use crate::graphics::{RenderError, modern::GeometryDraw};
use wgpu::util::DeviceExt;

type Declaration = [[u32; 4]; 129];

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
        }
    }
}

impl Renderer {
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
