//! UAVs used by expanded geometry and tessellation workgroups. Each
//! dispatch gathers the latest graphics views, including preceding stages.
use super::{
    BOUNDS_BYTES, BOUNDS_COUNT, COUNTER_BYTES, CounterCopies, Renderer, Result, buffer_layout,
    uav_arena,
};
use crate::{
    graphics::{RenderError, modern::Draw},
    shaders::dxbc::{
        EXTENDED_STAGE_UAV_GROUP, PackedUavs, STORAGE_BOUNDS_BINDING, STORAGE_COUNTERS_BINDING,
        Shader, UAV_SLOTS,
    },
};
use wgpu::{BufferBindingType, util::DeviceExt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::webgpu) struct Layout {
    pub banks: PackedUavs,
    counters: u64,
}

impl Layout {
    pub fn buffers(self) -> u32 {
        u32::from(self.banks.count) + u32::from(self.counters != 0)
    }

    pub fn layout(self, device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let storage = BufferBindingType::Storage { read_only: false };
        let mut entries = vec![buffer_layout(
            STORAGE_BOUNDS_BINDING,
            BufferBindingType::Uniform,
            BOUNDS_BYTES,
        )];
        entries
            .extend((0..self.banks.count).map(|bank| buffer_layout(u32::from(bank), storage, 4)));
        if self.counters != 0 {
            entries.push(buffer_layout(
                STORAGE_COUNTERS_BINDING,
                storage,
                COUNTER_BYTES,
            ));
        }
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D expanded stage UAVs"),
            entries: &entries,
        })
    }
}

pub(in crate::webgpu) struct Plan {
    packed: uav_arena::WritablePlan,
    pub layout: Layout,
}

impl Plan {
    pub fn new(
        limits: &wgpu::Limits,
        draw: &Draw<'_>,
        shaders: &[&Shader],
    ) -> Result<Option<Self>> {
        if shaders.is_empty() {
            return Ok(None);
        }
        if limits.max_bind_groups <= EXTENDED_STAGE_UAV_GROUP
            || limits.max_bindings_per_bind_group <= STORAGE_COUNTERS_BINDING
            || limits.max_uniform_buffer_binding_size < BOUNDS_BYTES
            || shaders.iter().any(|s| !s.texture_uavs().is_empty())
        {
            return Err(RenderError::Unsupported);
        }
        let mut views = [None; UAV_SLOTS];
        let mut counters = 0u64;
        for shader in shaders {
            for view in shader.buffer_uavs() {
                views[view.slot as usize] = Some(view);
            }
            for counter in shader.unordered_access_counters() {
                if counter.increment.is_some() {
                    counters |= 1 << counter.slot;
                }
            }
        }
        let packed = uav_arena::WritablePlan::prepare(
            views.into_iter().flatten(),
            draw.pixel_uavs,
            limits,
            limits.max_storage_buffers_per_shader_stage,
        )?;
        let layout = Layout {
            banks: packed.layout,
            counters,
        };
        Ok(Some(Self { packed, layout }))
    }

    pub fn bind(
        &self,
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        pipeline: &wgpu::ComputePipeline,
    ) -> Result<Bindings> {
        let mut bounds = [[0; 4]; BOUNDS_COUNT];
        let arena = self.packed.bind(
            renderer,
            uav_arena::Owner::Compute,
            draw.pixel_uavs,
            &mut bounds,
        )?;
        let counters = (self.layout.counters != 0)
            .then(|| {
                renderer.prepare_counter_copies(
                    (0..UAV_SLOTS)
                        .filter(|slot| self.layout.counters & (1 << slot) != 0)
                        .map(|slot| {
                            (
                                slot,
                                draw.pixel_uavs
                                    .get(slot)
                                    .and_then(Option::as_ref)
                                    .and_then(|v| v.counter.as_ref()),
                            )
                        }),
                )
            })
            .transpose()?;
        let bounds = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D expanded stage UAV bounds"),
                contents: bytemuck::cast_slice(&bounds),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: STORAGE_BOUNDS_BINDING,
            resource: bounds.as_entire_binding(),
        }];
        entries.extend(
            arena
                .banks()
                .iter()
                .enumerate()
                .map(|(bank, (buffer, size))| wgpu::BindGroupEntry {
                    binding: bank as u32,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset: 0,
                        size: std::num::NonZeroU64::new(*size),
                    }),
                }),
        );
        if let Some(copies) = &counters {
            entries.push(wgpu::BindGroupEntry {
                binding: STORAGE_COUNTERS_BINDING,
                resource: copies.scratch.as_entire_binding(),
            });
        }
        let group = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D expanded stage UAV views"),
                layout: &pipeline.get_bind_group_layout(EXTENDED_STAGE_UAV_GROUP),
                entries: &entries,
            });
        arena.mark_sparse_written(renderer);
        Ok(Bindings {
            arena,
            counters,
            group,
        })
    }
}

pub(in crate::webgpu) struct Bindings {
    arena: uav_arena::Arena,
    counters: Option<CounterCopies>,
    group: wgpu::BindGroup,
}

impl Bindings {
    pub fn set(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_bind_group(EXTENDED_STAGE_UAV_GROUP, &self.group, &[]);
    }

    pub fn copy(&self, encoder: &mut wgpu::CommandEncoder, gather: bool) {
        self.arena.copy(encoder, gather);
        if let Some(copies) = &self.counters {
            copies.transfer(encoder, gather);
        }
    }
}
