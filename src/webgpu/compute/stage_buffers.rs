use super::{
    BOUNDS_COUNT, BoundBuffer, Renderer, Result, buffer_layout, capture_buffers, storage_range,
};
use crate::{
    graphics::{RenderError, modern::StorageView},
    shaders::dxbc::{
        BUFFER_SRV_SLOTS, ComputeConstantBuffer, EXTENDED_STAGE_SRV_ARENA,
        EXTENDED_STAGE_SRV_GROUP, ResourceStage, STORAGE_BOUNDS_BINDING, SampledResources,
        StorageUse,
    },
    webgpu::modern::{textures, uniforms},
};
use std::num::NonZeroU64;
use wgpu::{BufferBindingType, util::DeviceExt};

pub(in crate::webgpu) const GROUP: u32 = EXTENDED_STAGE_SRV_GROUP;
const BOUNDS_BYTES: u64 = BUFFER_SRV_SLOTS as u64 * 16;

fn validate(limits: &wgpu::Limits, storage_bindings: u32, srvs: bool) -> Result<()> {
    if storage_bindings > limits.max_storage_buffers_per_shader_stage
        || srvs
            && (limits.max_bind_groups <= GROUP
                || STORAGE_BOUNDS_BINDING >= limits.max_bindings_per_bind_group
                || BOUNDS_BYTES > limits.max_uniform_buffer_binding_size)
    {
        return Err(RenderError::Unsupported);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(in crate::webgpu) struct Budget {
    pub spilled: u32,
    pub packed: bool,
    pub paged: bool,
}

pub(in crate::webgpu) fn budget(
    limits: &wgpu::Limits,
    declarations: &[ComputeConstantBuffer],
    first_binding: u32,
    fixed_storage: u32,
    srvs: &[StorageUse],
    sampled: SampledResources<'_>,
    bound: &[Option<StorageView>],
) -> Result<Budget> {
    let uniforms = 1 + u32::from(!srvs.is_empty());
    let spilled = uniforms::spill_bindings(
        limits,
        declarations.iter().map(|constant| {
            (
                first_binding + constant.slot,
                u64::from(constant.registers) * 16,
            )
        }),
        uniforms + u32::from(!sampled.textures.is_empty()),
    )?
    .bindings;
    let fixed = fixed_storage + spilled.count_ones();
    let individual_paging =
        capture_buffers::requires_individual_paging(srvs.iter().copied(), bound, limits);
    let packed = individual_paging
        || fixed + srvs.len() as u32 > limits.max_storage_buffers_per_shader_stage
            && !srvs.is_empty();
    let paged = packed
        && (individual_paging
            || capture_buffers::requires_paging(srvs.iter().copied(), bound, limits));
    if packed && EXTENDED_STAGE_SRV_ARENA >= limits.max_bindings_per_bind_group {
        return Err(RenderError::Unsupported);
    }
    let charged = if packed {
        u32::from(!paged)
    } else {
        srvs.len() as u32
    };
    validate(limits, fixed + charged, !srvs.is_empty())?;
    let available = capture_buffers::sampled_limits(limits, paged);
    let atlas = textures::needs_atlas(sampled.textures, &available);
    textures::validate_stage_layout_atlas(
        &available,
        sampled,
        uniforms + declarations.len() as u32 - spilled.count_ones(),
        atlas,
    )?;
    Ok(Budget {
        spilled,
        packed,
        paged,
    })
}

pub(in crate::webgpu) fn constant_layout(
    binding: u32,
    registers: u32,
    spilled: u32,
) -> wgpu::BindGroupLayoutEntry {
    let kind = if spilled & (1 << binding) == 0 {
        BufferBindingType::Uniform
    } else {
        BufferBindingType::Storage { read_only: true }
    };
    buffer_layout(binding, kind, u64::from(registers) * 16)
}

pub(in crate::webgpu) fn layout(
    device: &wgpu::Device,
    declarations: &[StorageUse],
    budget: Budget,
) -> Option<wgpu::BindGroupLayout> {
    if declarations.is_empty() {
        return None;
    }
    let mut entries = Vec::new();
    if budget.packed {
        entries.extend([
            if budget.paged {
                capture_buffers::texture_layout(EXTENDED_STAGE_SRV_ARENA)
            } else {
                buffer_layout(
                    EXTENDED_STAGE_SRV_ARENA,
                    BufferBindingType::Storage { read_only: true },
                    4,
                )
            },
            buffer_layout(
                STORAGE_BOUNDS_BINDING,
                BufferBindingType::Uniform,
                BOUNDS_BYTES,
            ),
        ]);
    } else {
        extend_layout(
            &mut entries,
            declarations,
            [14, STORAGE_BOUNDS_BINDING],
            wgpu::ShaderStages::COMPUTE,
        );
    }
    Some(
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D graphics buffer SRVs"),
            entries: &entries,
        }),
    )
}

pub(in crate::webgpu) fn extend_layout(
    entries: &mut Vec<wgpu::BindGroupLayoutEntry>,
    declarations: &[StorageUse],
    [base, bounds]: [u32; 2],
    visibility: wgpu::ShaderStages,
) {
    if declarations.is_empty() {
        return;
    }
    entries.extend(declarations.iter().map(|buffer| {
        let mut entry = buffer_layout(
            base + buffer.slot,
            BufferBindingType::Storage { read_only: true },
            4,
        );
        entry.visibility = visibility;
        entry
    }));
    let mut entry = buffer_layout(bounds, BufferBindingType::Uniform, BOUNDS_BYTES);
    entry.visibility = visibility;
    entries.push(entry);
}

pub(in crate::webgpu) struct BufferSrvs {
    buffers: Vec<BoundBuffer>,
    bounds: wgpu::Buffer,
    bounds_binding: u32,
}

impl BufferSrvs {
    pub(in crate::webgpu) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.buffers
            .iter()
            .map(|buffer| wgpu::BindGroupEntry {
                binding: buffer.binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer.buffer,
                    offset: buffer.offset,
                    size: NonZeroU64::new(buffer.size),
                }),
            })
            .chain(std::iter::once(wgpu::BindGroupEntry {
                binding: self.bounds_binding,
                resource: self.bounds.as_entire_binding(),
            }))
    }
}

impl Renderer {
    pub(in crate::webgpu) fn stage_buffer_srvs(
        &mut self,
        layout: &wgpu::BindGroupLayout,
        declarations: &[StorageUse],
        views: &[Option<StorageView>],
        packed_stage: Option<(ResourceStage, bool)>,
    ) -> Result<wgpu::BindGroup> {
        if let Some((stage, paged)) = packed_stage {
            let mut bounds = [[0; 4]; BOUNDS_COUNT];
            let arena = self.compute_buffer_arena(
                stage,
                declarations.iter().copied(),
                views,
                Vec::new(),
                &mut bounds,
                if paged {
                    capture_buffers::Paging::Required
                } else {
                    capture_buffers::Paging::Disabled
                },
            )?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            arena.gather(&mut encoder);
            self.queue.submit([encoder.finish()]);
            let bounds = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D packed graphics buffer SRV ranges"),
                    contents: bytemuck::cast_slice(&bounds[..BUFFER_SRV_SLOTS]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let buffer = arena.binding();
            let resource = if let Some(view) = arena.texture() {
                wgpu::BindingResource::TextureView(view)
            } else {
                let buffer = buffer.as_ref().expect("packed graphics SRV storage");
                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer.buffer,
                    offset: 0,
                    size: NonZeroU64::new(buffer.size),
                })
            };
            let entries = [
                wgpu::BindGroupEntry {
                    binding: EXTENDED_STAGE_SRV_ARENA,
                    resource,
                },
                wgpu::BindGroupEntry {
                    binding: STORAGE_BOUNDS_BINDING,
                    resource: bounds.as_entire_binding(),
                },
            ];
            return Ok(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D packed graphics buffer SRVs"),
                layout,
                entries: &entries,
            }));
        }
        let bindings =
            self.buffer_srv_resources(declarations, views, [14, STORAGE_BOUNDS_BINDING])?;
        let entries: Vec<_> = bindings.entries().collect();
        Ok(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D graphics buffer SRVs"),
            layout,
            entries: &entries,
        }))
    }

    pub(in crate::webgpu) fn buffer_srv_resources(
        &mut self,
        declarations: &[StorageUse],
        views: &[Option<StorageView>],
        [base, bounds_binding]: [u32; 2],
    ) -> Result<BufferSrvs> {
        let mut bounds = [[0; 4]; BUFFER_SRV_SLOTS];
        let mut buffers = Vec::with_capacity(declarations.len());
        for declaration in declarations {
            let slot = declaration.slot as usize;
            let (buffer, offset, size) = if let Some(view) =
                views.get(slot).and_then(Option::as_ref)
            {
                let (offset, size, range) = storage_range(view, declaration.access, &self.limits)?;
                bounds[slot] = range;
                (self.realize_buffer_memory(&view.buffer)?, offset, size)
            } else {
                // All null SRVs share one inert backing; each declared range has length zero.
                let buffer = self
                    .compute
                    .null_storage
                    .entry(STORAGE_BOUNDS_BINDING)
                    .or_insert_with(|| {
                        self.device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Direct3D unbound shader buffer"),
                            size: 4,
                            usage: wgpu::BufferUsages::STORAGE,
                            mapped_at_creation: false,
                        })
                    });
                (buffer.clone(), 0, 4)
            };
            buffers.push(BoundBuffer {
                binding: base + declaration.slot,
                buffer,
                offset,
                size,
            });
        }
        let range = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D graphics buffer SRV ranges"),
                contents: bytemuck::cast_slice(&bounds),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(BufferSrvs {
            buffers,
            bounds: range,
            bounds_binding,
        })
    }
}
