use super::Renderer;
use crate::{
    graphics::{
        RenderError,
        modern::{BufferData, BufferMemory, ConstantBuffer, Draw, Pipeline, WeakBufferMemory},
    },
    shaders::ShaderStage,
};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

type Result<T> = std::result::Result<T, RenderError>;

fn stage(stage: ShaderStage) -> usize {
    match stage {
        ShaderStage::Vertex => 0,
        ShaderStage::Pixel => 1,
    }
}

fn data<'a>(draw: &'a Draw<'_>, buffer: ConstantBuffer) -> Option<&'a BufferData> {
    draw.constants[stage(buffer.stage)]
        .get(buffer.slot as usize)?
        .as_ref()
}

fn bytes(buffer: ConstantBuffer) -> u64 {
    u64::from(buffer.registers) * 16
}

pub(super) fn needs_buffer_packing(
    draw: &Draw<'_>,
    renderer: &Renderer,
    pull_varyings: bool,
) -> bool {
    let pipeline = draw.pipeline;
    if pipeline.software.is_none()
        || pipeline.buffer_srvs.iter().all(Vec::is_empty)
            && pipeline.pixel_uavs.is_empty()
            && pipeline.pixel_storage_textures.is_empty()
    {
        return false;
    }
    let pixel_textures = match super::super::compute::typed::pixel_buffer_budget(draw, renderer) {
        Ok(budget) => budget,
        Err(error) => return error == RenderError::Unsupported,
    };
    let limits = &renderer.limits;
    if crate::webgpu::compute::capture_buffers::requires_individual_paging(
        pipeline.buffer_srvs[1].iter().copied(),
        draw.buffer_srvs[1],
        limits,
    ) {
        return true;
    }
    let writable_requires_packing = pipeline.pixel_uavs.iter().any(|usage| {
        draw.pixel_uavs
            .get(usage.slot as usize)
            .and_then(Option::as_ref)
            .is_some_and(|view| {
                matches!(
                    crate::webgpu::compute::storage_range(view, usage.access, limits),
                    Err(RenderError::Unsupported)
                )
            })
    });
    if writable_requires_packing
        || crate::webgpu::compute::uav_arena::shared_storage(
            draw.pipeline.pixel_uavs.iter().copied(),
            draw.pixel_uavs,
        )
    {
        return true;
    }
    let pulled = pull_varyings || super::input::needs_vertex_pull(&pipeline.inputs, limits);
    matches!(
        storage_bindings(
            pipeline,
            limits,
            pulled,
            false,
            pull_varyings,
            None,
            pixel_textures
        ),
        Err(RenderError::Unsupported)
    )
}

pub(super) fn storage_bindings(
    pipeline: &Pipeline,
    limits: &wgpu::Limits,
    pulled: bool,
    remapped: bool,
    pull_varyings: bool,
    raw_pull: Option<super::RawPull>,
    [pixel_storage, pixel_uniforms]: [u32; 2],
) -> Result<u32> {
    let ids = raw_pull.is_some() || pipeline.uses_vertex_id() || pipeline.uses_instance_id();
    if ids
        && (limits.max_bind_groups < 2
            || limits.max_dynamic_uniform_buffers_per_pipeline_layout == 0)
    {
        return Err(RenderError::Unsupported);
    }
    let load_defaults = u32::from(pipeline.uses_texture_metadata());
    let uniforms = [
        load_defaults
            + u32::from(ids)
            + u32::from(pulled || remapped)
            + u32::from(!pipeline.buffer_srvs[0].is_empty()),
        load_defaults
            + u32::from(!pipeline.pixel_uavs.is_empty())
            + pixel_uniforms
            + u32::from(!pipeline.buffer_srvs[1].is_empty()),
    ];
    let input_storage = match raw_pull {
        Some(pull) => {
            u32::from(pull.mode == super::input::pull::RawMode::Buffer)
                + u32::from(pull.index_arity != 0)
        }
        None if pulled => 3,
        None => u32::from(remapped),
    };
    let storage = [
        pipeline.buffer_srvs[0].len() as u32 + input_storage,
        pipeline.buffer_srvs[1].len() as u32
            + u32::from(pull_varyings)
            + pipeline.pixel_uavs.len() as u32
            + u32::from(pipeline.pixel_uav_counter_mask() != 0)
            + pixel_storage,
    ];
    if pipeline
        .constants
        .iter()
        .any(|buffer| buffer.slot >= 14 || !(1..=4096).contains(&buffer.registers))
    {
        return Err(RenderError::Unsupported);
    }
    let constants = |stage| {
        pipeline
            .constants
            .iter()
            .copied()
            .filter(move |buffer| buffer.stage == stage)
            .map(|buffer| (buffer.binding(), bytes(buffer)))
    };
    let vertex = spill(
        limits,
        constants(ShaderStage::Vertex),
        uniforms[0],
        storage[0],
    )?;
    let pixel = spill(
        limits,
        constants(ShaderStage::Pixel),
        uniforms[1],
        storage[1],
    )?;
    Ok(vertex | pixel)
}

pub(in crate::webgpu) fn spill(
    limits: &wgpu::Limits,
    constants: impl IntoIterator<Item = (u32, u64)>,
    uniforms: u32,
    storage: u32,
) -> Result<u32> {
    let spill = spill_bindings(limits, constants, uniforms)?;
    if storage + spill.bindings.count_ones() > limits.max_storage_buffers_per_shader_stage {
        return Err(RenderError::Unsupported);
    }
    Ok(spill.bindings)
}

#[derive(Clone, Copy)]
pub(in crate::webgpu) struct Spill {
    pub bindings: u32,
    pub bytes: u64,
}

pub(in crate::webgpu) fn spill_bindings(
    limits: &wgpu::Limits,
    constants: impl IntoIterator<Item = (u32, u64)>,
    mut uniforms: u32,
) -> Result<Spill> {
    let max_uniform = limits.max_uniform_buffers_per_shader_stage;
    if uniforms > max_uniform {
        return Err(RenderError::Unsupported);
    }
    let mut spill = Spill {
        bindings: 0,
        bytes: 0,
    };
    let mut slots = 0u32;
    for (binding, bytes) in constants {
        let bit = 1u32.checked_shl(binding).ok_or(RenderError::InvalidCall)?;
        if slots & bit != 0 {
            return Err(RenderError::InvalidCall);
        }
        slots |= bit;
        if uniforms < max_uniform && bytes <= limits.max_uniform_buffer_binding_size {
            uniforms += 1;
        } else {
            if bytes > limits.max_storage_buffer_binding_size {
                return Err(RenderError::Unsupported);
            }
            spill.bindings |= bit;
            spill.bytes += bytes;
        }
    }
    Ok(spill)
}

pub(in crate::webgpu) fn storage_source(source: &str, mut mask: u32) -> String {
    let mut generated = source.to_owned();
    while mask != 0 {
        let binding = mask.trailing_zeros();
        mask &= mask - 1;
        let prefix = format!("@group(0) @binding({binding}) var<");
        generated = generated.replace(
            &format!("{prefix}uniform>"),
            &format!("{prefix}storage, read>"),
        );
    }
    generated
}

pub(super) fn layout(
    device: &wgpu::Device,
    declarations: &[ConstantBuffer],
    storage: u32,
) -> Option<wgpu::BindGroupLayout> {
    if declarations.is_empty() {
        return None;
    }
    let entries: Vec<_> = declarations
        .iter()
        .map(|&buffer| wgpu::BindGroupLayoutEntry {
            binding: buffer.binding(),
            visibility: match buffer.stage {
                ShaderStage::Vertex => wgpu::ShaderStages::VERTEX,
                ShaderStage::Pixel => wgpu::ShaderStages::FRAGMENT,
            },
            ty: wgpu::BindingType::Buffer {
                ty: if storage & (1 << buffer.binding()) == 0 {
                    wgpu::BufferBindingType::Uniform
                } else {
                    wgpu::BufferBindingType::Storage { read_only: true }
                },
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(bytes(buffer)),
            },
            count: None,
        })
        .collect();
    Some(
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D constant buffers"),
            entries: &entries,
        }),
    )
}

struct Upload {
    owner: Weak<[u8]>,
    buffer: wgpu::Buffer,
}

#[derive(PartialEq, Eq, Hash)]
struct ResolvedBinding {
    slot: u32,
    buffer: wgpu::Buffer,
    offset: u64,
    size: u64,
}

#[derive(PartialEq, Eq, Hash)]
struct ResolvedGroup {
    layout: wgpu::BindGroupLayout,
    bindings: Vec<ResolvedBinding>,
}

const RANGED_GROUP_LIMIT: usize = 64;

struct CachedRangeGroup {
    bindings: Rc<Bindings>,
    last_used: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    buffers: HashMap<(*const u8, u64), Upload>,
    groups: [Option<(wgpu::BindGroupLayout, Rc<Bindings>)>; 2],
    // A guest can recreate a view every draw while repeatedly binding the same GPU ranges.
    ranged_groups: HashMap<ResolvedGroup, CachedRangeGroup>,
    range_clock: u64,
}

pub(super) struct Bindings {
    pub group: wgpu::BindGroup,
    bound: Vec<Option<Source>>,
    sparse: bool,
}

enum Source {
    Host(Weak<[u8]>),
    Device {
        owner: WeakBufferMemory,
        id: u64,
        padded_revision: Option<u64>,
    },
}

impl Source {
    fn new(data: &BufferData, size: u64) -> Self {
        match data {
            BufferData::Host(bytes) => Self::Host(Rc::downgrade(bytes)),
            BufferData::Device(memory) => Self::Device {
                owner: memory
                    .view_source()
                    .map_or(memory, |(source, _)| source)
                    .downgrade(),
                id: memory.id(),
                padded_revision: (u64::from(memory.size()) < size
                    || memory.view_source().is_some())
                .then(|| memory.revision()),
            },
        }
    }

    fn live(&self) -> bool {
        match self {
            Self::Host(bytes) => bytes.strong_count() != 0,
            Self::Device { owner, .. } => owner.is_live(),
        }
    }

    fn matches(&self, data: &BufferData) -> bool {
        match (self, data) {
            (Self::Host(old), BufferData::Host(new)) => {
                std::ptr::addr_eq(old.as_ptr(), Rc::as_ptr(new))
            }
            (
                Self::Device {
                    id,
                    padded_revision,
                    ..
                },
                BufferData::Device(memory),
            ) => {
                *id == memory.id()
                    && padded_revision.is_none_or(|revision| revision == memory.revision())
            }
            _ => false,
        }
    }
}

impl Bindings {
    pub(super) fn live(&self) -> bool {
        self.bound.iter().flatten().all(Source::live)
    }

    pub(super) fn references_buffer(&self, memory: &BufferMemory) -> bool {
        self.bound
            .iter()
            .flatten()
            .any(|source| matches!(source, Source::Device { owner, .. } if owner.refers_to(memory)))
    }

    pub(super) fn matches(&self, draw: &Draw<'_>) -> bool {
        !self.sparse
            && self
                .bound
                .iter()
                .zip(&draw.pipeline.constants)
                .all(|(old, &buffer)| match (old, data(draw, buffer)) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.matches(new),
                    _ => false,
                })
    }
}

impl Cache {
    pub(super) fn retain_recent_bindings(&mut self, keep: impl Fn(&Bindings) -> bool) {
        for entry in &mut self.groups {
            if entry.as_ref().is_some_and(|(_, binding)| !keep(binding)) {
                *entry = None;
            }
        }
    }

    pub(super) fn evict_ranged_buffer(&mut self, buffer: &wgpu::Buffer) {
        self.ranged_groups.retain(|group, _| {
            group
                .bindings
                .iter()
                .all(|binding| binding.buffer != *buffer)
        });
    }

    pub(super) fn prune_ranged_bindings(&mut self) {
        self.ranged_groups.retain(|_, entry| entry.bindings.live());
    }

    pub(super) fn clear_ranged_bindings(&mut self) {
        self.ranged_groups.clear();
    }

    fn upload(
        &mut self,
        device: &wgpu::Device,
        data: &Rc<[u8]>,
        size: u64,
        uploaded: &mut u64,
    ) -> Result<wgpu::Buffer> {
        let key = (data.as_ptr(), size);
        if let Some(upload) = self.buffers.get(&key) {
            return Ok(upload.buffer.clone());
        }
        if self.buffers.len() == self.buffers.capacity() {
            self.buffers
                .retain(|_, entry| entry.owner.strong_count() != 0);
            self.buffers
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
        }
        let mut padded = Vec::new();
        let size = size as usize;
        let contents = if let Some(contents) = data.get(..size) {
            contents
        } else {
            padded
                .try_reserve_exact(size)
                .map_err(|_| RenderError::OutOfMemory)?;
            padded.extend_from_slice(data);
            padded.resize(size, 0);
            &padded
        };
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Direct3D constant data"),
            contents,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE,
        });
        *uploaded += size as u64;
        self.buffers.insert(
            key,
            Upload {
                owner: Rc::downgrade(data),
                buffer: buffer.clone(),
            },
        );
        Ok(buffer)
    }
}

impl Renderer {
    pub(super) fn bind_draw_uniforms(
        &mut self,
        layout: &wgpu::BindGroupLayout,
        draw: &Draw<'_>,
    ) -> Result<Rc<Bindings>> {
        if let Some((_, bindings)) = self
            .modern
            .uniforms
            .groups
            .iter()
            .flatten()
            .find(|(previous, bindings)| previous == layout && bindings.matches(draw))
        {
            return Ok(bindings.clone());
        }
        let mut has_range = false;
        let mut needs_padding = false;
        let mut sparse = false;
        let buffers = draw
            .pipeline
            .constants
            .iter()
            .map(|&binding| {
                let size = bytes(binding);
                let (buffer, offset) = match data(draw, binding) {
                    Some(BufferData::Host(bytes)) => {
                        let buffer = self.modern.uniforms.upload(
                            &self.device,
                            bytes,
                            size,
                            &mut self.stats.geometry_bytes_uploaded,
                        )?;
                        (buffer, 0)
                    }
                    Some(BufferData::Device(memory)) => {
                        if let Some((source, offset)) = self.direct_uniform_range(memory, size) {
                            has_range = true;
                            (self.realize_buffer_memory(source)?, u64::from(offset))
                        } else {
                            let source = memory.view_source().map_or(memory, |(source, _)| source);
                            sparse |= source.tiled_resource().is_some();
                            needs_padding |=
                                memory.view_source().is_some() || u64::from(memory.size()) < size;
                            (self.compute_uniform(Some(memory), size)?, 0)
                        }
                    }
                    None => (self.compute_uniform(None, size)?, 0),
                };
                Ok(ResolvedBinding {
                    slot: binding.binding(),
                    buffer,
                    offset,
                    size,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let resolved = ResolvedGroup {
            layout: layout.clone(),
            bindings: buffers,
        };
        // Keep revision-specific padding in the existing cache.
        let cache_ranges = has_range && !needs_padding && !sparse;
        let cached = if cache_ranges {
            let cache = &mut self.modern.uniforms;
            cache.range_clock = cache.range_clock.wrapping_add(1);
            cache.ranged_groups.get_mut(&resolved).map(|entry| {
                entry.last_used = cache.range_clock;
                entry.bindings.group.clone()
            })
        } else {
            None
        };
        let cache_group = cache_ranges && cached.is_none();
        let group = if let Some(group) = cached {
            group
        } else {
            let entries: Vec<_> = resolved
                .bindings
                .iter()
                .map(|binding| wgpu::BindGroupEntry {
                    binding: binding.slot,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &binding.buffer,
                        offset: binding.offset,
                        size: NonZeroU64::new(binding.size),
                    }),
                })
                .collect();
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D constant buffer bindings"),
                layout,
                entries: &entries,
            })
        };
        let bound = draw
            .pipeline
            .constants
            .iter()
            .map(|&binding| data(draw, binding).map(|data| Source::new(data, bytes(binding))))
            .collect();
        let bindings = Rc::new(Bindings {
            group,
            bound,
            sparse,
        });
        if cache_group {
            let cache = &mut self.modern.uniforms;
            if cache.ranged_groups.len() == RANGED_GROUP_LIMIT {
                cache.prune_ranged_bindings();
            }
            #[expect(
                clippy::mutable_key_type,
                reason = "WebGPU layout and buffer handles hash by immutable backend identity"
            )]
            let groups = &mut cache.ranged_groups;
            if groups.len() == RANGED_GROUP_LIMIT {
                let oldest = groups
                    .values()
                    .max_by_key(|entry| cache.range_clock.wrapping_sub(entry.last_used))
                    .unwrap()
                    .last_used;
                groups.retain(|_, entry| entry.last_used != oldest);
            }
            groups.insert(
                resolved,
                CachedRangeGroup {
                    bindings: bindings.clone(),
                    last_used: cache.range_clock,
                },
            );
        }
        if !sparse {
            self.modern.uniforms.groups.rotate_right(1);
            self.modern.uniforms.groups[0] = Some((layout.clone(), bindings.clone()));
        }
        Ok(bindings)
    }
}
