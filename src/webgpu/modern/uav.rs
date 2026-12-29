use super::super::{
    Renderer, Result,
    compute::{COUNTER_BYTES, CounterCopies, storage_range, storage_range_at_alignment, typed},
};
use crate::{
    graphics::{
        RenderError, TypedFormat,
        modern::{BufferData, BufferMemory, Draw, StorageView},
    },
    shaders::dxbc::{
        PIXEL_UAV_BOUNDS_BINDING, PIXEL_UAV_COUNTERS_BINDING, StorageUse, UAV_SLOTS,
        pixel_uav_binding,
    },
};
use wgpu::util::DeviceExt;

const BOUNDS_BYTES: u64 = UAV_SLOTS as u64 * 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    memory: u64,
    offset: u32,
    size: u32,
    format: Option<TypedFormat>,
}

pub(super) fn keys(
    usages: &[StorageUse],
    views: &[Option<StorageView>],
) -> [Option<Key>; UAV_SLOTS] {
    let mut result = [None; UAV_SLOTS];
    for usage in usages {
        if let Some(view) = views.get(usage.slot as usize).and_then(Option::as_ref) {
            result[usage.slot as usize] = Some(Key {
                memory: view.buffer.id(),
                offset: view.offset,
                size: view.size,
                format: view.typed_format,
            });
        }
    }
    result
}

pub(super) fn layout(
    entries: &mut Vec<wgpu::BindGroupLayoutEntry>,
    usages: &[StorageUse],
    counters: bool,
) {
    if usages.is_empty() {
        return;
    }
    entries.extend(usages.iter().map(|usage| wgpu::BindGroupLayoutEntry {
        binding: pixel_uav_binding(usage.slot),
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(4),
        },
        count: None,
    }));
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: PIXEL_UAV_BOUNDS_BINDING,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(BOUNDS_BYTES),
        },
        count: None,
    });
    if counters {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: PIXEL_UAV_COUNTERS_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(COUNTER_BYTES),
            },
            count: None,
        });
    }
}

fn counter_views<'a>(
    draw: &'a Draw<'_>,
) -> impl Iterator<Item = (usize, Option<&'a BufferMemory>)> + Clone {
    let mut remaining = draw.pipeline.pixel_uav_counter_mask();
    std::iter::from_fn(move || {
        if remaining == 0 {
            return None;
        }
        let slot = remaining.trailing_zeros() as usize;
        remaining &= remaining - 1;
        let counter = draw
            .pixel_uavs
            .get(slot)
            .and_then(Option::as_ref)
            .and_then(|view| view.counter.as_ref());
        Some((slot, counter))
    })
}

impl Renderer {
    pub(in crate::webgpu) fn pixel_texture_inputs<'a>(
        &self,
        draw: &Draw<'a>,
        group: u32,
    ) -> Result<Option<typed::Inputs<'a>>> {
        if draw.pipeline.pixel_storage_textures.is_empty() {
            return Ok(None);
        }
        let inputs = typed::Inputs::for_pixel(self, draw, group)?;
        inputs.validate_budget(self, 0, 0)?;
        Ok(Some(inputs))
    }

    pub(in crate::webgpu) fn realize_pixel_textures(
        &mut self,
        inputs: Option<&typed::Inputs<'_>>,
    ) -> Result<()> {
        if let Some(inputs) = inputs {
            self.flush()?;
            for plane in inputs.images() {
                self.realize(plane, false)?;
            }
        }
        Ok(())
    }

    pub(in crate::webgpu) fn mark_pixel_textures(&mut self, draw: &Draw<'_>) {
        self.mark_stage_textures(draw, u64::MAX);
    }

    pub(in crate::webgpu) fn mark_expanded_uavs(
        &mut self,
        draw: &Draw<'_>,
        capture: Option<&crate::shaders::dxbc::ComputeShader>,
        stages: &[Option<&crate::webgpu::compute::stage_writes::Bindings>],
    ) {
        // A later pixel stage can have its own UAVs in the common table.
        // Only publish descriptors touched by the stages just dispatched.
        let writes = stages.iter().flatten().fold(
            capture.map_or(0, |shader| shader.uav_write_mask()),
            |mask, stage| mask | stage.writes,
        );
        if writes != 0 {
            self.mark_stage_buffers(draw, writes);
            self.mark_stage_textures(draw, writes);
        }
    }

    fn mark_stage_textures(&mut self, draw: &Draw<'_>, slots: u64) {
        for binding in &draw.pipeline.pixel_storage_textures {
            if binding.write
                && slots & (1 << binding.slot) != 0
                && let Some(view) = draw
                    .pixel_storage_textures
                    .get(binding.slot as usize)
                    .and_then(Option::as_ref)
            {
                for image in view.images.iter() {
                    if image.tiled_resource().is_some() {
                        image.mark_gpu_write();
                    } else {
                        self.mark(image);
                    }
                }
            }
        }
    }

    pub(in crate::webgpu) fn prepare_pixel_uavs(
        &mut self,
        draw: &Draw<'_>,
    ) -> Result<Option<CounterCopies>> {
        self.prepare_pixel_uavs_in(draw, None, false)
    }

    pub(in crate::webgpu) fn prepare_pixel_uavs_in(
        &mut self,
        draw: &Draw<'_>,
        arena_counters: Option<&wgpu::Buffer>,
        packed: bool,
    ) -> Result<Option<CounterCopies>> {
        if draw.pipeline.pixel_uavs.is_empty() {
            return Ok(None);
        }
        let counters = counter_views(draw);
        if PIXEL_UAV_BOUNDS_BINDING >= self.limits.max_bindings_per_bind_group
            || draw.pipeline.pixel_uav_counter_mask() != 0
                && (PIXEL_UAV_COUNTERS_BINDING >= self.limits.max_bindings_per_bind_group
                    || COUNTER_BYTES > self.limits.max_storage_buffer_binding_size)
            || BOUNDS_BYTES > self.limits.max_uniform_buffer_binding_size
            || self.limits.max_bind_groups <= crate::shaders::dxbc::SAMPLED_RESOURCE_GROUP
        {
            return Err(RenderError::Unsupported);
        }
        let mut ids = [0; UAV_SLOTS];
        let mut bound = 0;
        for usage in &draw.pipeline.pixel_uavs {
            let slot = usage.slot as usize;
            let Some(view) = draw.pixel_uavs.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let id = view.buffer.id();
            let aliased = |data: &BufferData| match data {
                BufferData::Device(buffer) => id == buffer.id(),
                BufferData::Host(_) => false,
            };
            if packed {
                storage_range_at_alignment(view, usage.access, 4)?;
            } else {
                storage_range(view, usage.access, &self.limits)?;
            }
            if !packed && ids[..bound].contains(&id)
                || draw
                    .streams
                    .iter()
                    .flatten()
                    .any(|stream| aliased(&stream.data))
                || draw
                    .buffer_targets
                    .iter()
                    .zip(&draw.targets)
                    .any(|(target, image)| match (target, image) {
                        (Some(target), Some(image)) => target.overlaps(
                            image,
                            &view.buffer,
                            view.offset..view.offset + view.size,
                        ),
                        (Some(_), None) => true,
                        (None, _) => false,
                    })
                || draw.indices.is_some_and(|indices| aliased(&indices.data))
                || draw
                    .constants
                    .iter()
                    .flat_map(|slots| slots.iter().flatten())
                    .any(aliased)
                || draw
                    .buffer_srvs
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|view| view.buffer.id() == id)
            {
                return Err(RenderError::InvalidCall);
            }
            ids[bound] = id;
            bound += 1;
        }
        if counters.clone().any(|(slot, counter)| {
            draw.pixel_uavs.get(slot).is_some_and(Option::is_some)
                && counter.is_none_or(|memory| memory.size() != 4)
        }) {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        if !packed {
            for usage in draw.pipeline.buffer_uavs_with_data() {
                if let Some(view) = draw
                    .pixel_uavs
                    .get(usage.slot as usize)
                    .and_then(Option::as_ref)
                {
                    self.realize_buffer_memory(&view.buffer)?;
                }
            }
        }
        if draw.pipeline.pixel_uav_counter_mask() == 0 {
            Ok(None)
        } else if let Some(arena) = arena_counters {
            self.prepare_counter_copies_in(counters, arena.clone())
                .map(Some)
        } else {
            self.prepare_counter_copies(counters).map(Some)
        }
    }

    pub(in crate::webgpu) fn mark_pixel_uavs(&mut self, draw: &Draw<'_>) {
        self.mark_stage_buffers(draw, u64::MAX);
    }

    fn mark_stage_buffers(&mut self, draw: &Draw<'_>, slots: u64) {
        for usage in draw
            .pipeline
            .buffer_uavs_with_data()
            .filter(|usage| slots & (1 << usage.slot) != 0)
        {
            if let Some(view) = draw
                .pixel_uavs
                .get(usage.slot as usize)
                .and_then(Option::as_ref)
                .filter(|view| view.buffer.tiled_resource().is_none())
            {
                self.mark_buffer_memory_written(&view.buffer);
            }
        }
        if draw.pipeline.pixel_uav_counter_mask() & slots != 0 {
            for (slot, counter) in counter_views(draw) {
                if slots & (1 << slot) != 0
                    && let Some(counter) = counter
                {
                    self.mark_counter_written(counter);
                }
            }
        }
    }

    pub(super) fn pixel_uav_resources(
        &mut self,
        usages: &[StorageUse],
        views: &[Option<StorageView>],
        counters: bool,
    ) -> Result<Option<Resources>> {
        if usages.is_empty() {
            return Ok(None);
        }
        let mut metadata = [[0u32; 4]; UAV_SLOTS];
        let mut buffers = Vec::with_capacity(usages.len());
        let mut null = None;
        for usage in usages {
            let slot = usage.slot as usize;
            let (buffer, base, size) = if let Some(view) = views.get(slot).and_then(Option::as_ref)
            {
                let (base, size, bounds) = storage_range(view, usage.access, &self.limits)?;
                metadata[slot] = bounds;
                (self.realize_buffer_memory(&view.buffer)?, base, size)
            } else {
                let buffer = null.get_or_insert_with(|| {
                    self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Unbound Direct3D pixel UAV"),
                        size: u64::from(self.limits.min_storage_buffer_offset_alignment)
                            * UAV_SLOTS as u64,
                        usage: wgpu::BufferUsages::STORAGE,
                        mapped_at_creation: false,
                    })
                });
                (
                    buffer.clone(),
                    slot as u64 * u64::from(self.limits.min_storage_buffer_offset_alignment),
                    4,
                )
            };
            buffers.push((pixel_uav_binding(usage.slot), buffer, base, size));
        }
        if counters {
            buffers.push((
                PIXEL_UAV_COUNTERS_BINDING,
                self.counter_scratch(),
                0,
                COUNTER_BYTES,
            ));
        }
        let metadata = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D pixel UAV range metadata"),
                contents: bytemuck::bytes_of(&metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(Some(Resources { buffers, metadata }))
    }
}

pub(super) struct Resources {
    buffers: Vec<(u32, wgpu::Buffer, u64, u64)>,
    metadata: wgpu::Buffer,
}

impl Resources {
    pub(super) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.buffers
            .iter()
            .map(|(binding, buffer, offset, size)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: *offset,
                    size: wgpu::BufferSize::new(*size),
                }),
            })
            .chain(std::iter::once(wgpu::BindGroupEntry {
                binding: PIXEL_UAV_BOUNDS_BINDING,
                resource: self.metadata.as_entire_binding(),
            }))
    }
}
