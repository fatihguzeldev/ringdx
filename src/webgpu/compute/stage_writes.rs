//! UAVs used by expanded geometry and tessellation workgroups. Each
//! dispatch gathers the latest graphics views, including preceding stages.
use super::{
    BOUNDS_BYTES, BOUNDS_COUNT, COUNTER_BYTES, CounterCopies, Renderer, Result, buffer_layout,
    typed, uav_arena,
};
use crate::{
    graphics::{RenderError, modern::Draw},
    shaders::dxbc::{
        EXTENDED_STAGE_UAV_GROUP, PIXEL_STORAGE_TEXTURE_BASE, PackedUavs, STORAGE_BOUNDS_BINDING,
        STORAGE_COUNTERS_BINDING, Shader, StorageTextureUse, UAV_SLOTS,
    },
};
use wgpu::{BufferBindingType, util::DeviceExt};

fn texture_bindings(shaders: &[&Shader]) -> Vec<StorageTextureUse> {
    crate::shaders::dxbc::merge_graphics_texture_uavs(
        shaders
            .iter()
            .flat_map(|shader| shader.texture_uavs())
            .copied(),
        &[],
    )
    .expect("expanded stages share the linked graphics UAV declarations")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::webgpu) struct Layout {
    pub banks: PackedUavs,
    counters: u64,
    typed: Option<typed::Layout>,
    image_buffers: u32,
    pub image_uniforms: u32,
}

impl Layout {
    pub fn buffers(self) -> u32 {
        u32::from(self.banks.count) + u32::from(self.counters != 0) + self.image_buffers
    }

    pub fn emit(&self, source: &mut std::borrow::Cow<'_, str>, shaders: &[&Shader]) {
        crate::shaders::dxbc::emit_expanded_uavs(source.to_mut(), shaders, &self.banks);
        if let Some(typed) = self.typed {
            *source = crate::shaders::dxbc::specialize_pixel_storage(
                source,
                &texture_bindings(shaders),
                &typed.formats.map(|format| format.map(typed::Format::wgsl)),
                &typed.atomic_groups,
                EXTENDED_STAGE_UAV_GROUP,
            )
            .into();
        }
    }

    pub fn layout(&self, device: &wgpu::Device, shaders: &[&Shader]) -> wgpu::BindGroupLayout {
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
        if let Some(typed) = self.typed {
            typed::extend_layout(
                &mut entries,
                &typed,
                &texture_bindings(shaders),
                PIXEL_STORAGE_TEXTURE_BASE,
                wgpu::ShaderStages::COMPUTE,
            );
        }
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D expanded stage UAVs"),
            entries: &entries,
        })
    }
}

pub(in crate::webgpu) struct Plan<'a> {
    writes: u64,
    textures: Vec<StorageTextureUse>,
    typed: Option<Box<typed::Inputs<'a>>>,
    packed: uav_arena::WritablePlan,
    pub layout: Layout,
}

impl<'a> Plan<'a> {
    pub fn new(renderer: &Renderer, draw: &Draw<'a>, shaders: &[&Shader]) -> Result<Option<Self>> {
        if shaders.is_empty() {
            return Ok(None);
        }
        let limits = &renderer.limits;
        if limits.max_bind_groups <= EXTENDED_STAGE_UAV_GROUP
            || limits.max_bindings_per_bind_group <= STORAGE_COUNTERS_BINDING
            || limits.max_uniform_buffer_binding_size < BOUNDS_BYTES
        {
            return Err(RenderError::Unsupported);
        }
        let textures = texture_bindings(shaders);
        let typed = if textures.is_empty() {
            None
        } else {
            let inputs = typed::Inputs::for_expanded(renderer, draw, &textures)?;
            if inputs.uses_ordered_atomics() {
                return Err(RenderError::Unsupported);
            }
            inputs.validate_budget(renderer, 0, 0)?;
            Some(Box::new(inputs))
        };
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
            typed: typed.as_deref().map(typed::Inputs::layout),
            image_buffers: typed
                .as_deref()
                .map_or(0, typed::Inputs::atomic_buffer_count),
            image_uniforms: typed.as_deref().map_or(0, typed::Inputs::uniform_count),
        };
        Ok(Some(Self {
            writes: shaders
                .iter()
                .fold(0u64, |mask, shader| mask | shader.uav_write_mask()),
            packed,
            layout,
            textures,
            typed,
        }))
    }

    pub fn bind(
        &self,
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        pipeline: &wgpu::ComputePipeline,
    ) -> Result<Bindings> {
        renderer.realize_pixel_textures(self.typed.as_deref())?;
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
        let typed = self
            .typed
            .as_ref()
            .map(|typed| typed.resources(renderer, &self.textures))
            .transpose()?;
        if let Some(typed) = &typed {
            typed.publish_sparse_pages(renderer);
            entries.extend(typed.entries(PIXEL_STORAGE_TEXTURE_BASE));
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
            writes: self.writes,
            typed,
            arena,
            counters,
            group,
        })
    }
}

pub(in crate::webgpu) struct Bindings {
    pub writes: u64,
    typed: Option<typed::Resources>,
    arena: uav_arena::Arena,
    counters: Option<CounterCopies>,
    group: wgpu::BindGroup,
}

impl Bindings {
    pub fn set(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_bind_group(EXTENDED_STAGE_UAV_GROUP, &self.group, &[]);
    }

    pub fn copy(&self, encoder: &mut wgpu::CommandEncoder, gather: bool) {
        if let Some(typed) = &self.typed {
            if gather {
                typed.copy_in(encoder);
            } else {
                typed.copy_out(encoder);
            }
        }
        self.arena.copy(encoder, gather);
        if let Some(copies) = &self.counters {
            copies.transfer(encoder, gather);
        }
    }
}
