use super::super::super::{D3D11_MIN_ATOMIC_RESOURCE_BYTES, Renderer, Result, compute, image};
use crate::{
    graphics::{RenderError, modern::StorageTexture},
    shaders::dxbc::{
        AtomicTexturePages, STORAGE_TEXTURE_ATOMIC_DATA_BASE, STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS,
        StorageTextureUse, UAV_SLOTS, atomic_texture_buffer_count,
    },
};

mod packing;
mod raw;
mod sparse;
mod transfer;
pub(in crate::webgpu::compute) use raw::Cache as RawCopyCache;
pub(super) use sparse::Plan as SparsePlan;
pub(in crate::webgpu::compute) use transfer::TransferCache;

pub(super) fn pack_layers(layers: &[usize], limit: usize) -> Option<Vec<usize>> {
    let items: Vec<_> = layers
        .iter()
        .map(|&count| packing::Item {
            bytes: count as u64,
            alignment: 1,
        })
        .collect();
    Some(
        packing::exact(&items, &[], limit as u64)?
            .into_iter()
            .map(|(group, _)| group)
            .collect(),
    )
}

// Each shader slot gets its shape, pitch, word offset and page row count.
pub(super) type Metadata = [[u32; 4]; UAV_SLOTS * 2];

pub(super) struct Plan {
    pub(super) groups: AtomicTexturePages,
    offsets: [u64; UAV_SLOTS],
    pitches: [u32; UAV_SLOTS],
    texel_bytes: [u32; UAV_SLOTS],
    page_rows: [u32; UAV_SLOTS],
    sizes: Vec<u64>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            groups: [None; UAV_SLOTS],
            offsets: [0; UAV_SLOTS],
            pitches: [0; UAV_SLOTS],
            texel_bytes: [0; UAV_SLOTS],
            page_rows: [0; UAV_SLOTS],
            sizes: Vec::new(),
        }
    }
}

impl Plan {
    pub(super) fn with_sparse(sparse: &SparsePlan) -> Self {
        let mut plan = Self {
            sizes: sparse.sizes.clone(),
            ..Self::default()
        };
        for (slot, offset) in sparse.offset.iter().enumerate() {
            if offset.is_some() {
                plan.groups[slot] = Some([0, sparse.sizes.len() as u8]);
            }
        }
        plan
    }

    pub(super) fn add(
        &mut self,
        slot: usize,
        view: StorageTexture<'_>,
        texel_bytes: u32,
        limit: u64,
    ) -> Result<()> {
        let limit = limit.min(u64::from(u32::MAX) * 4);
        let footprint = BufferFootprint::new(view, texel_bytes, limit)?;
        let item = footprint.item();
        if let Some((group, used)) = self.sizes.iter().enumerate().find(|(_, used)| {
            item.bytes <= limit.saturating_sub((**used).next_multiple_of(item.alignment))
        }) {
            let offset = used.next_multiple_of(item.alignment);
            self.place(slot, &footprint, group, offset);
            return Ok(());
        }
        self.append_pages(slot, &footprint, limit)
    }

    pub(super) fn exact<'a>(
        requests: impl Iterator<Item = (usize, StorageTexture<'a>, u32)>,
        limit: u64,
        sparse: &SparsePlan,
    ) -> Result<Self> {
        let limit = limit.min(u64::from(u32::MAX) * 4);
        let mut plan = Self::with_sparse(sparse);
        let mut movable = Vec::new();
        for (slot, view, texel_bytes) in requests {
            let footprint = BufferFootprint::new(view, texel_bytes, limit)?;
            if footprint.item().bytes > limit {
                plan.append_pages(slot, &footprint, limit)?;
            } else {
                movable.push((slot, footprint));
            }
        }
        let items: Vec<_> = movable
            .iter()
            .map(|(_, footprint)| footprint.item())
            .collect();
        let placements =
            packing::exact(&items, &plan.sizes, limit).ok_or(RenderError::Unsupported)?;
        for ((slot, footprint), (group, offset)) in movable.into_iter().zip(placements) {
            if group >= STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS {
                return Err(RenderError::Unsupported);
            }
            plan.place(slot, &footprint, group, offset);
        }
        Ok(plan)
    }

    fn place(&mut self, slot: usize, footprint: &BufferFootprint, group: usize, offset: u64) {
        self.groups[slot] = Some([group as u8, 1]);
        self.offsets[slot] = offset;
        self.pitches[slot] = footprint.pitch;
        self.texel_bytes[slot] = footprint.texel_bytes;
        self.page_rows[slot] = footprint.rows;
        if self.sizes.len() <= group {
            self.sizes.resize(group + 1, 0);
        }
        self.sizes[group] = self.sizes[group].max(offset + footprint.item().bytes);
    }

    fn append_pages(&mut self, slot: usize, footprint: &BufferFootprint, limit: u64) -> Result<()> {
        let rows = footprint.rows;
        let pitch = footprint.pitch;
        let rows_per_page = u64::from(rows).min(limit / u64::from(pitch)) as u32;
        if rows_per_page == 0 {
            return Err(RenderError::Unsupported);
        }
        let pages = rows.div_ceil(rows_per_page);
        let first = self.sizes.len();
        if first + pages as usize > STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS {
            return Err(RenderError::Unsupported);
        }
        self.groups[slot] = Some([first as u8, pages as u8]);
        self.pitches[slot] = pitch;
        self.texel_bytes[slot] = footprint.texel_bytes;
        self.page_rows[slot] = rows_per_page;
        self.sizes.extend((0..pages).map(|page| {
            let count = (rows - page * rows_per_page).min(rows_per_page);
            u64::from(count) * u64::from(pitch)
        }));
        Ok(())
    }

    pub(super) fn count(&self) -> u32 {
        self.sizes.len() as u32
    }

    pub(super) fn bytes(&self) -> u64 {
        self.sizes.iter().sum()
    }
}

struct BufferFootprint {
    pitch: u32,
    rows: u32,
    texel_bytes: u32,
    alignment: u64,
}

impl BufferFootprint {
    fn new(view: StorageTexture<'_>, texel_bytes: u32, limit: u64) -> Result<Self> {
        let (extent, tight, aligned, packing) =
            footprint(view, texel_bytes).ok_or(RenderError::InvalidCall)?;
        let layers = u32::try_from(view.images.len()).map_err(|_| RenderError::Unsupported)?;
        let rows = extent
            .height
            .checked_mul(layers)
            .ok_or(RenderError::Unsupported)?;
        let pitch = if packing == raw::Packing::Native
            && u64::from(rows) <= limit.min(D3D11_MIN_ATOMIC_RESOURCE_BYTES) / u64::from(aligned)
        {
            aligned
        } else {
            tight
        };
        let alignment = if packing == raw::Packing::Native && pitch == aligned {
            u64::from(texel_bytes.max(4))
        } else {
            4
        };
        Ok(Self {
            pitch,
            rows,
            texel_bytes,
            alignment,
        })
    }

    fn item(&self) -> packing::Item {
        packing::Item {
            bytes: u64::from(self.rows) * u64::from(self.pitch),
            alignment: self.alignment,
        }
    }
}

pub(super) fn storage_bytes(view: StorageTexture<'_>, bytes: u32, limit: u64) -> Option<u64> {
    BufferFootprint::new(view, bytes, limit)
        .ok()
        .map(|footprint| footprint.item().bytes)
}

fn footprint(
    view: StorageTexture<'_>,
    texel_bytes: u32,
) -> Option<(wgpu::Extent3d, u32, u32, raw::Packing)> {
    let head = view.images.first()?;
    let extent = image::extent(head.width(), head.height());
    let tight = extent
        .width
        .checked_mul(texel_bytes)?
        .checked_next_multiple_of(4)?;
    let packing = raw::Packing::for_image(head.format());
    let physical = if packing == raw::Packing::Native {
        tight
    } else {
        extent.width.checked_mul(4)?
    };
    let aligned = physical.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)?;
    Some((extent, tight, aligned, packing))
}

pub(super) struct Arena {
    data: Vec<wgpu::Buffer>,
    planes: Vec<CopyRegion>,
    compact: Vec<transfer::Copy>,
    raw: Option<raw::Copies>,
    sparse: Option<sparse::Access>,
}

struct CopyRegion {
    group: usize,
    offset: u64,
    texture: wgpu::Texture,
    extent: wgpu::Extent3d,
    pitch: u32,
    y: u32,
    write: bool,
}

impl Arena {
    pub(super) fn new(
        renderer: &mut Renderer,
        (plan, sparse): (&Plan, &SparsePlan),
        views: &[Option<StorageTexture<'_>>; UAV_SLOTS],
        bindings: &[StorageTextureUse],
        metadata: &mut Metadata,
    ) -> Result<Self> {
        let data: Vec<_> = plan
            .sizes
            .iter()
            .map(|&size| {
                renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D typed atomic UAV contents"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let mut planes = Vec::new();
        let mut compact = Vec::new();
        let mut raw = Vec::new();
        let writable = bindings.iter().fold(0u64, |mask, binding| {
            mask | (u64::from(binding.write) << binding.slot)
        });
        sparse.set_metadata(views, metadata);
        for (slot, group) in plan.groups.into_iter().enumerate() {
            let Some([first, _]) = group else { continue };
            if sparse.offset[slot].is_some() {
                continue;
            }
            let view = views[slot].unwrap();
            let write = writable & (1 << slot) != 0;
            let (extent, _, aligned, packing) = footprint(view, plan.texel_bytes[slot]).unwrap();
            let pitch = plan.pitches[slot];
            let offset = plan.offsets[slot];
            let page_rows = plan.page_rows[slot];
            metadata[slot * 2] = [
                extent.width,
                extent.height,
                view.images.len() as u32,
                pitch / 4,
            ];
            metadata[slot * 2 + 1] = [(offset / 4) as u32, page_rows, 0, 0];
            let textures = view
                .images
                .iter()
                .map(|image| &renderer.images[&image.id()].gpu.texture);
            for (layer, texture) in textures.enumerate() {
                let mut y = 0;
                while y < extent.height {
                    let row = layer as u32 * extent.height + y;
                    let group = usize::from(first) + (row / page_rows) as usize;
                    let page_row = row % page_rows;
                    let mut rows = (extent.height - y).min(page_rows - page_row);
                    let offset = offset + u64::from(page_row) * u64::from(pitch);
                    if pitch == aligned && packing == raw::Packing::Native {
                        planes.push(CopyRegion {
                            group,
                            offset,
                            texture: texture.clone(),
                            extent: wgpu::Extent3d {
                                height: rows,
                                ..extent
                            },
                            pitch,
                            y,
                            write,
                        });
                    } else if matches!(
                        texture.format(),
                        wgpu::TextureFormat::R32Uint | wgpu::TextureFormat::R32Sint
                    ) {
                        compact.push(transfer::Copy::new(
                            &renderer.device,
                            &renderer.compute.atomic_transfers,
                            &data[group],
                            texture,
                            [extent.width, rows, y, (offset / 4) as u32],
                            write,
                        ));
                    } else {
                        rows = rows.min(
                            (renderer.atomic_storage_binding_size / u64::from(aligned)) as u32,
                        );
                        raw.push(raw::Request {
                            group,
                            offset,
                            texture: texture.clone(),
                            y,
                            pitch,
                            padded_pitch: aligned,
                            packing,
                            write,
                            extent: wgpu::Extent3d {
                                height: rows,
                                ..extent
                            },
                        });
                    }
                    y += rows;
                }
            }
        }
        Ok(Self {
            raw: raw::Copies::new(
                &renderer.device,
                &renderer.compute.raw_atomic_transfers,
                &data,
                raw,
            ),
            sparse: sparse::Access::new(renderer, sparse)?,
            data,
            planes,
            compact,
        })
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.data
            .iter()
            .enumerate()
            .map(move |(group, data)| wgpu::BindGroupEntry {
                binding: STORAGE_TEXTURE_ATOMIC_DATA_BASE + group as u32,
                resource: data.as_entire_binding(),
            })
    }

    pub(super) fn scratch_bytes(&self) -> u64 {
        self.data.iter().map(wgpu::Buffer::size).sum::<u64>()
            + self.compact.len() as u64 * 16
            + self.raw.as_ref().map_or(0, raw::Copies::bytes)
    }

    pub(super) fn publish(&self, renderer: &mut Renderer) {
        if let Some(sparse) = &self.sparse {
            sparse.publish(renderer);
        }
    }

    pub(super) fn copy(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        if let Some(sparse) = &self.sparse {
            sparse.copy(&self.data, encoder, copy_in);
        }
        for planes in self.planes.iter().filter(|region| copy_in || region.write) {
            let buffer = wgpu::TexelCopyBufferInfo {
                buffer: &self.data[planes.group],
                layout: wgpu::TexelCopyBufferLayout {
                    offset: planes.offset,
                    bytes_per_row: Some(planes.pitch),
                    rows_per_image: None,
                },
            };
            let mut texture = planes.texture.as_image_copy();
            texture.origin.y = planes.y;
            if copy_in {
                encoder.copy_texture_to_buffer(texture, buffer, planes.extent);
            } else {
                encoder.copy_buffer_to_texture(buffer, texture, planes.extent);
            }
        }
        transfer::Copy::encode_all(&self.compact, encoder, copy_in);
        if let Some(raw) = &self.raw {
            raw.encode(encoder, copy_in);
        }
    }

    pub(super) fn layout(
        groups: &AtomicTexturePages,
    ) -> impl Iterator<Item = wgpu::BindGroupLayoutEntry> {
        let count = atomic_texture_buffer_count(groups);
        (0..count).map(move |group| {
            compute::buffer_layout(
                STORAGE_TEXTURE_ATOMIC_DATA_BASE + group,
                wgpu::BufferBindingType::Storage { read_only: false },
                4,
            )
        })
    }
}
