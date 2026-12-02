use super::super::super::{Renderer, Result, compute, image};
use crate::{
    graphics::{RenderError, modern::StorageTexture},
    shaders::dxbc::{STORAGE_TEXTURE_ATOMIC_DATA_BASE, STORAGE_TEXTURE_ATOMIC_METADATA},
};
use wgpu::util::DeviceExt;

mod transfer;
pub(in crate::webgpu::compute) use transfer::TransferCache;

// Each shader slot gets a shape/pitch vector followed by its word offset.
type Metadata = [[u32; 4]; 16];
pub(super) type Groups = [Option<u8>; 8];

#[derive(Default)]
pub(super) struct Plan {
    pub(super) groups: Groups,
    offsets: [u64; 8],
    pitches: [u32; 8],
    sizes: [u64; 8],
}

impl Plan {
    pub(super) fn add(&mut self, slot: usize, view: StorageTexture<'_>, limit: u64) -> Result<()> {
        let (extent, tight, aligned) = footprint(view).ok_or(RenderError::InvalidCall)?;
        let limit = limit.min(u64::from(u32::MAX) * 4);
        let rows = u64::from(extent.height) * view.images.len() as u64;
        let pitch = if rows <= limit / u64::from(aligned) {
            aligned
        } else {
            tight
        };
        let bytes = rows
            .checked_mul(u64::from(pitch))
            .ok_or(RenderError::Unsupported)?;
        let (group, used) = self
            .sizes
            .iter_mut()
            .enumerate()
            .find(|(_, used)| bytes <= limit.saturating_sub(**used))
            .ok_or(RenderError::Unsupported)?;
        self.groups[slot] = Some(group as u8);
        self.offsets[slot] = *used;
        self.pitches[slot] = pitch;
        *used += bytes;
        Ok(())
    }

    pub(super) fn count(&self) -> u32 {
        self.sizes.iter().take_while(|size| **size != 0).count() as u32
    }
}

fn footprint(view: StorageTexture<'_>) -> Option<(wgpu::Extent3d, u32, u32)> {
    let head = view.images.first()?;
    let extent = image::extent(head.width(), head.height());
    let tight = extent.width.checked_mul(4)?;
    let aligned = tight.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)?;
    Some((extent, tight, aligned))
}

pub(super) struct Arena {
    data: Vec<wgpu::Buffer>,
    metadata: wgpu::Buffer,
    planes: Vec<Planes>,
    compact: Vec<transfer::Copy>,
}

struct Planes {
    group: usize,
    offset: u64,
    textures: Vec<wgpu::Texture>,
    extent: wgpu::Extent3d,
    pitch: u32,
}

impl Arena {
    pub(super) fn new(
        renderer: &Renderer,
        plan: &Plan,
        views: &[Option<StorageTexture<'_>>; 8],
    ) -> Self {
        let data: Vec<_> = plan.sizes[..plan.count() as usize]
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
        for (slot, group) in plan.groups.into_iter().enumerate() {
            let Some(group) = group else { continue };
            let view = views[slot].unwrap();
            let (extent, _, aligned) = footprint(view).unwrap();
            let pitch = plan.pitches[slot];
            let offset = plan.offsets[slot];
            let group = usize::from(group);
            metadata[slot * 2] = [
                extent.width,
                extent.height,
                view.images.len() as u32,
                pitch / 4,
            ];
            metadata[slot * 2 + 1][0] = (offset / 4) as u32;
            let textures = view
                .images
                .iter()
                .map(|image| &renderer.images[&image.id()].gpu.texture);
            if pitch == aligned {
                planes.push(Planes {
                    group,
                    offset,
                    textures: textures.cloned().collect(),
                    extent,
                    pitch,
                });
            } else {
                let plane_words = extent.height * (pitch / 4);
                for (layer, texture) in textures.enumerate() {
                    compact.push(transfer::Copy::new(
                        &renderer.device,
                        &renderer.compute.atomic_transfers,
                        &data[group],
                        texture,
                        [
                            extent.width,
                            extent.height,
                            0,
                            (offset / 4) as u32 + plane_words * layer as u32,
                        ],
                    ));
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
    }

    pub(super) fn copy(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        for planes in &self.planes {
            let plane_bytes = u64::from(planes.pitch) * u64::from(planes.extent.height);
            for (layer, texture) in planes.textures.iter().enumerate() {
                let buffer = wgpu::TexelCopyBufferInfo {
                    buffer: &self.data[planes.group],
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: planes.offset + plane_bytes * layer as u64,
                        bytes_per_row: Some(planes.pitch),
                        rows_per_image: None,
                    },
                };
                if copy_in {
                    encoder.copy_texture_to_buffer(texture.as_image_copy(), buffer, planes.extent);
                } else {
                    encoder.copy_buffer_to_texture(buffer, texture.as_image_copy(), planes.extent);
                }
            }
        }
        transfer::Copy::encode_all(&self.compact, encoder, copy_in);
    }

    pub(super) fn layout(groups: &Groups) -> impl Iterator<Item = wgpu::BindGroupLayoutEntry> {
        let count = groups
            .iter()
            .flatten()
            .max()
            .map_or(0, |max| u32::from(*max) + 1);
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
