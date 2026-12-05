use super::{
    Buffer, BufferUsage, Device, Error, FeatureLevel, ImmediateContext, Result, Texture2D,
    Texture3D, TextureBind, TextureResource, TextureStorage, TextureUsage,
};
use crate::graphics::{
    Renderer,
    modern::{BufferMemory, Predicate, TextureDimension},
    tiled::{TILE_BYTES, TileBufferCopy, TileImage, TileIndices, TileLayout, TileMemory, TilePool},
};
use std::rc::Rc;

pub use crate::graphics::tiled::{TileCoordinate, TileRange, TileRangeKind, TileRegion};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TileCopyDirection {
    BufferToTiles,
    TilesToBuffer,
}

pub enum TileCommand {
    UpdateMappings {
        resource: TextureResource,
        pool: Option<Buffer>,
        regions: Vec<(TileCoordinate, TileRegion)>,
        ranges: Vec<TileRange>,
        no_overwrite: bool,
    },
    CopyMappings {
        destination: TextureResource,
        destination_start: TileCoordinate,
        source: TextureResource,
        source_start: TileCoordinate,
        region: TileRegion,
        no_overwrite: bool,
    },
    CopyTiles {
        resource: TextureResource,
        start: TileCoordinate,
        region: TileRegion,
        buffer: Buffer,
        buffer_offset: u64,
        direction: TileCopyDirection,
        no_overwrite: bool,
    },
    UpdateTiles {
        resource: TextureResource,
        start: TileCoordinate,
        region: TileRegion,
        data: Rc<[u8]>,
        no_overwrite: bool,
    },
    ResizePool {
        pool: Buffer,
        bytes: u64,
    },
    Barrier {
        before: Option<TextureResource>,
        after: Option<TextureResource>,
    },
}

impl Device {
    pub fn tiled_resources_tier(&self) -> u32 {
        let cap = match self.feature_level() {
            Some(level) if level < FeatureLevel::Level11_0 => 0,
            Some(FeatureLevel::Level11_0) => 1,
            _ => 3,
        };
        self.2.tiled_resources_tier.min(cap)
    }

    pub(super) fn require_tiled_resources(&self, tier: u32) -> Result<()> {
        if self.tiled_resources_tier() < tier {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    pub fn supports_min_max_filtering(&self) -> bool {
        self.2.min_max_filtering && self.tiled_resources_tier() >= 2
    }

    pub(super) fn check_tiled_feedback(&self, used: bool) -> Result<()> {
        if used {
            self.require_tiled_resources(2)?;
        }
        Ok(())
    }

    pub fn check_tiled_multisample_quality_levels(&self, format: u32, samples: u32) -> Result<u32> {
        let dense = self.check_multisample_quality_levels(format, samples)?;
        let allowed = self.tiled_format_from_dxgi(format).is_some_and(|pixel| {
            self.supports_tiled_format(pixel) && tiled_samples(pixel, samples)
        });
        Ok(if allowed { dense } else { 0 })
    }

    pub(super) fn tiled_format_from_dxgi(
        &self,
        format: u32,
    ) -> Option<crate::graphics::PixelFormat> {
        super::queries::TEXTURE_FORMATS
            .iter()
            .find_map(|&(dxgi, pixel)| (dxgi == format).then_some(pixel))
            .or_else(|| {
                super::DepthTextureFormat::from_shader_or_resource_dxgi(format)
                    .map(super::DepthTextureFormat::pixel_format)
            })
            .or_else(|| {
                super::texture::ColorFamily::from_dxgi(format)
                    .map(super::texture::ColorFamily::storage_format)
            })
    }

    pub(super) fn supports_tiled_format(&self, pixel: crate::graphics::PixelFormat) -> bool {
        self.tiled_resources_tier() != 0
            && self.2.formats.supports_tiled(pixel)
            && TileLayout::texture([256, 256, 1], 1, 1, TextureDimension::D2, pixel, 1).is_some()
    }

    pub fn resource_tiling(&self, resource: &TextureResource) -> Result<Option<TileLayout>> {
        self.dxgi_device().check_live()?;
        let (owner, resource) = resource_owner_and_tiles(resource);
        if !self.same_object(&owner) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(resource.map(|resource| resource.layout().clone()))
    }

    pub fn make_tiled_texture_2d(&self, texture: &mut Texture2D) -> Result<()> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&texture.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let desc = texture.desc();
        let dimension = texture.dimension();
        let samples = texture.sample_count();
        let layers = texture.array_size();
        check_texture_desc(desc.usage, desc.bind)?;
        self.require_tiled_resources(1)?;
        if !self.supports_tiled_format(desc.format) || !tiled_samples(desc.format, samples) {
            return Err(Error::UNSUPPORTED);
        }
        let layout = TileLayout::texture_with_mip_alignment(
            [desc.width, desc.height, 1],
            desc.mip_levels,
            layers,
            dimension,
            desc.format,
            samples,
            self.tiled_resources_tier() == 1,
        )
        .ok_or(Error::INVALID_ARGUMENT)?;
        if layers > 1 && layout.packed_mips().packed_mips != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(allocation) = &mut texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let allocation = Rc::get_mut(allocation).ok_or(Error::INVALID_ARGUMENT)?;
        if allocation.shared.is_some()
            || allocation.gdi_compatible
            || !allocation
                .levels
                .iter()
                .all(crate::graphics::Image::can_attach_tiles)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let memory = TileMemory::new(layout);
        for (mip, images) in allocation
            .levels
            .chunks_exact_mut(layers as usize)
            .enumerate()
        {
            for (layer, image) in images.iter_mut().enumerate() {
                image
                    .attach_tiles(TileImage {
                        memory: memory.clone(),
                        subresource: mip as u32 + layer as u32 * desc.mip_levels,
                        z: 0,
                    })
                    .map_err(super::texture::image_error)?;
            }
        }
        Ok(())
    }

    pub fn make_tiled_texture_3d(&self, texture: &mut Texture3D) -> Result<()> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&texture.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let desc = texture.desc();
        check_texture_desc(desc.usage, desc.bind)?;
        let layout = TileLayout::texture(
            [desc.width, desc.height, desc.depth],
            desc.mip_levels,
            1,
            TextureDimension::D3,
            desc.format,
            1,
        )
        .ok_or(Error::INVALID_ARGUMENT)?;
        self.require_tiled_resources(3)?;
        if !self.supports_tiled_format(desc.format) {
            return Err(Error::UNSUPPORTED);
        }
        let allocation = Rc::get_mut(&mut texture.1).ok_or(Error::INVALID_ARGUMENT)?;
        if !allocation
            .levels
            .iter()
            .all(crate::graphics::Image::can_attach_tiles)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let memory = TileMemory::new(layout);
        let mut images = allocation.levels.iter_mut();
        for mip in 0..desc.mip_levels {
            for z in 0..(desc.depth >> mip).max(1) {
                images
                    .next()
                    .unwrap()
                    .attach_tiles(TileImage {
                        memory: memory.clone(),
                        subresource: mip,
                        z,
                    })
                    .map_err(super::texture::image_error)?;
            }
        }
        Ok(())
    }
}

fn check_texture_desc(usage: TextureUsage, bind: TextureBind) -> Result<()> {
    let valid = TextureBind::SHADER_RESOURCE
        | TextureBind::RENDER_TARGET
        | TextureBind::DEPTH_STENCIL
        | TextureBind::UNORDERED_ACCESS;
    if usage != TextureUsage::Default || !valid.contains(bind) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(())
}

fn tiled_samples(format: crate::graphics::PixelFormat, samples: u32) -> bool {
    samples == 1 || samples == 4 && format.block_extent() == 1 && format.block_bytes() < 16
}

fn resource_owner_and_tiles(resource: &TextureResource) -> (Device, Option<&TileMemory>) {
    match resource {
        TextureResource::Buffer(buffer) => (buffer.device(), buffer.1.memory.tiled_resource()),
        TextureResource::Texture1D(texture) => (texture.device(), None),
        TextureResource::Texture2D(texture) => (
            texture.device(),
            texture.image().tiled_resource().map(|tile| &tile.memory),
        ),
        TextureResource::Texture3D(texture) => (
            texture.device(),
            texture
                .1
                .levels
                .first()
                .and_then(|image| image.tiled_resource())
                .map(|tile| &tile.memory),
        ),
    }
}

fn check_tiled_resource(device: &Device, resource: &TextureResource) -> Result<TileMemory> {
    let (owner, memory) = resource_owner_and_tiles(resource);
    if !device.same_object(&owner) {
        return Err(Error::INVALID_ARGUMENT);
    }
    memory.cloned().ok_or(Error::INVALID_ARGUMENT)
}

fn check_pool(device: &Device, buffer: &Buffer) -> Result<TilePool> {
    if !device.same_object(&buffer.device()) {
        return Err(Error::INVALID_ARGUMENT);
    }
    buffer
        .1
        .memory
        .tile_pool()
        .cloned()
        .ok_or(Error::INVALID_ARGUMENT)
}

fn indices(
    memory: &TileMemory,
    start: TileCoordinate,
    region: TileRegion,
    packed: bool,
) -> Result<TileIndices> {
    memory
        .layout()
        .region(start, region, packed)
        .ok_or(Error::INVALID_ARGUMENT)
}

fn tile_bytes(count: usize) -> Result<u64> {
    u64::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(u64::from(TILE_BYTES)))
        .ok_or(Error::INVALID_ARGUMENT)
}

impl TileCommand {
    pub(super) fn validate_device(&self, device: &Device) -> Result<()> {
        device.dxgi_device().check_live()?;
        device.require_tiled_resources(1)?;
        match self {
            Self::UpdateMappings {
                resource,
                pool,
                regions,
                ranges,
                ..
            } => {
                let memory = check_tiled_resource(device, resource)?;
                if let Some(pool) = pool {
                    check_pool(device, pool)?;
                }
                let total = regions.iter().try_fold(0usize, |count, &(start, region)| {
                    let region = indices(&memory, start, region, true)?;
                    count
                        .checked_add(region.len())
                        .ok_or(Error::INVALID_ARGUMENT)
                })?;
                let mapped = ranges.iter().try_fold(0usize, |total, range| {
                    if pool.is_none()
                        && matches!(
                            range.kind,
                            TileRangeKind::Sequential { .. } | TileRangeKind::Reuse { .. }
                        )
                    {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    total
                        .checked_add(range.count as usize)
                        .ok_or(Error::INVALID_ARGUMENT)
                })?;
                if total == 0 || mapped != total {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Self::CopyMappings {
                destination,
                destination_start,
                source,
                source_start,
                region,
                ..
            } => {
                let destination = check_tiled_resource(device, destination)?;
                let source = check_tiled_resource(device, source)?;
                indices(&destination, *destination_start, *region, true)?;
                indices(&source, *source_start, *region, true)?;
            }
            Self::CopyTiles {
                resource,
                start,
                region,
                buffer,
                buffer_offset,
                direction,
                ..
            } => {
                let memory = check_tiled_resource(device, resource)?;
                let count = indices(&memory, *start, *region, false)?.len();
                if !device.same_object(&buffer.device())
                    || buffer.1.memory.tile_pool().is_some()
                    || buffer.1.memory.tiled_resource().is_some()
                    || *direction == TileCopyDirection::TilesToBuffer
                        && matches!(
                            buffer.desc().usage,
                            BufferUsage::Immutable | BufferUsage::Dynamic
                        )
                    || !buffer_offset.is_multiple_of(u64::from(TILE_BYTES))
                    || buffer_offset
                        .checked_add(tile_bytes(count)?)
                        .is_none_or(|end| end > u64::from(buffer.desc().byte_width))
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Self::UpdateTiles {
                resource,
                start,
                region,
                data,
                ..
            } => {
                let memory = check_tiled_resource(device, resource)?;
                let count = indices(&memory, *start, *region, false)?.len();
                if tile_bytes(count)? != data.len() as u64 {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Self::ResizePool { pool, bytes } => {
                check_pool(device, pool)?;
                if !bytes.is_multiple_of(u64::from(TILE_BYTES))
                    || bytes / u64::from(TILE_BYTES) > u64::from(u32::MAX)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Self::Barrier { before, after } => {
                for resource in before.iter().chain(after) {
                    let (owner, _) = resource_owner_and_tiles(resource);
                    if !device.same_object(&owner) {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                }
            }
        }
        Ok(())
    }
}

impl ImmediateContext {
    pub fn execute_tile_command(
        &self,
        renderer: &mut impl Renderer,
        command: &TileCommand,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        command.validate_device(&self.0)?;
        let predicate = if matches!(
            command,
            TileCommand::ResizePool { .. } | TileCommand::Barrier { .. }
        ) {
            None
        } else {
            let active = self.active_predication()?;
            match active.as_ref().and_then(Predicate::known_passes) {
                Some(Ok(false)) => return Ok(()),
                Some(Err(error)) => return Err(self.0.render_error(error)),
                Some(Ok(true)) => None,
                None => active,
            }
        };
        match command {
            TileCommand::UpdateMappings {
                resource,
                pool,
                regions,
                ranges,
                no_overwrite,
            } => {
                let memory = check_tiled_resource(&self.0, resource)?;
                let mut prepared = Vec::new();
                prepared
                    .try_reserve_exact(regions.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for &(start, region) in regions {
                    prepared.push(indices(&memory, start, region, true)?);
                }
                let pool = pool
                    .as_ref()
                    .map(|pool| check_pool(&self.0, pool))
                    .transpose()?;
                if !no_overwrite {
                    renderer
                        .submit_pending()
                        .map_err(|e| self.0.render_error(e))?;
                }
                memory
                    .update(pool.as_ref(), prepared, ranges, predicate.as_ref())
                    .map_err(|e| self.0.render_error(e))?;
            }
            TileCommand::CopyMappings {
                destination,
                destination_start,
                source,
                source_start,
                region,
                no_overwrite,
            } => {
                let destination = check_tiled_resource(&self.0, destination)?;
                let source = check_tiled_resource(&self.0, source)?;
                let to = indices(&destination, *destination_start, *region, true)?;
                let from = indices(&source, *source_start, *region, true)?;
                if !no_overwrite {
                    renderer
                        .submit_pending()
                        .map_err(|e| self.0.render_error(e))?;
                }
                destination
                    .copy_mappings(to, &source, from, predicate.as_ref())
                    .map_err(|e| self.0.render_error(e))?;
            }
            TileCommand::CopyTiles {
                resource,
                start,
                region,
                buffer,
                buffer_offset,
                direction,
                ..
            } => {
                if buffer.1.is_mapped() {
                    return Err(Error::INVALID_CALL);
                }
                let memory = check_tiled_resource(&self.0, resource)?;
                let tiles = indices(&memory, *start, *region, false)?;
                let linear = &buffer.1.memory;
                let zero = BufferMemory::zeroed(TILE_BYTES);
                let mut copies = Vec::new();
                copies
                    .try_reserve_exact(tiles.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for (index, tile) in tiles.enumerate() {
                    let offset = u32::try_from(*buffer_offset + tile_bytes(index)?)
                        .map_err(|_| Error::INVALID_ARGUMENT)?;
                    let accesses = memory.accesses(tile);
                    copies
                        .try_reserve(accesses.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    for access in accesses {
                        let ((source, source_offset), (destination, destination_offset)) =
                            match direction {
                                TileCopyDirection::BufferToTiles => {
                                    let Some(page) = access.memory else {
                                        continue;
                                    };
                                    ((linear.clone(), offset), (page, 0))
                                }
                                TileCopyDirection::TilesToBuffer => (
                                    (access.memory.unwrap_or_else(|| zero.clone()), 0),
                                    (linear.clone(), offset),
                                ),
                            };
                        copies.push(TileBufferCopy {
                            source,
                            source_offset,
                            destination,
                            destination_offset,
                            size: TILE_BYTES,
                            predicates: access.predicates,
                        });
                    }
                }
                renderer
                    .copy_tile_buffers(&copies, predicate.as_ref())
                    .map_err(|e| self.0.render_error(e))?;
                if *direction == TileCopyDirection::TilesToBuffer {
                    self.context_state().buffer_updated(&buffer.1);
                }
            }
            TileCommand::UpdateTiles {
                resource,
                start,
                region,
                data,
                ..
            } => {
                let memory = check_tiled_resource(&self.0, resource)?;
                let mut tiles = indices(&memory, *start, *region, false)?;
                let mut copies = Vec::new();
                copies
                    .try_reserve_exact(16)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for chunk in data.chunks((16 * TILE_BYTES) as usize) {
                    copies.clear();
                    let source = BufferMemory::new(Rc::from(chunk));
                    for (index, tile) in tiles
                        .by_ref()
                        .take(chunk.len() / TILE_BYTES as usize)
                        .enumerate()
                    {
                        let accesses = memory.accesses(tile);
                        copies
                            .try_reserve(accesses.len())
                            .map_err(|_| Error::OUT_OF_MEMORY)?;
                        for access in accesses {
                            if let Some(page) = access.memory {
                                copies.push(TileBufferCopy {
                                    source: source.clone(),
                                    source_offset: index as u32 * TILE_BYTES,
                                    destination: page,
                                    destination_offset: 0,
                                    size: TILE_BYTES,
                                    predicates: access.predicates,
                                });
                            }
                        }
                    }
                    renderer
                        .copy_tile_buffers(&copies, predicate.as_ref())
                        .map_err(|e| self.0.render_error(e))?;
                }
            }
            TileCommand::ResizePool { pool, bytes } => {
                let pool = check_pool(&self.0, pool)?;
                renderer
                    .submit_pending()
                    .map_err(|e| self.0.render_error(e))?;
                pool.resize(*bytes).map_err(|e| self.0.render_error(e))?;
            }
            TileCommand::Barrier { .. } => renderer
                .submit_pending()
                .map_err(|e| self.0.render_error(e))?,
        }
        Ok(())
    }
}
