use super::{CapturedPrimitiveIds, IndirectPacketKey, IndirectRaster, Renderer, Result};
use crate::graphics::modern::{BufferMemory, Draw};
use std::num::NonZeroU64;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(super) struct State {
    pipeline: Option<wgpu::ComputePipeline>,
    recent: [Option<Cached>; 4],
}

struct Cached {
    key: IndirectPacketKey,
    layout: Layout,
    packets: [IndirectRaster; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    vertices_per_item: u32,
    inputs_per_item: u32,
}

impl Renderer {
    pub(super) fn render_expanded_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
    ) -> Option<Result<()>> {
        if draw.indices.is_some() || draw.buffer_targets.iter().any(Option::is_some) {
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
            let packets = self.demand_packets(draw, arguments, key, layout)?;
            for packet in &packets {
                self.render_modern_draw(&native, scopes, Some(packet))?;
            }
            Ok(())
        })())
    }

    fn demand_packets(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        layout: Layout,
    ) -> Result<[IndirectRaster; 2]> {
        let predicate = draw.predicate;
        if predicate.is_none()
            && let Some(entry) = self
                .modern
                .demand
                .recent
                .iter()
                .flatten()
                .find(|entry| entry.key == key && entry.layout == layout)
        {
            return Ok(entry.packets.clone());
        }
        let source = self.realize_buffer_memory(arguments)?;
        let (source, offset) = if let Some(predicate) = predicate {
            (
                self.guard_arguments(
                    predicate,
                    super::super::predication::Arguments::Indirect {
                        buffer: &source,
                        offset: u64::from(key.offset),
                        count: 4,
                    },
                )?,
                0,
            )
        } else {
            (source, u64::from(key.offset))
        };
        let packets = self.prepare_demand(&source, offset, layout)?;
        if predicate.is_none() {
            self.modern.demand.recent.rotate_right(1);
            self.modern.demand.recent[0] = Some(Cached {
                key,
                layout,
                packets: packets.clone(),
            });
        }
        Ok(packets)
    }

    fn prepare_demand(
        &mut self,
        source: &wgpu::Buffer,
        offset: u64,
        layout: Layout,
    ) -> Result<[IndirectRaster; 2]> {
        self.flush()?;
        let buffer = |label, size, usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let commands = buffer(
            "Direct3D shader expansion indirect draws",
            32,
            wgpu::BufferUsages::INDIRECT,
        );
        let values = [0, 1].map(|_| {
            buffer(
                "Direct3D shader expansion indirect dimensions",
                16,
                wgpu::BufferUsages::UNIFORM,
            )
        });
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
                    0,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.modern.demand.pipeline.get_or_insert_with(|| {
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
                    entry_point: Some("prepare_draws"),
                    layout: None,
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D shader expansion indirect resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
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
                    resource: commands.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: values[0].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: values[1].as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(std::array::from_fn(|slot| IndirectRaster {
            buffer: commands.clone(),
            offset: (slot * 16) as u64,
            ids: Some(
                self.modern
                    .draw_ids
                    .gpu_binding(&self.device, &values[slot]),
            ),
            bounds_geometry: false,
            captured: None,
            primitive_ids: CapturedPrimitiveIds::default(),
            raw_pull: None,
            demand_vertex: true,
        }))
    }
}
