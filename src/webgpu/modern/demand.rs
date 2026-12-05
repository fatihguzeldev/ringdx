use super::{CapturedPrimitiveIds, IndirectPacketKey, IndirectRaster, Renderer, Result};
use crate::graphics::modern::{BufferMemory, Draw, Predicate};
use std::num::NonZeroU64;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(super) struct State {
    pipelines: [Option<wgpu::ComputePipeline>; 2],
    recent: [Option<Cached>; 4],
}

struct Cached {
    key: IndirectPacketKey,
    layout: Layout,
    mesh: Option<wgpu::Buffer>,
    packet: IndirectRaster,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Vertex {
    Procedural,
    Mesh,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    vertices_per_item: u32,
    inputs_per_item: u32,
    input_overlap: u32,
}

impl Renderer {
    pub(super) fn render_expanded_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
    ) -> Option<Result<()>> {
        self.render_expanded(draw, scopes, |renderer, layout, mesh| {
            renderer.demand_packet(draw, arguments, key, layout, mesh)
        })
    }

    pub(super) fn render_expanded_auto(
        &mut self,
        draw: &Draw<'_>,
        arguments: &wgpu::Buffer,
        scopes: &[BufferMemory],
    ) -> Option<Result<()>> {
        self.render_expanded(draw, scopes, |renderer, layout, mesh| {
            renderer.prepare_demand(arguments, 0, layout, mesh, draw.predicate)
        })
    }

    fn render_expanded(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        prepare: impl FnOnce(&mut Self, Layout, Option<&wgpu::Buffer>) -> Result<IndirectRaster>,
    ) -> Option<Result<()>> {
        if draw.indices.is_some()
            || draw.buffer_targets.iter().any(Option::is_some)
            || draw.pipeline.writes_stencil_ref()
            || draw.pipeline.reads_inner_coverage()
            || draw.pipeline.rasterizer_ordered_uavs() != 0
            || draw.pipeline.selects_viewport()
            || draw.pipeline.selects_target_layer()
        {
            return None;
        }
        let demand = match (draw.geometry, draw.tessellation) {
            (Some(geometry), None) => geometry.pipeline.demand.as_ref()?,
            (None, Some(tessellation)) => tessellation.pipeline.demand.as_ref()?,
            _ => return None,
        };
        let layout = Layout {
            vertices_per_item: demand.vertices_per_item,
            inputs_per_item: demand.inputs_per_item,
            input_overlap: demand.input_overlap,
        };
        let native = Draw {
            pipeline: &demand.pipeline,
            geometry: None,
            tessellation: None,
            range: 0..0,
            instances: 0..0,
            predicate: None,
            raster: draw.raster.clone(),
            ..*draw
        };
        if self.uses_software_raster(&native, scopes, false) {
            return None;
        }
        match self.specialize_texture_views(&native) {
            Ok(Some(_)) => return None,
            Err(error) => return Some(Err(error)),
            Ok(None) => {}
        }
        Some((|| {
            let mesh = demand
                .mesh_source
                .as_ref()
                .map(|_| self.demand_mesh(demand))
                .transpose()?;
            let packet = prepare(self, layout, mesh.as_ref())?;
            self.render_modern_draw(&native, scopes, Some(&packet))
        })())
    }

    fn demand_packet(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        layout: Layout,
        mesh: Option<&wgpu::Buffer>,
    ) -> Result<IndirectRaster> {
        let predicate = draw.predicate;
        if predicate.is_none()
            && let Some(entry) = self.modern.demand.recent.iter().flatten().find(|entry| {
                entry.key == key && entry.layout == layout && entry.mesh.as_ref() == mesh
            })
        {
            return Ok(entry.packet.clone());
        }
        let source = self.realize_buffer_memory(arguments)?;
        let packet =
            self.prepare_demand(&source, u64::from(key.offset), layout, mesh, predicate)?;
        if predicate.is_none() {
            self.modern.demand.recent.rotate_right(1);
            self.modern.demand.recent[0] = Some(Cached {
                key,
                layout,
                mesh: mesh.cloned(),
                packet: packet.clone(),
            });
        }
        Ok(packet)
    }

    fn prepare_demand(
        &mut self,
        source: &wgpu::Buffer,
        offset: u64,
        layout: Layout,
        mesh: Option<&wgpu::Buffer>,
        predicate: Option<&Predicate>,
    ) -> Result<IndirectRaster> {
        let guarded;
        let (source, offset) = if let Some(predicate) = predicate {
            guarded = self.guard_arguments(
                predicate,
                super::super::predication::Arguments::Indirect {
                    buffer: source,
                    offset,
                    count: 4,
                },
            )?;
            (&guarded, 0)
        } else {
            (source, offset)
        };
        self.flush()?;
        let buffer = |label, size, usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let command = buffer(
            "Direct3D shader expansion indirect draws",
            16,
            wgpu::BufferUsages::INDIRECT,
        );
        let dimensions = buffer(
            "Direct3D shader expansion indirect dimensions",
            16,
            wgpu::BufferUsages::UNIFORM,
        );
        let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
        let base = offset / alignment * alignment;
        let relative = offset - base;
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D shader expansion indirect configuration"),
                contents: bytemuck::bytes_of(&[
                    layout.vertices_per_item,
                    (relative / 4) as u32,
                    layout.inputs_per_item,
                    layout.input_overlap,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.modern.demand.pipelines[usize::from(mesh.is_some())]
            .get_or_insert_with(|| {
                let module = self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Direct3D shader expansion indirect draws"),
                        source: wgpu::ShaderSource::Wgsl(include_str!("demand.wgsl").into()),
                    });
                self.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D shader expansion indirect draws"),
                        module: &module,
                        entry_point: Some(if mesh.is_some() {
                            "prepare_mesh_draws"
                        } else {
                            "prepare_draws"
                        }),
                        layout: None,
                        compilation_options: Default::default(),
                        cache: None,
                    })
            });
        let entries = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: source,
                    offset: base,
                    size: NonZeroU64::new(relative + 16),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: params.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: command.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: dimensions.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: mesh.unwrap_or(&dimensions).as_entire_binding(),
            },
        ];
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D shader expansion indirect resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries[..4 + usize::from(mesh.is_some())],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(IndirectRaster {
            buffer: command,
            offset: 0,
            ids: Some(
                self.modern
                    .draw_ids
                    .gpu_binding_with_mesh(&self.device, &dimensions, mesh),
            ),
            bounds_geometry: false,
            captured: None,
            primitive_ids: CapturedPrimitiveIds::default(),
            raw_pull: None,
            demand_vertex: Some(if mesh.is_some() {
                Vertex::Mesh
            } else {
                Vertex::Procedural
            }),
            inline_software: None,
            output_layer: [0; 2],
        })
    }
}
