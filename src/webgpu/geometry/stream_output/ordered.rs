use super::{
    CAPTURE_STATE_BYTES, CURSOR_BYTES, DemandCapture, Renderer, Result, State, bind, encode,
    kernel, paged, stream_declaration,
};
use crate::graphics::{
    RenderError,
    modern::{BufferMemory, Draw, GeometryDraw, StreamOutputBuffer, StreamOutputLayout},
};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) const GROUP: u32 = 2;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(in crate::webgpu) struct Layout {
    active: u32,
    pages: u32,
}

impl Layout {
    pub(in crate::webgpu) fn fit<T>(
        limits: &wgpu::Limits,
        draw: &Draw<'_>,
        texture_slots: u32,
        mut attempt: impl FnMut(Option<Self>) -> Result<T>,
    ) -> Result<T> {
        let Some(geometry) = draw.geometry.filter(GeometryDraw::captures_stream_output) else {
            return attempt(None);
        };
        if limits.max_bind_groups <= GROUP {
            return Err(RenderError::Unsupported);
        }
        let layout = geometry.pipeline.stream_output().unwrap();
        let mut active = 0;
        let mut pages = 0;
        let mut targets = [0; 4];
        for (slot, (field, target)) in layout.slots.iter().zip(geometry.stream_outputs).enumerate()
        {
            if field.is_some()
                && let Some(target) = target
            {
                active |= 1 << slot;
                let bytes = target.memory.size();
                if limits.max_texture_dimension_2d >= paged::EDGE
                    && paged::layers(bytes) <= limits.max_texture_array_layers
                {
                    targets[slot] = bytes;
                }
                if u64::from(bytes).next_multiple_of(4) > limits.max_storage_buffer_binding_size {
                    if targets[slot] == 0 {
                        return Err(RenderError::Unsupported);
                    }
                    pages |= 1 << slot;
                }
            }
        }
        crate::webgpu::uav_budget::fit_stream(pages, targets, texture_slots, |pages| {
            attempt(Some(Self { active, pages }))
        })
    }

    pub(in crate::webgpu) fn storage_textures(self) -> u32 {
        self.pages.count_ones()
    }

    pub(in crate::webgpu) fn storage_buffers(self) -> u32 {
        crate::webgpu::uav_budget::stream_buffers(self.active, self.pages)
    }

    pub(in crate::webgpu) fn source(self) -> String {
        let source = concat!(
            include_str!("../../../graphics/stream_output_demand.wgsl"),
            include_str!("../../../shaders/dxbc/wgsl/geometry_stream_output_io.wgsl"),
            "
const dx_capture_has_geometry = true;
fn ordered_stream_begin() { dx_capture_result = dx_capture_state; }
fn ordered_stream_end() { dx_capture_state = dx_capture_result; }
",
        );
        // A query retains the declaration and zero capacities of unbound
        // targets, but their stores need no GPU resource or dummy binding.
        let mut source = source.to_owned();
        for slot in 0..4 {
            if self.active & (1 << slot) == 0 {
                let binding = slot + 2;
                let name = format!("dx_capture_target{slot}");
                source = source
                    .replace(&format!("@group(0) @binding({binding}) var<storage, read_write> {name}: array<u32>;"), "")
                    .replace(&format!("{name}[address] = value;"), "");
            }
        }
        if self.pages != 0 {
            source = paged::specialize(source, self.pages);
        }
        source.replace("@group(0)", &format!("@group({GROUP})"))
    }
}

struct Target<'a> {
    slot: usize,
    target: &'a StreamOutputBuffer,
    words: wgpu::Buffer,
    cursor: wgpu::Buffer,
}

pub(in crate::webgpu) struct Packet<'a> {
    bound: wgpu::BindGroup,
    state: wgpu::Buffer,
    targets: Vec<Target<'a>>,
    layout: &'a StreamOutputLayout,
    queries: &'a [crate::graphics::modern::StreamOutputQueryScope],
    pages: u32,
}

impl<'a> Packet<'a> {
    pub(in crate::webgpu) fn prepare(
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        geometry: GeometryDraw<'a>,
        layout: Layout,
        group_layout: &wgpu::BindGroupLayout,
    ) -> Result<Self> {
        let streams = geometry
            .pipeline
            .stream_output()
            .ok_or(RenderError::InvalidCall)?;
        let declaration = stream_declaration(geometry, streams);
        let declaration = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D ordered stream-output layout"),
                contents: bytemuck::cast_slice(&declaration),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let mut targets = Vec::new();
        for (slot, target) in geometry.stream_outputs.iter().enumerate() {
            if streams.slots[slot].is_none() {
                continue;
            }
            if let Some(target) = target {
                let words = renderer.realize_buffer_memory(&target.memory)?;
                let cursor = renderer.realize_buffer_memory(&target.cursor)?;
                targets.push(Target {
                    slot,
                    target,
                    words,
                    cursor,
                });
            }
        }
        let demand = renderer
            .geometry
            .stream_output
            .get_or_insert_with(|| State::new(&renderer.device))
            .demand
            .get_or_insert_with(|| DemandCapture::new(&renderer.device));
        let state = demand.state.clone();
        encoder.clear_buffer(&state, 0, Some(CAPTURE_STATE_BYTES));
        let mut bindings = [state.as_entire_binding(), declaration.as_entire_binding()]
            .into_iter()
            .enumerate()
            .map(|(binding, resource)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource,
            })
            .collect::<Vec<_>>();
        for (slot, cached) in demand.paged.iter_mut().enumerate() {
            let Some(target) = targets.iter().find(|target| target.slot == slot) else {
                continue;
            };
            encoder.copy_buffer_to_buffer(
                &target.cursor,
                0,
                &state,
                slot as u64 * CURSOR_BYTES,
                CURSOR_BYTES,
            );
            let resource = if layout.pages & (1 << slot) != 0 {
                let output =
                    paged::Output::get(cached, &renderer.device, target.target.memory.size());
                wgpu::BindingResource::TextureView(&output.view)
            } else {
                target.words.as_entire_binding()
            };
            bindings.push(wgpu::BindGroupEntry {
                binding: slot as u32 + 2,
                resource,
            });
        }
        let bound = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D ordered stream-output"),
                layout: group_layout,
                entries: &bindings,
            });
        Ok(Self {
            bound,
            state,
            targets,
            layout: streams,
            queries: geometry.queries,
            pages: layout.pages,
        })
    }

    pub(in crate::webgpu) fn bind(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_bind_group(GROUP, &self.bound, &[]);
    }

    pub(in crate::webgpu) fn finish(
        self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        writes: &mut Vec<BufferMemory>,
    ) -> Result<()> {
        let queries = self
            .queries
            .iter()
            .map(|query| {
                renderer
                    .realize_buffer_memory(&query.memory)
                    .map(|buffer| (query, buffer))
            })
            .collect::<Result<Vec<_>>>()?;
        let demand = renderer
            .geometry
            .stream_output
            .as_mut()
            .unwrap()
            .demand
            .as_mut()
            .unwrap();
        for Target {
            slot,
            target,
            words,
            cursor,
        } in self.targets
        {
            if self.pages & (1 << slot) != 0 {
                let copy = demand
                    .copy_paged
                    .get_or_insert_with(|| paged::CopyOutput::new(&renderer.device));
                copy.encode(
                    &renderer.device,
                    encoder,
                    paged::Transfer {
                        layout: self.layout,
                        slot,
                        output: demand.paged[slot].as_ref().unwrap(),
                        capture: &self.state,
                        cursor: &cursor,
                        buffer: &words,
                        bytes: target.memory.size(),
                    },
                );
            }
            encoder.copy_buffer_to_buffer(
                &self.state,
                slot as u64 * CURSOR_BYTES,
                &cursor,
                0,
                CURSOR_BYTES,
            );
            writes.extend([target.memory.clone(), target.cursor.clone()]);
        }
        for (query, buffer) in queries {
            let pipeline = demand.queries[usize::from(query.overflow)].get_or_insert_with(|| {
                kernel(
                    &renderer.device,
                    "Direct3D ordered stream-output queries",
                    concat!(
                        include_str!("../../../graphics/stream_output_demand.wgsl"),
                        include_str!("demand_query.wgsl"),
                    ),
                    if query.overflow {
                        "accumulate_overflow"
                    } else {
                        "accumulate_statistics"
                    },
                    None,
                )
            });
            let params = renderer
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D ordered stream-output query stream"),
                    contents: bytemuck::bytes_of(&[u32::from(query.stream.unwrap_or(4)), 0, 0, 0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let group = bind(
                &renderer.device,
                &pipeline.get_bind_group_layout(0),
                [&self.state, &buffer, &params],
            );
            encode(encoder, pipeline, &group, [1, 1]);
            writes.push(query.memory.clone());
        }
        Ok(())
    }
}
