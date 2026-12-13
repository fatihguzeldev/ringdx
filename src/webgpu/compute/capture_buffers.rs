use super::{
    BoundBuffer, Renderer, Result, aligned_storage_copy_range, storage_copy_range,
    storage_range_at_alignment,
};
use crate::{
    graphics::{RenderError, modern::StorageView},
    shaders::dxbc::{
        BUFFER_SRV_PAGE_EDGE as PAGE_EDGE, CAPTURE_SRV_ARENA_BINDING, ResourceStage, StorageUse,
    },
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

mod sparse;

pub(in crate::webgpu) struct Arena {
    backing: Backing,
    size: u64,
    copies: Vec<Copy>,
    directory: Option<Box<sparse::Table>>,
}

enum Backing {
    Buffer(wgpu::Buffer),
    Texture(Paged),
}

#[derive(Clone)]
pub(super) struct Paged {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

const PAGE_WORDS: u64 = PAGE_EDGE as u64 * PAGE_EDGE as u64;

pub(in crate::webgpu) fn sampled_limits(
    limits: &wgpu::Limits,
    paged: bool,
) -> Cow<'_, wgpu::Limits> {
    if paged {
        Cow::Owned(wgpu::Limits {
            max_sampled_textures_per_shader_stage: limits
                .max_sampled_textures_per_shader_stage
                .saturating_sub(1),
            ..limits.clone()
        })
    } else {
        Cow::Borrowed(limits)
    }
}

pub(in crate::webgpu) fn texture_layout(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Uint,
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

pub(in crate::webgpu) fn requires_individual_paging(
    declarations: impl Iterator<Item = StorageUse>,
    views: &[Option<StorageView>],
    limits: &wgpu::Limits,
) -> bool {
    let alignment = u64::from(limits.min_storage_buffer_offset_alignment);
    declarations
        .filter_map(|entry| views.get(entry.slot as usize)?.as_ref())
        .any(|view| {
            view.buffer.tiled_resource().is_some()
                || aligned_storage_copy_range(view, alignment).1
                    > limits.max_storage_buffer_binding_size
        })
}

pub(in crate::webgpu) fn has_tiled_reads(
    declarations: impl Iterator<Item = StorageUse>,
    views: &[Option<StorageView>],
) -> bool {
    declarations
        .filter_map(|entry| views.get(entry.slot as usize)?.as_ref())
        .any(|view| view.buffer.tiled_resource().is_some())
}

pub(in crate::webgpu) fn requires_paging(
    declarations: impl Iterator<Item = StorageUse>,
    views: &[Option<StorageView>],
    limits: &wgpu::Limits,
) -> bool {
    let mut seen = HashSet::new();
    let mut size = 0;
    let limit = limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size);
    for view in declarations.filter_map(|entry| views.get(entry.slot as usize)?.as_ref()) {
        // Resident graphics stages also consider a packed linear arena.
        // Even a tiny page directory needs the paged shader and backing.
        if view.buffer.tiled_resource().is_some() {
            return true;
        }
        let (offset, bytes) = storage_copy_range(view);
        if seen.insert((view.buffer.id(), offset, bytes)) {
            size += bytes;
            if size > limit {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::webgpu) enum Paging {
    Disabled,
    WhenNeeded,
    Required,
}

struct Copy {
    source: wgpu::Buffer,
    offset: u64,
    destination: u64,
    size: u64,
}

impl Arena {
    pub(in crate::webgpu) fn entry(&self) -> wgpu::BindGroupEntry<'_> {
        let resource = match &self.backing {
            Backing::Buffer(buffer) => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: 0,
                size: wgpu::BufferSize::new(self.size),
            }),
            Backing::Texture(paged) => wgpu::BindingResource::TextureView(&paged.view),
        };
        wgpu::BindGroupEntry {
            binding: CAPTURE_SRV_ARENA_BINDING,
            resource,
        }
    }

    pub(super) fn binding(&self) -> Option<BoundBuffer> {
        Some(BoundBuffer {
            binding: CAPTURE_SRV_ARENA_BINDING,
            buffer: self.buffer()?.clone(),
            offset: 0,
            size: self.size,
        })
    }

    pub(in crate::webgpu) fn buffer(&self) -> Option<&wgpu::Buffer> {
        match &self.backing {
            Backing::Buffer(buffer) => Some(buffer),
            Backing::Texture(_) => None,
        }
    }

    pub(in crate::webgpu) fn texture(&self) -> Option<&wgpu::TextureView> {
        match &self.backing {
            Backing::Buffer(_) => None,
            Backing::Texture(paged) => Some(&paged.view),
        }
    }

    pub(in crate::webgpu) fn gather(&self, encoder: &mut wgpu::CommandEncoder) {
        if let (Some(table), Backing::Texture(paged)) = (&self.directory, &self.backing) {
            let entries = table.directory.resolve(encoder);
            copy_buffer_words_to_pages(
                encoder,
                entries,
                0,
                &paged.texture,
                table.offset,
                entries.size(),
            );
        }
        for copy in &self.copies {
            match &self.backing {
                Backing::Buffer(buffer) => encoder.copy_buffer_to_buffer(
                    &copy.source,
                    copy.offset,
                    buffer,
                    copy.destination,
                    copy.size,
                ),
                Backing::Texture(paged) => copy_buffer_words_to_pages(
                    encoder,
                    &copy.source,
                    copy.offset,
                    &paged.texture,
                    copy.destination,
                    copy.size,
                ),
            }
        }
    }
}

pub(in crate::webgpu) fn copy_buffer_words_to_pages(
    encoder: &mut wgpu::CommandEncoder,
    source: &wgpu::Buffer,
    mut offset: u64,
    target: &wgpu::Texture,
    destination: u64,
    size: u64,
) {
    let mut first = destination / 4;
    let mut left = size / 4;
    while left != 0 {
        let x = (first % u64::from(PAGE_EDGE)) as u32;
        let y = ((first % PAGE_WORDS) / u64::from(PAGE_EDGE)) as u32;
        let layer = (first / PAGE_WORDS) as u32;
        let (width, rows) = if x == 0 && left >= u64::from(PAGE_EDGE) {
            (
                PAGE_EDGE,
                (left / u64::from(PAGE_EDGE)).min(u64::from(PAGE_EDGE - y)) as u32,
            )
        } else {
            (left.min(u64::from(PAGE_EDGE - x)) as u32, 1)
        };
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: source,
                layout: wgpu::TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: (rows > 1).then_some(PAGE_EDGE * 4),
                    rows_per_image: None,
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        let words = u64::from(width) * u64::from(rows);
        offset += words * 4;
        first += words;
        left -= words;
    }
}

impl Renderer {
    pub(in crate::webgpu) fn compute_buffer_arena(
        &mut self,
        stage: ResourceStage,
        declarations: impl Iterator<Item = StorageUse>,
        views: &[Option<StorageView>],
        constants: Vec<(wgpu::Buffer, u64)>,
        bounds: &mut [[u32; 4]],
        paging: Paging,
    ) -> Result<Arena> {
        let mut copies = Vec::with_capacity(constants.len());
        let mut packed = HashMap::new();
        let mut sparse_views = Vec::new();
        let limit = self
            .limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size);
        let mut bytes = 0u64;
        for (source, size) in constants {
            copies.push(Copy {
                source,
                offset: 0,
                destination: bytes,
                size,
            });
            bytes += size;
        }
        for declaration in declarations {
            let slot = declaration.slot as usize;
            let Some(view) = views.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let (offset, size, mut range) =
                storage_range_at_alignment(view, declaration.access, 4)?;
            if let Some(tiles) = view.buffer.tiled_resource() {
                if paging == Paging::Disabled {
                    return Err(RenderError::Unsupported);
                }
                let size = if let Some(words) = view.buffer.indexed_words() {
                    if view.offset != 0
                        || view.size != view.buffer.size()
                        || view.typed_format.is_some()
                    {
                        return Err(RenderError::InvalidCall);
                    }
                    range[1] = words;
                    u64::from(words) * 4
                } else {
                    size
                };
                sparse_views
                    .try_reserve(1)
                    .map_err(|_| RenderError::OutOfMemory)?;
                sparse_views.push(sparse::View {
                    tiles,
                    buffer: view.buffer.id(),
                    offset,
                    size,
                    slot,
                    bounds: range,
                });
                continue;
            }
            let key = (view.buffer.id(), offset, size);
            if let Some(&existing) = packed.get(&key) {
                range[0] = existing;
                bounds[slot] = range;
                continue;
            }
            let next = bytes + size;
            if next > u64::from(sparse::ADDRESS_FLAG) * 4 {
                return Err(RenderError::Unsupported);
            }
            range[0] = (bytes / 4) as u32;
            packed.insert(key, range[0]);
            bounds[slot] = range;
            copies.push(Copy {
                source: self.realize_buffer_memory(&view.buffer)?,
                offset,
                destination: bytes,
                size,
            });
            bytes = next;
        }
        let sparse = !sparse_views.is_empty();
        let directory = sparse
            .then(|| sparse::capture(self, &sparse_views, &mut bytes, &mut copies, bounds))
            .transpose()?
            .map(Box::new);
        let bytes = bytes.max(4);
        if CAPTURE_SRV_ARENA_BINDING >= self.limits.max_bindings_per_bind_group {
            return Err(RenderError::Unsupported);
        }
        let lane = match stage {
            ResourceStage::Compute => 0,
            ResourceStage::Geometry => 1,
            ResourceStage::Hull => 2,
            ResourceStage::Domain => 3,
            ResourceStage::Pixel => 4,
            ResourceStage::Vertex => 5,
        };
        if sparse || bytes > limit || paging == Paging::Required {
            let layers = (bytes / 4).div_ceil(PAGE_WORDS) as u32;
            let height = (bytes / 4)
                .div_ceil(u64::from(PAGE_EDGE))
                .min(u64::from(PAGE_EDGE)) as u32;
            if paging == Paging::Disabled
                || self.limits.max_texture_dimension_2d < PAGE_EDGE
                || layers > self.limits.max_texture_array_layers
            {
                return Err(RenderError::Unsupported);
            }
            let scratch = &mut self.compute.paged_buffer_srvs[lane];
            if scratch.as_ref().is_none_or(|paged| {
                paged.texture.depth_or_array_layers() < layers || paged.texture.height() < height
            }) {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Direct3D paged buffer SRVs"),
                    size: wgpu::Extent3d {
                        width: PAGE_EDGE,
                        height,
                        depth_or_array_layers: layers,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R32Uint,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                });
                *scratch = Some(Paged { texture, view });
            }
            return Ok(Arena {
                backing: Backing::Texture(scratch.as_ref().unwrap().clone()),
                size: bytes,
                copies,
                directory,
            });
        }
        let scratch = &mut self.compute.buffer_srvs[lane];
        if scratch.as_ref().is_none_or(|buffer| buffer.size() < bytes) {
            *scratch = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D compute buffer SRV arena"),
                size: bytes.next_power_of_two().min(limit & !3),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        Ok(Arena {
            backing: Backing::Buffer(scratch.as_ref().unwrap().clone()),
            size: bytes,
            copies,
            directory: None,
        })
    }
}
