use super::{
    Renderer, Result,
    modern::{textures as sampled, uniforms},
    predication::Arguments,
};
use crate::{
    graphics::{
        RenderError,
        modern::{
            BufferMemory, Dispatch, DispatchGroups, Draw, Predicate, StorageView, TextureBindings,
        },
        tiled::{TILE_BYTES, TileAccesses},
    },
    shaders::dxbc::{
        CAPTURE_SRV_ARENA_BINDING, COHERENT_GROUPS_BINDING, COMPUTE_BOUNDS_COUNT,
        COMPUTE_UAV_ARENA_BASE, ComputeShader, ComputeStorageLayout, PackedUavs, ResourceStage,
        STORAGE_BOUNDS_BINDING, STORAGE_COUNTERS_BINDING, SampledResources, StorageAccess,
        StorageUse,
    },
};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

pub(super) mod capture_buffers;
mod ranges;
pub(super) mod stage_buffers;
pub(super) mod stage_writes;
mod statistics;
pub(super) mod typed;
pub(super) mod uav_arena;

const BOUNDS_COUNT: usize = COMPUTE_BOUNDS_COUNT;
const BOUNDS_BYTES: u64 = BOUNDS_COUNT as u64 * 16;
const COUNTER_SLOTS: usize = crate::shaders::dxbc::UAV_SLOTS;
const ORDERED_RANGES_PER_SUBMISSION: u32 = 4;
use ranges::{COHERENT_ARGS_BYTES, CoherentGroups, ORDERED_PASSES_PER_COMMAND};
pub(super) const COUNTER_BYTES: u64 = COUNTER_SLOTS as u64 * 4;

type PipelineKey = (
    *const ComputeShader,
    typed::Layout,
    sampled::SamplerSettings,
    sampled::atlas::Mode,
    bool,
    Option<PackedUavs>,
);

#[derive(Default)]
pub(super) struct State {
    atomic_transfers: typed::AtomicTransferCache,
    raw_atomic_transfers: typed::RawAtomicTransferCache,
    pipelines: HashMap<PipelineKey, Compiled>,
    zero_uniform: Option<wgpu::Buffer>,
    padded: Vec<PaddedUniform>,
    null_storage: HashMap<u32, wgpu::Buffer>,
    counter_scratch: Option<wgpu::Buffer>,
    writable_scratch: Vec<Option<wgpu::Buffer>>,
    buffer_srvs: [Option<wgpu::Buffer>; 6],
    paged_buffer_srvs: [Option<capture_buffers::Paged>; 6],
    commands: Vec<Command>,
    extra_ordered_passes: u32,
    statistics: Option<wgpu::ComputePipeline>,
    ranges: Option<wgpu::ComputePipeline>,
}

pub(super) struct Command {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    groups: Workgroups,
    coherent_groups: Option<CoherentGroups>,
    counters: Option<CounterCopies>,
    buffer_srvs: Option<capture_buffers::Arena>,
    writable: Option<uav_arena::Arena>,
    sampled: Option<Rc<sampled::Bindings>>,
    typed: Option<Rc<typed::Bindings>>,
    statistics: Option<statistics::Command>,
}

// All counter UAVs share one shader binding while retaining independent view storage.
pub(super) struct CounterCopies {
    scratch: wgpu::Buffer,
    views: [Option<(wgpu::Buffer, u64)>; COUNTER_SLOTS],
    unmapped: u64,
}

impl CounterCopies {
    pub(super) fn transfer(&self, encoder: &mut wgpu::CommandEncoder, to_scratch: bool) {
        if to_scratch {
            let mut remaining = self.unmapped;
            while remaining != 0 {
                let offset = u64::from(remaining.trailing_zeros()) * 4;
                encoder.clear_buffer(&self.scratch, offset, Some(4));
                remaining &= remaining - 1;
            }
        }
        for (slot, view) in self.views.iter().enumerate() {
            if let Some((view, at)) = view {
                let offset = slot as u64 * 4;
                if to_scratch {
                    encoder.copy_buffer_to_buffer(view, *at, &self.scratch, offset, 4);
                } else {
                    encoder.copy_buffer_to_buffer(&self.scratch, offset, view, *at, 4);
                }
            }
        }
    }
}

fn counter_word(counter: &BufferMemory) -> Result<Option<(BufferMemory, u32)>> {
    let (source, at) = counter.view_source().unwrap_or((counter, 0));
    if counter.size() != 4 || !at.is_multiple_of(4) {
        return Err(RenderError::InvalidCall);
    }
    // Counters are aligned words. Only explicit resources can place one in
    // paged memory, where queue updates select a single page unconditionally.
    if let Some(tiles) = source.tiled_resource() {
        let TileAccesses::Single(page) = tiles.accesses(at / TILE_BYTES) else {
            return Err(RenderError::Unsupported);
        };
        return Ok(page.map(|page| (page, at % TILE_BYTES)));
    }
    Ok(Some((source.clone(), at)))
}

enum Workgroups {
    Direct([u32; 3]),
    Indirect { buffer: wgpu::Buffer, offset: u64 },
}

struct Compiled {
    owner: Weak<ComputeShader>,
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    sampled: Option<wgpu::BindGroupLayout>,
    typed: Option<wgpu::BindGroupLayout>,
    last_typed: Option<Rc<typed::Bindings>>,
    last: Option<Bindings>,
}

#[derive(Clone, PartialEq, Eq)]
struct BoundBuffer {
    binding: u32,
    buffer: wgpu::Buffer,
    offset: u64,
    size: u64,
}

struct Bindings {
    buffers: Vec<BoundBuffer>,
    arena: Option<wgpu::TextureView>,
    bounds: [[u32; 4]; BOUNDS_COUNT],
    group: wgpu::BindGroup,
}

struct PaddedUniform {
    memory: u64,
    revision: u64,
    size: u64,
    buffer: wgpu::Buffer,
}

struct ComputeBindingPlan {
    coherent_groups: bool,
    packed_srvs: bool,
    paged_srvs: bool,
    physical_storage_count: u32,
    writable: Option<uav_arena::WritablePlan>,
    packed_constants: u32,
    spilled: u32,
}

impl Renderer {
    pub(super) fn run_compute(&mut self, dispatch: &Dispatch<'_>) -> Result<()> {
        self.live()?;
        if matches!(dispatch.groups, DispatchGroups::Direct(groups) if groups.contains(&0)) {
            return Ok(());
        }
        validate(dispatch, &self.limits)?;
        if let DispatchGroups::Indirect { buffer, offset } = dispatch.groups
            && buffer.tiled_resource().is_some()
        {
            let arguments = self.gather_tiled_buffer(buffer, offset, 12)?;
            return self.run_compute(&Dispatch {
                groups: DispatchGroups::Indirect {
                    buffer: &arguments,
                    offset: 0,
                },
                ..*dispatch
            });
        }
        if self.compute.commands.is_empty()
            || dispatch.shader.storage_textures().iter().any(|binding| {
                dispatch
                    .storage_textures
                    .get(binding.slot as usize)
                    .and_then(Option::as_ref)
                    .and_then(|view| view.images.first())
                    .is_some_and(|image| image.tiled_resource().is_some())
            })
            || self.compute.commands.len() >= 16_384
            || u64::from(self.compute.extra_ordered_passes) >= ORDERED_PASSES_PER_COMMAND
        {
            self.flush()?;
        }

        let command = self.prepare_compute([0; 2], dispatch)?;
        self.compute
            .commands
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.compute.extra_ordered_passes += command.passes() - 1;
        if let Some(writable) = &command.writable {
            writable.mark_sparse_written(self);
        }
        if let Some(typed) = &command.typed {
            typed.resources.publish_sparse_pages(self);
        }
        self.compute.commands.push(command);
        for &storage in dispatch.shader.storage_buffers() {
            if storage.access == StorageAccess::ReadWrite
                && let Some(view) = storage_view(dispatch, storage)
            {
                if view.buffer.tiled_resource().is_some() {
                    continue;
                }
                if view.buffer.tracks_indirect_words()
                    && view.typed_format.is_none()
                    && dispatch.predicate.is_none()
                    && let DispatchGroups::Direct(groups) = dispatch.groups
                    && let Some(words) = dispatch.shader.indirect_writes(
                        storage.slot,
                        groups,
                        view.offset,
                        view.size,
                    )
                {
                    self.mark_buffer_words_written(&view.buffer, words);
                } else {
                    self.mark_buffer_memory_written(&view.buffer);
                }
            }
        }
        for binding in dispatch.shader.storage_textures() {
            if binding.write
                && let Some(view) = dispatch
                    .storage_textures
                    .get(binding.slot as usize)
                    .copied()
                    .flatten()
            {
                for image in view.images {
                    if image.tiled_resource().is_some() {
                        image.mark_gpu_write();
                    } else {
                        self.mark(image);
                    }
                }
            }
        }
        for (_, counter) in active_counters(dispatch) {
            if let Some(counter) = counter {
                self.mark_counter_written(counter);
            }
        }
        for counter in dispatch.pipeline_statistics {
            self.mark_buffer_memory_written(counter);
        }
        Ok(())
    }

    /// Bind the two internal register streams and the vertex stage's guest
    /// resources. All capture routes share the graphics UAV table.
    pub(super) fn prepare_vertex_capture(
        &mut self,
        draw: &Draw<'_>,
        shader: &Rc<ComputeShader>,
        constants: &[Option<BufferMemory>],
        streams: [(&BufferMemory, u32); 2],
        groups: [u32; 3],
        predicate: Option<&Predicate>,
    ) -> Result<Command> {
        let [input, output] = streams.map(|(buffer, size)| {
            [Some(StorageView {
                counter: None,
                components: Default::default(),
                typed_format: None,
                size,
                buffer: buffer.clone(),
                offset: 0,
            })]
        });
        let storage = shader.storage_buffers();
        let shader_resources = capture_views(storage[0], draw.buffer_srvs[0], &input);
        let uavs = if shader.buffer_uavs().next().is_some() {
            draw.pixel_uavs
        } else {
            &[]
        };
        let unordered_access = capture_views(storage[1], uavs, &output);
        let storage_textures = if shader.storage_textures().is_empty() {
            Vec::new()
        } else {
            draw.pixel_storage_textures
                .iter()
                .map(|view| view.as_ref().map(|view| view.as_storage_texture()))
                .collect()
        };
        self.prepare_compute(
            sampled::raster_samples(draw),
            &Dispatch {
                pipeline_statistics: &[],
                textures: draw.textures[0],
                samplers: draw.samplers[0],
                predicate,
                shader,
                groups: DispatchGroups::Direct(groups),
                constants,
                shader_resources: &shader_resources,
                unordered_access: &unordered_access,
                storage_textures: &storage_textures,
            },
        )
    }

    pub(super) fn prepare_compute(
        &mut self,
        raster_samples: [u32; 2],
        dispatch: &Dispatch<'_>,
    ) -> Result<Command> {
        if dispatch.shader.needs_texture_fences() && !self.read_write_storage_textures {
            return Err(RenderError::Unsupported);
        }
        let shader = dispatch.shader;
        let initial = typed::Inputs::new(self, dispatch).and_then(|typed| {
            compute_binding_plan(self, dispatch, &typed).map(|plan| (typed, plan))
        });
        // Wide banks can fit a staging copy that still costs more than a native route.
        let prefer_direct = initial.as_ref().is_ok_and(|(typed, plan)| {
            typed.large_atomic_staging()
                || typed.atomic_buffer_count() > 1 && plan.writable.is_some()
        });
        let needs_alternative = prefer_direct
            || matches!(initial, Err(RenderError::Unsupported))
                && !shader.storage_textures().is_empty();
        let (typed, plan) = if needs_alternative {
            let ordered_allowed = shader
                .ordered_workgroup_storage_bytes()
                .is_some_and(|bytes| bytes <= self.limits.max_compute_workgroup_storage_size);
            let alternative = typed::Inputs::new_fallback(self, dispatch, |inputs| {
                if inputs.uses_ordered_atomics() && !ordered_allowed {
                    return None;
                }
                let plan = compute_binding_plan(self, dispatch, inputs).ok()?;
                if prefer_direct && (plan.writable.is_some() || inputs.large_atomic_staging()) {
                    return None;
                }
                Some(
                    plan.writable
                        .as_ref()
                        .map_or(0, uav_arena::WritablePlan::transfer_bytes),
                )
            });
            match alternative {
                Ok(typed) => {
                    let plan = compute_binding_plan(self, dispatch, &typed)?;
                    (typed, plan)
                }
                Err(RenderError::Unsupported) if prefer_direct => initial?,
                Err(error) => return Err(error),
            }
        } else {
            initial?
        };
        let ComputeBindingPlan {
            coherent_groups,
            packed_srvs,
            paged_srvs,
            physical_storage_count,
            writable,
            packed_constants,
            spilled,
        } = plan;
        let groups = if let Some(predicate) = dispatch.predicate {
            let guarded = match dispatch.groups {
                DispatchGroups::Direct(groups) => {
                    self.guard_arguments(predicate, Arguments::Direct(&groups))?
                }
                DispatchGroups::Indirect { buffer, offset } => {
                    let buffer = self.realize_buffer_memory(buffer)?;
                    self.guard_arguments(
                        predicate,
                        Arguments::Indirect {
                            buffer: &buffer,
                            offset: u64::from(offset),
                            count: 3,
                        },
                    )?
                }
            };
            Workgroups::Indirect {
                buffer: guarded,
                offset: 0,
            }
        } else {
            self.compute_workgroups(dispatch, coherent_groups)?
        };
        let coherent_groups = coherent_groups.then(|| {
            let known_grid = match dispatch.groups {
                DispatchGroups::Direct(dimensions) => Some(dimensions),
                DispatchGroups::Indirect { .. } => None,
            };
            CoherentGroups::new(self, &groups, known_grid, shader.workgroup_size())
        });
        let mut buffers =
            Vec::with_capacity(shader.constant_buffers().len() + physical_storage_count as usize);
        let mut arena_constants = Vec::new();
        for constant in shader.constant_buffers() {
            let size = u64::from(constant.registers) * 16;
            let memory = dispatch
                .constants
                .get(constant.slot as usize)
                .and_then(Option::as_ref);
            if packed_constants & (1 << constant.slot) != 0 {
                let buffer = self.compute_uniform(memory, size)?;
                arena_constants.push((buffer, size));
                continue;
            }
            let (buffer, offset) = self.compute_uniform_binding(memory, size)?;
            buffers.push(BoundBuffer {
                binding: constant.slot,
                buffer,
                offset,
                size,
            });
        }
        if let Some(coherent) = &coherent_groups {
            buffers.push(BoundBuffer {
                binding: COHERENT_GROUPS_BINDING,
                buffer: coherent.arguments.clone(),
                offset: 0,
                size: COHERENT_ARGS_BYTES,
            });
        }
        let mut bounds = [[0; 4]; BOUNDS_COUNT];
        for storage in shader.physical_storage(packed_srvs, writable.is_some()) {
            let view = storage_view(dispatch, storage);
            let (buffer, offset, size) = if let Some(view) = view {
                let (offset, size, range) = storage_range(view, storage.access, &self.limits)?;
                bounds[storage.bounds_index() as usize] = range;
                (self.realize_buffer_memory(&view.buffer)?, offset, size)
            } else {
                let buffer = self
                    .compute
                    .null_storage
                    .entry(storage.binding())
                    .or_insert_with(|| {
                        self.device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Direct3D unbound compute buffer"),
                            size: 4,
                            usage: wgpu::BufferUsages::STORAGE,
                            mapped_at_creation: false,
                        })
                    });
                (buffer.clone(), 0, 4)
            };
            buffers.push(BoundBuffer {
                binding: storage.binding(),
                buffer,
                offset,
                size,
            });
        }
        let buffer_srvs = if packed_srvs || packed_constants != 0 {
            let arena = self.compute_buffer_arena(
                ResourceStage::Compute,
                shader.buffer_srvs().filter(|_| packed_srvs),
                dispatch.shader_resources,
                arena_constants,
                &mut bounds,
                if paged_srvs {
                    capture_buffers::Paging::Required
                } else {
                    capture_buffers::Paging::WhenNeeded
                },
            )?;
            buffers.extend(arena.binding());
            Some(arena)
        } else {
            None
        };
        let packed_uavs = writable.as_ref().map(|plan| plan.layout);
        let writable = writable
            .as_ref()
            .map(|plan| {
                plan.bind(
                    self,
                    uav_arena::Owner::Compute,
                    dispatch.unordered_access,
                    &mut bounds,
                )
            })
            .transpose()?;
        if let Some(writable) = &writable {
            buffers.extend(
                writable
                    .banks()
                    .iter()
                    .enumerate()
                    .map(|(index, (buffer, size))| BoundBuffer {
                        binding: COMPUTE_UAV_ARENA_BASE + index as u32,
                        buffer: buffer.clone(),
                        offset: 0,
                        size: *size,
                    }),
            );
        }
        let counters = self.prepare_counters(dispatch)?;
        if let Some(counters) = &counters {
            buffers.push(BoundBuffer {
                binding: STORAGE_COUNTERS_BINDING,
                buffer: counters.scratch.clone(),
                offset: 0,
                size: COUNTER_BYTES,
            });
        }
        for image in typed.images() {
            self.realize(image, false)?;
        }
        let arena_texture = buffer_srvs
            .as_ref()
            .and_then(capture_buffers::Arena::texture);
        let paged = arena_texture.is_some();
        let left = capture_buffers::sampled_limits(&self.limits, paged);
        let bindings = TextureBindings {
            textures: dispatch.textures,
            samplers: dispatch.samplers,
        };
        let atlas = sampled::atlas::stage_mode(
            shader.textures(),
            shader.sample_pairs(),
            bindings,
            &left,
            self.features,
        )
        .with_tiled_buffers(
            paged
                && capture_buffers::has_tiled_reads(
                    shader.buffer_srvs(),
                    dispatch.shader_resources,
                ),
        );
        let sampler_biases = sampled::SamplerSettings::compute_atlas(
            shader,
            TextureBindings {
                textures: dispatch.textures,
                samplers: dispatch.samplers,
            },
            atlas.enabled(),
        );
        let key = (
            Rc::as_ptr(shader),
            typed.layout(),
            sampler_biases,
            atlas,
            paged,
            packed_uavs,
        );
        let compiled = self.compute.pipeline(
            &self.device,
            shader,
            &key,
            spilled,
            packed_srvs,
            packed_constants,
        )?;
        let group = if let Some(last) = &compiled.last
            && last.arena.as_ref() == arena_texture
            && last.buffers == buffers
            && last.bounds == bounds
        {
            last.group.clone()
        } else {
            let mut entries: Vec<_> = buffers
                .iter()
                .map(|buffer| wgpu::BindGroupEntry {
                    binding: buffer.binding,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &buffer.buffer,
                        offset: buffer.offset,
                        size: NonZeroU64::new(buffer.size),
                    }),
                })
                .collect();
            if let Some(view) = arena_texture {
                entries.push(wgpu::BindGroupEntry {
                    binding: CAPTURE_SRV_ARENA_BINDING,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            let addresses;
            if !shader.storage_buffers().is_empty() {
                addresses = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Direct3D compute buffer view ranges"),
                        contents: bytemuck::cast_slice(&bounds),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                entries.push(wgpu::BindGroupEntry {
                    binding: STORAGE_BOUNDS_BINDING,
                    resource: addresses.as_entire_binding(),
                });
            }
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D compute resources"),
                layout: &compiled.layout,
                entries: &entries,
            });
            compiled.last = Some(Bindings {
                buffers,
                arena: arena_texture.cloned(),
                bounds,
                group: group.clone(),
            });
            group
        };
        let pipeline = compiled.pipeline.clone();
        let sampled_layout = compiled.sampled.clone();
        let typed_layout = compiled.typed.clone();
        let mut image_group = compiled
            .last_typed
            .clone()
            .filter(|cached| typed.matches(cached));
        if let Some(layout) = typed_layout
            && image_group.is_none()
        {
            let group = Rc::new(typed.bind(self, &layout, shader)?);
            self.compute.cache_typed_bindings(&key, &group);
            image_group = Some(group);
        }
        let sampled = sampled_layout
            .map(|layout| {
                self.compute_shader_resources_atlas(dispatch, &layout, raster_samples, atlas)
            })
            .transpose()?;
        let statistics = statistics::Command::prepare(
            self,
            &groups,
            shader.workgroup_size().into_iter().product(),
            dispatch.pipeline_statistics,
        )?;
        Ok(Command {
            pipeline,
            group,
            groups,
            coherent_groups,
            counters,
            buffer_srvs,
            writable,
            sampled,
            typed: image_group,
            statistics,
        })
    }

    fn prepare_counters(&mut self, dispatch: &Dispatch<'_>) -> Result<Option<CounterCopies>> {
        let counters = active_counters(dispatch);
        if counters.clone().next().is_none() {
            return Ok(None);
        }
        self.prepare_counter_copies(counters).map(Some)
    }

    pub(super) fn prepare_counter_copies<'a>(
        &mut self,
        counters: impl Iterator<Item = (usize, Option<&'a BufferMemory>)>,
    ) -> Result<CounterCopies> {
        let scratch = self.counter_scratch();
        self.prepare_counter_copies_in(counters, scratch)
    }

    pub(super) fn prepare_counter_copies_in<'a>(
        &mut self,
        counters: impl Iterator<Item = (usize, Option<&'a BufferMemory>)>,
        scratch: wgpu::Buffer,
    ) -> Result<CounterCopies> {
        let mut views = std::array::from_fn(|_| None);
        let mut unmapped = 0;
        for (slot, counters) in counters {
            if let Some(counter) = counters {
                if let Some((source, at)) = counter_word(counter)? {
                    views[slot] = Some((self.realize_buffer_memory(&source)?, u64::from(at)));
                } else {
                    unmapped |= 1u64 << slot;
                }
            }
        }
        Ok(CounterCopies {
            scratch,
            views,
            unmapped,
        })
    }

    pub(super) fn mark_counter_written(&mut self, counter: &BufferMemory) {
        if let Ok(Some((source, _))) = counter_word(counter) {
            self.mark_buffer_memory_written(&source);
        }
    }

    pub(super) fn counter_scratch(&mut self) -> wgpu::Buffer {
        self.compute
            .counter_scratch
            .get_or_insert_with(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D hidden UAV counter scratch"),
                    size: COUNTER_BYTES,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .clone()
    }

    fn compute_workgroups(
        &mut self,
        dispatch: &Dispatch<'_>,
        coherent_groups: bool,
    ) -> Result<Workgroups> {
        Ok(match dispatch.groups {
            DispatchGroups::Direct(groups) => Workgroups::Direct(groups),
            DispatchGroups::Indirect { buffer, offset } => {
                if coherent_groups {
                    let mut dimensions = [0; 3];
                    if buffer.read_known_words(offset, &mut dimensions) {
                        if dimensions.into_iter().any(|count| count > 65_535) {
                            return Ok(Workgroups::Direct([0; 3]));
                        }
                        return Ok(Workgroups::Direct(dimensions));
                    }
                }
                let aliased = dispatch.shader.storage_buffers().iter().any(|&storage| {
                    storage.access == StorageAccess::ReadWrite
                        && storage_view(dispatch, storage)
                            .is_some_and(|view| view.buffer.id() == buffer.id())
                });
                let source = self.realize_buffer_memory(buffer)?;
                if aliased {
                    self.flush()?;
                    let copy = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D indirect dispatch arguments"),
                        size: 12,
                        usage: wgpu::BufferUsages::INDIRECT
                            | wgpu::BufferUsages::COPY_DST
                            | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    });
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    encoder.copy_buffer_to_buffer(&source, u64::from(offset), &copy, 0, 12);
                    self.queue.submit([encoder.finish()]);
                    Workgroups::Indirect {
                        buffer: copy,
                        offset: 0,
                    }
                } else {
                    Workgroups::Indirect {
                        buffer: source,
                        offset: u64::from(offset),
                    }
                }
            }
        })
    }

    pub(super) fn release_compute_bindings(&mut self, shader: &Rc<ComputeShader>) {
        let owner = Rc::as_ptr(shader);
        for (key, compiled) in &mut self.compute.pipelines {
            if key.0 == owner {
                compiled.last = None;
            }
        }
    }

    pub(super) fn flush_compute(&mut self) {
        if self.compute.commands.is_empty() {
            return;
        }
        let submit = |encoder: &mut wgpu::CommandEncoder| {
            let next = self.device.create_command_encoder(&Default::default());
            self.queue
                .submit([std::mem::replace(encoder, next).finish()]);
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut queued = self.compute.commands.iter().peekable();
        let mut pending = false;
        while let Some(command) = queued.peek() {
            if command.needs_separate_passes() {
                let command = queued.next().unwrap();
                if command.passes() > ORDERED_RANGES_PER_SUBMISSION {
                    if pending {
                        submit(&mut encoder);
                    }
                    command.encode_ranges(&mut encoder, submit);
                    submit(&mut encoder);
                    pending = false;
                } else {
                    command.encode(&mut encoder);
                    pending = true;
                }
                continue;
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Direct3D compute dispatches"),
                timestamp_writes: None,
            });
            let mut pipeline = None;
            let mut group = None;
            let mut resources = None;
            let mut typed_group = None;
            while let Some(command) = queued.next_if(|command| !command.needs_separate_passes()) {
                if pipeline != Some(&command.pipeline) {
                    pass.set_pipeline(&command.pipeline);
                    pipeline = Some(&command.pipeline);
                    group = None;
                    resources = None;
                    typed_group = None;
                }
                if group != Some(&command.group) {
                    command.bind_arguments(&mut pass, 0);
                    group = Some(&command.group);
                }
                if let Some(sampled) = &command.sampled
                    && resources != Some(&sampled.group)
                {
                    pass.set_bind_group(
                        crate::graphics::modern::SAMPLED_RESOURCE_GROUP,
                        &sampled.group,
                        &[],
                    );
                    resources = Some(&sampled.group);
                }
                if let Some(typed) = &command.typed
                    && typed_group != Some(&typed.group)
                {
                    pass.set_bind_group(
                        crate::shaders::dxbc::STORAGE_TEXTURE_GROUP,
                        &typed.group,
                        &[],
                    );
                    typed_group = Some(&typed.group);
                }
                command.dispatch(&mut pass, 0);
            }
            pending = true;
        }
        if pending {
            self.queue.submit([encoder.finish()]);
        }
        self.compute.commands.clear();
        self.compute.extra_ordered_passes = 0;
    }

    pub(super) fn direct_uniform_range<'a>(
        &self,
        memory: &'a BufferMemory,
        size: u64,
    ) -> Option<(&'a BufferMemory, u32)> {
        let (source, offset) = memory.view_source()?;
        (u64::from(memory.size()) >= size
            && source.tiled_resource().is_none()
            && offset.is_multiple_of(
                self.limits
                    .min_uniform_buffer_offset_alignment
                    .max(self.limits.min_storage_buffer_offset_alignment),
            ))
        .then_some((source, offset))
    }

    pub(super) fn compute_uniform_binding(
        &mut self,
        memory: Option<&BufferMemory>,
        size: u64,
    ) -> Result<(wgpu::Buffer, u64)> {
        if let Some((source, offset)) =
            memory.and_then(|memory| self.direct_uniform_range(memory, size))
        {
            return Ok((self.realize_buffer_memory(source)?, u64::from(offset)));
        }
        Ok((self.compute_uniform(memory, size)?, 0))
    }

    pub(super) fn compute_uniform(
        &mut self,
        memory: Option<&BufferMemory>,
        size: u64,
    ) -> Result<wgpu::Buffer> {
        let Some(memory) = memory.filter(|memory| memory.size() != 0) else {
            if self
                .compute
                .zero_uniform
                .as_ref()
                .is_none_or(|buffer| buffer.size() < size)
            {
                self.compute.zero_uniform =
                    Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D unbound compute uniform"),
                        size,
                        usage: wgpu::BufferUsages::UNIFORM
                            | wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    }));
            }
            return Ok(self.compute.zero_uniform.as_ref().unwrap().clone());
        };
        let (source, offset) = memory.view_source().unwrap_or((memory, 0));
        // Mapping changes and writes through other aliases do not advance a
        // virtual buffer's revision. Gather only the declared uniform range.
        if source.tiled_resource().is_some() {
            let size = u32::try_from(size).map_err(|_| RenderError::Unsupported)?;
            let snapshot = BufferMemory::zeroed(size);
            self.copy_buffer_memory(source, offset, &snapshot, 0, memory.size().min(size), None)?;
            return self.realize_buffer_memory(&snapshot);
        }
        if u64::from(memory.size()) >= size && memory.view_source().is_none() {
            return self.realize_buffer_memory(memory);
        }
        if let Some(padded) = self.compute.padded.iter().find(|item| {
            item.memory == memory.id() && item.revision == memory.revision() && item.size == size
        }) {
            return Ok(padded.buffer.clone());
        }
        let source = self.realize_buffer_memory(source)?;
        self.flush()?;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D padded compute uniform"),
            size,
            usage: wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(
            &source,
            u64::from(offset),
            &buffer,
            0,
            u64::from(memory.size()).min(size),
        );
        self.queue.submit([encoder.finish()]);
        if self.compute.padded.len() >= 16 {
            self.compute.padded.clear();
        }
        self.compute.padded.push(PaddedUniform {
            memory: memory.id(),
            revision: memory.revision(),
            size,
            buffer: buffer.clone(),
        });
        Ok(buffer)
    }
}

impl Command {
    fn needs_separate_passes(&self) -> bool {
        self.counters.is_some()
            || self.writable.is_some()
            || self
                .coherent_groups
                .as_ref()
                .is_some_and(|groups| groups.needs_prepare() || groups.passes > 1)
            || self.statistics.is_some()
            || self.buffer_srvs.is_some()
            || self
                .typed
                .as_ref()
                .is_some_and(|typed| typed.resources.transfers())
    }

    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        self.encode_ranges(encoder, |_| {});
    }

    fn encode_ranges(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        mut submit: impl FnMut(&mut wgpu::CommandEncoder),
    ) {
        if let Some(groups) = &self.coherent_groups {
            groups.prepare(encoder);
        }
        if let Some(statistics) = &self.statistics {
            statistics.encode(encoder);
        }
        if let Some(srvs) = &self.buffer_srvs {
            srvs.gather(encoder);
        }
        if let Some(writable) = &self.writable {
            writable.copy(encoder, true);
        }
        if let Some(typed) = &self.typed {
            typed.resources.copy_in(encoder);
        }
        if let Some(counters) = &self.counters {
            counters.transfer(encoder, true);
        }
        for range in 0..self.passes() {
            if range != 0 && range.is_multiple_of(ORDERED_RANGES_PER_SUBMISSION) {
                submit(encoder);
            }
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            self.bind_arguments(&mut pass, range);
            if let Some(sampled) = &self.sampled {
                pass.set_bind_group(
                    crate::graphics::modern::SAMPLED_RESOURCE_GROUP,
                    &sampled.group,
                    &[],
                );
            }
            if let Some(typed) = &self.typed {
                pass.set_bind_group(
                    crate::shaders::dxbc::STORAGE_TEXTURE_GROUP,
                    &typed.group,
                    &[],
                );
            }
            self.dispatch(&mut pass, range);
        }
        if let Some(counters) = &self.counters {
            counters.transfer(encoder, false);
        }
        if let Some(writable) = &self.writable {
            writable.copy(encoder, false);
        }
        if let Some(typed) = &self.typed {
            typed.resources.copy_out(encoder);
        }
    }

    fn passes(&self) -> u32 {
        self.coherent_groups
            .as_ref()
            .map_or(1, |groups| groups.passes)
    }

    fn bind_arguments(&self, pass: &mut wgpu::ComputePass<'_>, range: u32) {
        if let Some(groups) = &self.coherent_groups {
            pass.set_bind_group(0, &self.group, &[range * groups.stride]);
        } else {
            pass.set_bind_group(0, &self.group, &[]);
        }
    }

    fn dispatch(&self, pass: &mut wgpu::ComputePass<'_>, range: u32) {
        if let Some(groups) = &self.coherent_groups {
            groups.dispatch(pass, range);
            return;
        }
        match &self.groups {
            Workgroups::Direct([x, y, z]) => pass.dispatch_workgroups(*x, *y, *z),
            Workgroups::Indirect { buffer, offset } => {
                pass.dispatch_workgroups_indirect(buffer, *offset)
            }
        }
    }
}

fn compute_binding_plan(
    renderer: &Renderer,
    dispatch: &Dispatch<'_>,
    typed: &typed::Inputs<'_>,
) -> Result<ComputeBindingPlan> {
    let shader = dispatch.shader;
    let limits = &renderer.limits;
    let coherent_groups = shader.needs_coherent_groups() || typed.uses_ordered_atomics();
    if coherent_groups && COHERENT_GROUPS_BINDING >= limits.max_bindings_per_bind_group {
        return Err(RenderError::Unsupported);
    }
    typed.validate_budget(renderer, 0, 0)?;
    let storage = shader.storage_buffers().len() as u32;
    let constants = shader
        .constant_buffers()
        .iter()
        .map(|cb| (cb.slot, u64::from(cb.registers) * 16));
    let uniforms = u32::from(storage != 0)
        + u32::from(shader.uses_texture_metadata())
        + u32::from(coherent_groups)
        + typed.uniform_count();
    let fixed_storage = u32::from(uses_counters(shader)) + typed.atomic_buffer_count();
    let buffer_srvs = shader.buffer_srv_count() as u32;
    let spill = uniforms::spill_bindings(limits, constants, uniforms)?;
    let max_storage = limits.max_storage_buffers_per_shader_stage;
    let individual_paging = capture_buffers::requires_individual_paging(
        shader.buffer_srvs(),
        dispatch.shader_resources,
        limits,
    );
    let packed_srvs = individual_paging
        || buffer_srvs > 1 && storage + fixed_storage + spill.bindings.count_ones() > max_storage;
    let paged_srvs = packed_srvs
        && (individual_paging
            || capture_buffers::requires_paging(
                shader.buffer_srvs(),
                dispatch.shader_resources,
                limits,
            ));
    let physical_storage_count = if packed_srvs {
        storage - buffer_srvs + u32::from(!paged_srvs)
    } else {
        storage
    };
    let separate_storage = physical_storage_count + fixed_storage + spill.bindings.count_ones();
    let (packed_constants, spilled) = if separate_storage > max_storage && spill.bindings != 0 {
        (spill.bindings, 0)
    } else {
        (0, spill.bindings)
    };
    let uavs = shader.buffer_uavs();
    let extra_storage =
        fixed_storage + spilled.count_ones() + u32::from(packed_constants != 0 && !packed_srvs);
    let needs_packing = physical_storage_count + extra_storage > max_storage
        || uav_arena::shared_storage(uavs.clone(), dispatch.unordered_access)
        || uavs.clone().any(|view| {
            view.binding() >= limits.max_bindings_per_bind_group
                || storage_view(dispatch, view).is_some_and(|storage| {
                    storage.buffer.tiled_resource().is_some()
                        || storage.buffer.shares_indirect_uavs()
                        || storage_range(storage, view.access, limits).is_err()
                })
        });
    let (physical_storage_count, writable) = if needs_packing {
        let count = uavs.clone().count() as u32;
        if count == 0 {
            return Err(RenderError::Unsupported);
        }
        let without_uavs = physical_storage_count - count;
        let available = max_storage
            .saturating_sub(extra_storage + without_uavs)
            .min(
                limits
                    .max_bindings_per_bind_group
                    .saturating_sub(COMPUTE_UAV_ARENA_BASE),
            );
        let plan =
            uav_arena::WritablePlan::prepare(uavs, dispatch.unordered_access, limits, available)?;
        (without_uavs + u32::from(plan.layout.count), Some(plan))
    } else {
        (physical_storage_count, None)
    };
    Ok(ComputeBindingPlan {
        coherent_groups,
        packed_srvs,
        paged_srvs,
        physical_storage_count,
        writable,
        packed_constants,
        spilled,
    })
}

impl State {
    pub(super) fn uses_image(&self, id: u64) -> bool {
        self.commands.iter().any(|command| {
            command
                .sampled
                .as_ref()
                .is_some_and(|binding| binding.images().any(|image| image == id))
                || command
                    .typed
                    .as_ref()
                    .is_some_and(|binding| binding.resources.uses_image(id))
        })
    }

    pub(super) fn prune_typed_images(&mut self, keep: impl Fn(u64) -> bool) {
        for pipeline in self.pipelines.values_mut() {
            if pipeline
                .last_typed
                .as_ref()
                .is_some_and(|binding| !binding.resources.images().all(&keep))
            {
                pipeline.last_typed = None;
            }
        }
    }

    fn cache_typed_bindings(&mut self, key: &PipelineKey, bindings: &Rc<typed::Bindings>) {
        const LAYERED_SCRATCH_CACHE_BYTES: u64 = 64 << 20;
        let bytes = bindings.resources.scratch_bytes();
        if bytes != 0
            && bytes
                + self
                    .pipelines
                    .values()
                    .filter_map(|pipeline| pipeline.last_typed.as_ref())
                    .map(|bound| bound.resources.scratch_bytes())
                    .sum::<u64>()
                > LAYERED_SCRATCH_CACHE_BYTES
        {
            for pipeline in self.pipelines.values_mut() {
                if pipeline
                    .last_typed
                    .as_ref()
                    .is_some_and(|bound| bound.resources.transfers())
                {
                    pipeline.last_typed = None;
                }
            }
        }
        if let Some(compiled) = self.pipelines.get_mut(key) {
            compiled.last_typed = Some(bindings.clone());
        }
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        shader: &Rc<ComputeShader>,
        key: &PipelineKey,
        spilled: u32,
        packed_srvs: bool,
        packed_constants: u32,
    ) -> Result<&mut Compiled> {
        let (_, storage_layout, biases, atlas, paged, packed_uavs) = key;
        if !self.pipelines.contains_key(key) {
            if self.pipelines.len() >= 64 {
                self.pipelines
                    .retain(|_, item| item.owner.strong_count() != 0);
                if self.pipelines.len() >= 64 {
                    self.pipelines.clear();
                }
            }
            self.pipelines
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
            let mut entries = Vec::new();
            for constant in shader.constant_buffers() {
                if packed_constants & (1 << constant.slot) != 0 {
                    continue;
                }
                entries.push(buffer_layout(
                    constant.slot,
                    if spilled & (1 << constant.slot) != 0 {
                        wgpu::BufferBindingType::Storage { read_only: true }
                    } else {
                        wgpu::BufferBindingType::Uniform
                    },
                    u64::from(constant.registers) * 16,
                ));
            }
            for storage in shader.physical_storage(packed_srvs, packed_uavs.is_some()) {
                entries.push(buffer_layout(
                    storage.binding(),
                    wgpu::BufferBindingType::Storage {
                        read_only: storage.access == StorageAccess::ReadOnly,
                    },
                    4,
                ));
            }
            if let Some(packed) = packed_uavs {
                for bank in 0..u32::from(packed.count) {
                    entries.push(buffer_layout(
                        COMPUTE_UAV_ARENA_BASE + bank,
                        wgpu::BufferBindingType::Storage { read_only: false },
                        4,
                    ));
                }
            }
            if packed_srvs || packed_constants != 0 {
                entries.push(if *paged {
                    capture_buffers::texture_layout(CAPTURE_SRV_ARENA_BINDING)
                } else {
                    buffer_layout(
                        CAPTURE_SRV_ARENA_BINDING,
                        wgpu::BufferBindingType::Storage { read_only: true },
                        4,
                    )
                });
            }
            if !shader.storage_buffers().is_empty() {
                entries.push(buffer_layout(
                    STORAGE_BOUNDS_BINDING,
                    wgpu::BufferBindingType::Uniform,
                    BOUNDS_BYTES,
                ));
            }
            if uses_counters(shader) {
                entries.push(buffer_layout(
                    STORAGE_COUNTERS_BINDING,
                    wgpu::BufferBindingType::Storage { read_only: false },
                    COUNTER_BYTES,
                ));
            }
            let ordered_atomics = storage_layout.uses_ordered_atomics();
            if shader.needs_coherent_groups() || ordered_atomics {
                entries.push(wgpu::BindGroupLayoutEntry {
                    binding: COHERENT_GROUPS_BINDING,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(COHERENT_ARGS_BYTES),
                    },
                    count: None,
                });
            }
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D compute resource layout"),
                entries: &entries,
            });
            let sampled = sampled::compute_layout_atlas(device, shader, *atlas);
            let typed = typed::layout(device, storage_layout, shader.storage_textures());
            let groups = [Some(&layout), typed.as_ref(), sampled.as_ref()];
            let group_count = if sampled.is_some() {
                3
            } else if typed.is_some() {
                2
            } else {
                1
            };
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Direct3D compute pipeline layout"),
                bind_group_layouts: &groups[..group_count],
                immediate_size: 0,
            });
            let formats = storage_layout
                .formats
                .map(|value| value.map(typed::Format::wgsl));
            let mut source =
                if packed_srvs || packed_constants != 0 || typed.is_some() || packed_uavs.is_some()
                {
                    shader
                        .source_with_storage(ComputeStorageLayout {
                            packed_srvs,
                            packed_constants,
                            paged: *paged,
                            ordered_atomics,
                            packed_uavs: packed_uavs.as_ref(),
                            formats: typed.as_ref().map(|_| &formats),
                            atomic_groups: &storage_layout.atomic_groups,
                        })
                        .into()
                } else {
                    std::borrow::Cow::Borrowed(shader.source())
                };
            if storage_layout.uses_packed_color_codec() {
                source = super::software::with_color_encoding(&source).into();
            }
            if spilled != 0 {
                source = uniforms::storage_source(&source, spilled).into();
            }
            let source = atlas.source(source, sampled::GROUP);
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Direct3D compute shader"),
                source: wgpu::ShaderSource::Wgsl(
                    biases.specialize(
                        source,
                        // Vertex capture and real compute shaders share the compute binding lane
                        // except captured VS retains its vertex shader reflection numbering.
                        shader
                            .samplers()
                            .first()
                            .map_or(ResourceStage::Compute, |s| s.stage),
                    ),
                ),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Direct3D compute pipeline"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("compute_main"),
                compilation_options: Default::default(),
                cache: None,
            });
            self.pipelines.insert(
                key.clone(),
                Compiled {
                    owner: Rc::downgrade(shader),
                    pipeline,
                    layout,
                    sampled,
                    typed,
                    last_typed: None,
                    last: None,
                },
            );
        }
        Ok(self.pipelines.get_mut(key).unwrap())
    }
}

pub(super) fn buffer_layout(
    binding: u32,
    ty: wgpu::BufferBindingType,
    size: u64,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(size),
        },
        count: None,
    }
}

fn capture_views<'a>(
    storage: StorageUse,
    views: &[Option<StorageView>],
    capture: &'a [Option<StorageView>; 1],
) -> std::borrow::Cow<'a, [Option<StorageView>]> {
    let slot = storage.slot as usize;
    if views.is_empty() && slot == 0 {
        return std::borrow::Cow::Borrowed(capture);
    }
    let mut bound = views.to_vec();
    if bound.len() <= slot {
        bound.resize(slot + 1, None);
    }
    bound[slot] = capture[0].clone();
    std::borrow::Cow::Owned(bound)
}

fn storage_view<'a>(dispatch: &'a Dispatch<'_>, storage: StorageUse) -> Option<&'a StorageView> {
    let slots = match storage.access {
        StorageAccess::ReadOnly => dispatch.shader_resources,
        StorageAccess::ReadWrite => dispatch.unordered_access,
    };
    slots.get(storage.slot as usize)?.as_ref()
}

fn uses_counters(shader: &ComputeShader) -> bool {
    shader
        .counters()
        .iter()
        .any(|counter| counter.increment.is_some())
}

fn active_counters<'a>(
    dispatch: &'a Dispatch<'_>,
) -> impl Iterator<Item = (usize, Option<&'a BufferMemory>)> + Clone {
    dispatch
        .shader
        .counters()
        .iter()
        .filter(|counter| counter.increment.is_some())
        .map(|counter| {
            let slot = counter.slot as usize;
            (
                slot,
                dispatch
                    .unordered_access
                    .get(slot)
                    .and_then(Option::as_ref)
                    .and_then(|view| view.counter.as_ref()),
            )
        })
}

fn validate(dispatch: &Dispatch<'_>, limits: &wgpu::Limits) -> Result<()> {
    let shader = dispatch.shader;
    let group_limits = [
        limits.max_compute_workgroup_size_x,
        limits.max_compute_workgroup_size_y,
        limits.max_compute_workgroup_size_z,
    ];
    let group = shader.workgroup_size();
    let storage_count = shader.storage_buffers().len() as u32;
    let counters = uses_counters(shader);
    if group
        .into_iter()
        .zip(group_limits)
        .any(|(size, limit)| size > limit)
        || group.into_iter().product::<u32>() > limits.max_compute_invocations_per_workgroup
        || shader.workgroup_storage_bytes() > limits.max_compute_workgroup_storage_size
        || matches!(dispatch.groups, DispatchGroups::Direct(groups)
            if groups.into_iter().any(|count| count > limits.max_compute_workgroups_per_dimension))
        || counters
            && (STORAGE_COUNTERS_BINDING >= limits.max_bindings_per_bind_group
                || COUNTER_BYTES > limits.max_storage_buffer_binding_size)
        || storage_count != 0
            && (BOUNDS_BYTES > limits.max_uniform_buffer_binding_size
                || STORAGE_BOUNDS_BINDING >= limits.max_bindings_per_bind_group)
    {
        return Err(RenderError::Unsupported);
    }
    sampled::validate_stage_layout_atlas(
        limits,
        SampledResources {
            textures: shader.textures(),
            samplers: shader.samplers(),
            pairs: shader.sample_pairs(),
            uses_texture_load: shader.uses_texture_load(),
        },
        0,
        sampled::needs_atlas(shader.textures(), limits),
    )?;
    if active_counters(dispatch).any(|(slot, counter)| {
        dispatch
            .unordered_access
            .get(slot)
            .is_some_and(Option::is_some)
            && counter.is_none_or(|buffer| buffer.size() != 4)
    }) {
        return Err(RenderError::InvalidCall);
    }
    if let DispatchGroups::Indirect { buffer, offset } = dispatch.groups
        && (!offset.is_multiple_of(4)
            || offset.checked_add(12).is_none_or(|end| end > buffer.size()))
    {
        return Err(RenderError::InvalidCall);
    }
    for constant in shader.constant_buffers() {
        if let Some(memory) = dispatch
            .constants
            .get(constant.slot as usize)
            .and_then(Option::as_ref)
            && !memory.size().is_multiple_of(16)
        {
            return Err(RenderError::InvalidCall);
        }
    }
    let mut accesses = Vec::new();
    for &storage in shader.storage_buffers() {
        let Some(view) = storage_view(dispatch, storage) else {
            continue;
        };
        let write = storage.access == StorageAccess::ReadWrite;
        if accesses
            .iter()
            .any(|&(id, writable)| id == view.buffer.id() && write != writable)
        {
            return Err(RenderError::InvalidCall);
        }
        storage_range_at_alignment(view, storage.access, 4)?;
        accesses.push((view.buffer.id(), write));
    }
    Ok(())
}

pub(super) fn storage_range(
    view: &StorageView,
    access: StorageAccess,
    limits: &wgpu::Limits,
) -> Result<(u64, u64, [u32; 4])> {
    let alignment = u64::from(limits.min_storage_buffer_offset_alignment);
    let (offset, size, bounds) = storage_range_at_alignment(view, access, alignment)?;
    if size > limits.max_storage_buffer_binding_size {
        return Err(RenderError::Unsupported);
    }
    Ok((offset, size, bounds))
}

pub(super) fn storage_range_at_alignment(
    view: &StorageView,
    access: StorageAccess,
    alignment: u64,
) -> Result<(u64, u64, [u32; 4])> {
    let texel = if let Some(format) = view.typed_format {
        let layout = format.buffer_view().ok_or(RenderError::InvalidCall)?;
        if access == StorageAccess::ReadWrite && !layout.writable() {
            return Err(RenderError::InvalidCall);
        }
        Some((format.bytes_per_pixel(), layout))
    } else {
        None
    };
    let stride = texel.map_or(4, |(stride, _)| stride);
    if view.size == 0
        || !view.offset.is_multiple_of(stride)
        || !view.size.is_multiple_of(stride)
        || view
            .offset
            .checked_add(view.size)
            .is_none_or(|end| end > view.buffer.size())
    {
        return Err(RenderError::InvalidCall);
    }
    let (offset, size) = aligned_storage_copy_range(view, alignment);
    let base = u64::from(view.offset) - offset;
    let mut bounds = if let Some((stride, layout)) = texel {
        // Typed bounds count bytes. The last word packs stride, byte start, scalar width and codec.
        [
            (base / 4) as u32,
            view.size,
            layout.lanes,
            layout.buffer_layout(stride) | ((base % 4) as u32) << 5,
        ]
    } else {
        [(base / 4) as u32, view.size / 4, 0, 0]
    };
    // Preserve the low 16 bits for the original typed view layout. Null
    // descriptors have zero bounds, so zero denotes identity channel routing.
    if access == StorageAccess::ReadOnly {
        let identity = crate::graphics::modern::ComponentMapping::default().bits();
        bounds[3] |= u32::from(view.components.bits() ^ identity) << 16;
    } else if let Some(layout) = view.buffer.feedback_layout() {
        bounds[2..].copy_from_slice(&layout);
    }
    Ok((offset, size, bounds))
}

pub(super) fn storage_copy_range(view: &StorageView) -> (u64, u64) {
    aligned_storage_copy_range(view, 4)
}

fn aligned_storage_copy_range(view: &StorageView, alignment: u64) -> (u64, u64) {
    let start = u64::from(view.offset);
    let offset = start / alignment * alignment;
    (
        offset,
        (start - offset + u64::from(view.size)).next_multiple_of(4),
    )
}
