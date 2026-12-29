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
    pub writes: Option<super::stage_writes::Layout>,
    pub spilled: u32,
    pub packed: bool,
    pub paged: bool,
}

pub(in crate::webgpu) fn budget(
    limits: &wgpu::Limits,
    declarations: &[ComputeConstantBuffer],
    first_binding: u32,
    (fixed_storage, writes): (u32, Option<super::stage_writes::Layout>),
    srvs: &[StorageUse],
    sampled: SampledResources<'_>,
    bound: &[Option<StorageView>],
) -> Result<Budget> {
    let uniforms =
        1 + u32::from(!srvs.is_empty()) + writes.map_or(0, |layout| 1 + layout.image_uniforms);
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
    let fixed = fixed_storage + spilled.count_ones() + writes.map_or(0, |layout| layout.buffers());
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
        writes,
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

#[derive(Clone, Copy)]
pub(in crate::webgpu) struct ResidentStage<'a> {
    pub stage: ResourceStage,
    pub declarations: &'a [StorageUse],
    pub views: &'a [Option<StorageView>],
    pub direct: [u32; 2],
    pub packed: [u32; 2],
}

impl ResidentStage<'_> {
    pub(in crate::webgpu) fn extend_layout(
        self,
        entries: &mut Vec<wgpu::BindGroupLayoutEntry>,
        mode: crate::shaders::dxbc::PixelBufferArena,
    ) {
        use crate::shaders::dxbc::PixelBufferArena;
        if self.declarations.is_empty() {
            return;
        }
        if mode == PixelBufferArena::Direct {
            extend_layout(
                entries,
                self.declarations,
                self.direct,
                wgpu::ShaderStages::COMPUTE,
            );
        } else {
            let [data, bounds] = self.packed;
            entries.push(if mode == PixelBufferArena::Paged {
                capture_buffers::texture_layout(data)
            } else {
                buffer_layout(data, BufferBindingType::Storage { read_only: true }, 4)
            });
            entries.push(buffer_layout(
                bounds,
                BufferBindingType::Uniform,
                BOUNDS_BYTES,
            ));
        }
    }

    pub(in crate::webgpu) fn prepare(
        self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        mode: crate::shaders::dxbc::PixelBufferArena,
    ) -> Result<Option<ResidentBindings>> {
        use crate::shaders::dxbc::PixelBufferArena;
        if self.declarations.is_empty() {
            return Ok(None);
        }
        if mode == PixelBufferArena::Direct {
            return renderer
                .buffer_srv_resources(self.declarations, self.views, self.direct)
                .map(ResidentBindings::Direct)
                .map(Some);
        }
        let mut bounds = [[0; 4]; BUFFER_SRV_SLOTS];
        let arena = renderer.compute_buffer_arena(
            self.stage,
            self.declarations.iter().copied(),
            self.views,
            Vec::new(),
            &mut bounds,
            if mode == PixelBufferArena::Paged {
                capture_buffers::Paging::Required
            } else {
                capture_buffers::Paging::Disabled
            },
        )?;
        arena.gather(encoder);
        let bounds = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D packed resident buffer SRV ranges"),
                contents: bytemuck::cast_slice(&bounds),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(Some(ResidentBindings::Packed {
            arena,
            bounds,
            bindings: self.packed,
        }))
    }

    fn direct_cost(self, limits: &wgpu::Limits) -> Option<u32> {
        (self.declarations.is_empty()
            || self.direct[1] < limits.max_bindings_per_bind_group
                && !capture_buffers::requires_individual_paging(
                    self.declarations.iter().copied(),
                    self.views,
                    limits,
                ))
        .then_some(self.declarations.len() as u32)
    }

    fn costs(self, limits: &wgpu::Limits) -> [Option<u32>; 3] {
        if self.declarations.is_empty() {
            return [Some(0), None, None];
        }
        let packed = self
            .packed
            .into_iter()
            .all(|binding| binding < limits.max_bindings_per_bind_group);
        [
            self.direct_cost(limits),
            (packed
                && !capture_buffers::requires_paging(
                    self.declarations.iter().copied(),
                    self.views,
                    limits,
                ))
            .then_some(1),
            (packed
                && limits.max_texture_dimension_2d >= crate::shaders::dxbc::BUFFER_SRV_PAGE_EDGE)
                .then_some(0),
        ]
    }
}

pub(in crate::webgpu) enum ResidentBindings {
    Direct(BufferSrvs),
    Packed {
        arena: capture_buffers::Arena,
        bounds: wgpu::Buffer,
        bindings: [u32; 2],
    },
}

impl ResidentBindings {
    pub(in crate::webgpu) fn append<'a>(&'a self, entries: &mut Vec<wgpu::BindGroupEntry<'a>>) {
        match self {
            Self::Direct(buffers) => entries.extend(buffers.entries()),
            Self::Packed {
                arena,
                bounds,
                bindings,
            } => entries.extend([
                wgpu::BindGroupEntry {
                    binding: bindings[0],
                    ..arena.entry()
                },
                wgpu::BindGroupEntry {
                    binding: bindings[1],
                    resource: bounds.as_entire_binding(),
                },
            ]),
        }
    }
}

#[derive(Default)]
pub(in crate::webgpu) struct PreparedResidentStages {
    bindings: [Option<(crate::shaders::dxbc::PixelBufferArena, ResidentBindings)>; 4],
}

impl PreparedResidentStages {
    // This projection belongs to one draw and its command encoder. Stream output and
    // rasterization can consume the same inputs without scheduling a second gather.
    pub(in crate::webgpu) fn prepare(
        &mut self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        stages: [ResidentStage<'_>; 4],
        modes: [crate::shaders::dxbc::PixelBufferArena; 4],
    ) -> Result<()> {
        for ((existing, stage), mode) in self.bindings.iter_mut().zip(stages).zip(modes) {
            if existing
                .as_ref()
                .is_some_and(|(prepared, _)| *prepared == mode)
            {
                continue;
            }
            *existing = stage
                .prepare(renderer, encoder, mode)?
                .map(|bindings| (mode, bindings));
        }
        Ok(())
    }

    pub(in crate::webgpu) fn append<'a>(&'a self, entries: &mut Vec<wgpu::BindGroupEntry<'a>>) {
        for (_, stage) in self.bindings.iter().flatten() {
            stage.append(entries);
        }
    }
}

pub(in crate::webgpu) fn plan_resident<T>(
    limits: &wgpu::Limits,
    stages: [ResidentStage<'_>; 4],
    mut fit: impl FnMut([crate::shaders::dxbc::PixelBufferArena; 4], [u32; 4], u32) -> Result<T>,
) -> Result<T> {
    use crate::shaders::dxbc::PixelBufferArena::{Direct, Linear, Paged};
    let uniforms = stages
        .iter()
        .filter(|stage| !stage.declarations.is_empty())
        .count() as u32;
    if uniforms != 0 && BOUNDS_BYTES > limits.max_uniform_buffer_binding_size {
        return Err(RenderError::Unsupported);
    }
    if let [Some(vs), Some(hs), Some(ds), Some(gs)] = stages.map(|stage| stage.direct_cost(limits))
        && let Ok(plan) = fit([Direct; 4], [vs, hs, ds, gs], uniforms)
    {
        return Ok(plan);
    }
    let costs = stages.map(|stage| stage.costs(limits));
    let modes = [Direct, Linear, Paged];
    let mut best = None;
    // Each stage has three possible representations. Keep the cheapest valid combination.
    for layout in 1..81 {
        let indices = std::array::from_fn(|stage| layout / 3_usize.pow(stage as u32) % 3);
        let [Some(vs), Some(hs), Some(ds), Some(gs)] =
            std::array::from_fn(|stage| costs[stage][indices[stage]])
        else {
            continue;
        };
        let score = indices.into_iter().map(|mode| [0, 1, 4][mode]).sum::<u32>();
        if best
            .as_ref()
            .is_some_and(|(previous, _)| *previous <= score)
        {
            continue;
        }
        if let Ok(plan) = fit(indices.map(|mode| modes[mode]), [vs, hs, ds, gs], uniforms) {
            best = Some((score, plan));
        }
    }
    best.map(|(_, plan)| plan).ok_or(RenderError::Unsupported)
}
