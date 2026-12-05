use crate::{
    graphics::{RenderError, modern::Draw},
    shaders::dxbc::{
        BUFFER_SRV_SLOTS, PIXEL_BUFFER_PAGES_BINDING, PIXEL_UAV_ARENA_BASE, PIXEL_UAV_BINDING_BASE,
        PIXEL_UAV_BOUNDS_BINDING, PIXEL_UAV_COUNTERS_BINDING, ResourceStage, StorageAccess,
    },
    webgpu::{
        Renderer, Result,
        compute::{
            COUNTER_BYTES, capture_buffers, storage_copy_range, storage_range_at_alignment,
            uav_arena,
        },
    },
};
use wgpu::util::DeviceExt;

pub(in crate::webgpu) struct Arena {
    words: Option<wgpu::Buffer>,
    counter: Option<wgpu::Buffer>,
    pages: Option<capture_buffers::Arena>,
    packed: Option<uav_arena::Arena>,
    bounds: wgpu::Buffer,
    transfers: Vec<Transfer>,
}

struct Transfer {
    resource: wgpu::Buffer,
    offset: u64,
    size: u64,
    base: u64,
    writable: bool,
}

impl Arena {
    pub(super) fn counter_binding(&self) -> Option<&wgpu::Buffer> {
        self.counter.as_ref().or(self.words.as_ref())
    }

    pub(in crate::webgpu) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        std::iter::once(wgpu::BindGroupEntry {
            binding: PIXEL_UAV_BOUNDS_BINDING,
            resource: self.bounds.as_entire_binding(),
        })
        .chain(self.words.iter().map(|words| wgpu::BindGroupEntry {
            binding: PIXEL_UAV_BINDING_BASE,
            resource: words.as_entire_binding(),
        }))
        .chain(
            self.packed
                .iter()
                .flat_map(uav_arena::Arena::banks)
                .enumerate()
                .map(|(bank, (buffer, size))| wgpu::BindGroupEntry {
                    binding: PIXEL_UAV_ARENA_BASE + bank as u32,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(*size),
                    }),
                }),
        )
        .chain(self.counter.iter().map(|counter| wgpu::BindGroupEntry {
            binding: PIXEL_UAV_COUNTERS_BINDING,
            resource: counter.as_entire_binding(),
        }))
        .chain(self.pages.iter().map(|pages| wgpu::BindGroupEntry {
            binding: PIXEL_BUFFER_PAGES_BINDING,
            resource: wgpu::BindingResource::TextureView(
                pages.texture().expect("paged pixel SRVs"),
            ),
        }))
    }

    pub(super) fn mark_sparse_written(&self, renderer: &mut Renderer) {
        if let Some(packed) = &self.packed {
            packed.mark_sparse_written(renderer);
        }
    }

    pub(super) fn transfer(&self, encoder: &mut wgpu::CommandEncoder, gather: bool) {
        if gather && let Some(pages) = &self.pages {
            pages.gather(encoder);
        }
        if let Some(packed) = &self.packed {
            packed.copy(encoder, gather);
        }
        let Some(words) = &self.words else { return };
        for range in &self.transfers {
            if gather {
                encoder.copy_buffer_to_buffer(
                    &range.resource,
                    range.offset,
                    words,
                    range.base,
                    range.size,
                );
            } else if range.writable {
                encoder.copy_buffer_to_buffer(
                    words,
                    range.base,
                    &range.resource,
                    range.offset,
                    range.size,
                );
            }
        }
    }
}

pub(super) fn exceeds_arena_binding(draw: &Draw<'_>, limits: &wgpu::Limits, paged: bool) -> bool {
    let bytes = draw.pipeline.buffer_srvs[1]
        .iter()
        .filter(|_| !paged)
        .filter_map(|usage| draw.buffer_srvs[1].get(usage.slot as usize)?.as_ref())
        .chain(
            draw.pipeline
                .pixel_uavs
                .iter()
                .filter_map(|usage| draw.pixel_uavs.get(usage.slot as usize)?.as_ref()),
        )
        .map(|view| storage_copy_range(view).1)
        .sum::<u64>();
    COUNTER_BYTES + bytes
        > limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
}

impl Renderer {
    pub(super) fn software_buffer_arena(
        &mut self,
        draw: &Draw<'_>,
        paged: bool,
        packed: Option<&uav_arena::WritablePlan>,
    ) -> Result<Arena> {
        let mut metadata = [[0u32; 4]; BUFFER_SRV_SLOTS + crate::shaders::dxbc::UAV_SLOTS];
        let pages = if paged && !draw.pipeline.buffer_srvs[1].is_empty() {
            if PIXEL_BUFFER_PAGES_BINDING >= self.limits.max_bindings_per_bind_group {
                return Err(RenderError::Unsupported);
            }
            Some(self.compute_buffer_arena(
                ResourceStage::Pixel,
                draw.pipeline.buffer_srvs[1].iter().copied(),
                draw.buffer_srvs[1],
                Vec::new(),
                &mut metadata,
                capture_buffers::Paging::Required,
            )?)
        } else {
            None
        };
        let mut transfers = Vec::new();
        let limit = self
            .limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size);
        // Hidden UAV counters and view elements occupy disjoint portions of a single binding.
        let mut end = COUNTER_BYTES;
        for usage in draw.pipeline.buffer_srvs[1]
            .iter()
            .filter(|_| !paged)
            .chain(&draw.pipeline.pixel_uavs)
            .filter(|_| packed.is_none())
        {
            let writable = usage.access == StorageAccess::ReadWrite;
            let views = if writable {
                draw.pixel_uavs
            } else {
                draw.buffer_srvs[1]
            };
            let Some(view) = views.get(usage.slot as usize).and_then(Option::as_ref) else {
                continue;
            };
            let (offset, size, mut bounds) = storage_range_at_alignment(view, usage.access, 4)?;
            let base = end;
            end += size;
            if end > limit || u32::try_from(end / 4).is_err() {
                return Err(RenderError::Unsupported);
            }
            bounds[0] = (base / 4) as u32;
            metadata[usage.bounds_index() as usize] = bounds;
            transfers.push(Transfer {
                resource: self.realize_buffer_memory(&view.buffer)?,
                offset,
                size,
                base,
                writable,
            });
        }
        if PIXEL_UAV_BOUNDS_BINDING >= self.limits.max_bindings_per_bind_group
            || size_of_val(&metadata) as u64 > self.limits.max_uniform_buffer_binding_size
            || end > limit
        {
            return Err(RenderError::Unsupported);
        }
        let words =
            (packed.is_none() && (!paged || !draw.pipeline.pixel_uavs.is_empty())).then(|| {
                let scratch = &mut self.software.buffer_arena;
                if scratch.as_ref().is_none_or(|buffer| buffer.size() < end) {
                    *scratch = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D software pixel buffer arena"),
                        size: end.next_power_of_two().min(limit & !3),
                        usage: wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_SRC
                            | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
                }
                scratch.as_ref().unwrap().clone()
            });
        let packed = packed
            .map(|plan| {
                // Counters and buffer queries use the view bounds without touching its bytes.
                for usage in &draw.pipeline.pixel_uavs {
                    if draw.pipeline.buffer_uav_data_mask & (1 << usage.slot) == 0
                        && let Some(view) = draw
                            .pixel_uavs
                            .get(usage.slot as usize)
                            .and_then(Option::as_ref)
                    {
                        let (_, _, bounds) = storage_range_at_alignment(view, usage.access, 4)?;
                        metadata[usage.bounds_index() as usize] = bounds;
                    }
                }
                plan.bind(
                    self,
                    uav_arena::Owner::Graphics,
                    draw.pixel_uavs,
                    &mut metadata,
                )
            })
            .transpose()?;
        let counter =
            (packed.is_some() && draw.pipeline.pixel_uav_counter_mask() != 0).then(|| {
                self.software
                    .packed_counter_scratch
                    .get_or_insert_with(|| {
                        self.device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Direct3D packed graphics UAV counters"),
                            size: COUNTER_BYTES,
                            usage: wgpu::BufferUsages::STORAGE
                                | wgpu::BufferUsages::COPY_SRC
                                | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        })
                    })
                    .clone()
            });
        let bounds = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D software pixel buffer ranges"),
                contents: bytemuck::cast_slice(&metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(Arena {
            words,
            counter,
            pages,
            packed,
            bounds,
            transfers,
        })
    }
}
