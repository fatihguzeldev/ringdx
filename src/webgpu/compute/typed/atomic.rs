use super::super::super::{D3D11_MIN_ATOMIC_RESOURCE_BYTES, Renderer, Result, compute, image};
use crate::{
    graphics::{RenderError, modern::StorageTexture},
    shaders::dxbc::{
        AtomicTexturePages, STORAGE_TEXTURE_ATOMIC_DATA_BASE, STORAGE_TEXTURE_ATOMIC_MAX_BUFFERS,
        STORAGE_TEXTURE_ATOMIC_METADATA, atomic_texture_buffer_count,
    },
};
use wgpu::util::DeviceExt;

mod raw;
mod transfer;
pub(in crate::webgpu::compute) use raw::Cache as RawCopyCache;
pub(in crate::webgpu::compute) use transfer::TransferCache;

// Each shader slot gets a shape/pitch vector followed by its word offset and page row count.
type Metadata = [[u32; 4]; 16];

#[derive(Default)]
pub(super) struct Plan {
    pub(super) groups: AtomicTexturePages,
    offsets: [u64; 8],
    pitches: [u32; 8],
    texel_bytes: [u32; 8],
    page_rows: [u32; 8],
    sizes: Vec<u64>,
}

impl Plan {
    pub(super) fn add(
        &mut self,
        slot: usize,
        view: StorageTexture<'_>,
        texel_bytes: u32,
        limit: u64,
    ) -> Result<()> {
        let (extent, tight, aligned, packing) =
            footprint(view, texel_bytes).ok_or(RenderError::InvalidCall)?;
        let limit = limit.min(u64::from(u32::MAX) * 4);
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
        let bytes = u64::from(rows) * u64::from(pitch);
        self.pitches[slot] = pitch;
        self.texel_bytes[slot] = texel_bytes;
        if let Some((group, used)) = self
            .sizes
            .iter_mut()
            .enumerate()
            .find(|(_, used)| bytes <= limit - **used)
        {
            self.groups[slot] = Some([group as u8, 1]);
            self.offsets[slot] = *used;
            self.page_rows[slot] = rows;
            *used += bytes;
            return Ok(());
        }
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
    metadata: wgpu::Buffer,
    planes: Vec<CopyRegion>,
    compact: Vec<transfer::Copy>,
    raw: Option<raw::Copies>,
}

struct CopyRegion {
    group: usize,
    offset: u64,
    texture: wgpu::Texture,
    extent: wgpu::Extent3d,
    pitch: u32,
    y: u32,
}

impl Arena {
    pub(super) fn new(
        renderer: &Renderer,
        plan: &Plan,
        views: &[Option<StorageTexture<'_>>; 8],
    ) -> Self {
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
        let mut metadata: Metadata = Default::default();
        let mut planes = Vec::new();
        let mut compact = Vec::new();
        let mut raw = Vec::new();
        for (slot, group) in plan.groups.into_iter().enumerate() {
            let Some([first, _]) = group else { continue };
            let view = views[slot].unwrap();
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
        let metadata = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D typed atomic UAV bounds and offsets"),
                contents: bytemuck::bytes_of(&metadata),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Self {
            raw: raw::Copies::new(
                &renderer.device,
                &renderer.compute.raw_atomic_transfers,
                &data,
                raw,
            ),
            data,
            metadata,
            planes,
            compact,
        }
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = wgpu::BindGroupEntry<'_>> {
        self.data
            .iter()
            .enumerate()
            .map(move |(group, data)| wgpu::BindGroupEntry {
                binding: STORAGE_TEXTURE_ATOMIC_DATA_BASE + group as u32,
                resource: data.as_entire_binding(),
            })
            .chain(std::iter::once(wgpu::BindGroupEntry {
                binding: STORAGE_TEXTURE_ATOMIC_METADATA,
                resource: self.metadata.as_entire_binding(),
            }))
    }

    pub(super) fn scratch_bytes(&self) -> u64 {
        self.data.iter().map(wgpu::Buffer::size).sum::<u64>()
            + self.metadata.size()
            + self.compact.len() as u64 * 16
            + self.raw.as_ref().map_or(0, raw::Copies::bytes)
    }

    pub(super) fn copy(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        for planes in &self.planes {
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
        (0..count)
            .map(move |group| {
                compute::buffer_layout(
                    STORAGE_TEXTURE_ATOMIC_DATA_BASE + group,
                    wgpu::BufferBindingType::Storage { read_only: false },
                    4,
                )
            })
            .chain((count != 0).then(|| {
                compute::buffer_layout(
                    STORAGE_TEXTURE_ATOMIC_METADATA,
                    wgpu::BufferBindingType::Uniform,
                    size_of::<Metadata>() as u64,
                )
            }))
    }
}
