use super::super::{
    CommandList, QueueType, ResourceState as S, commands::Command, state::GroupStates,
    texture::Color,
};
use super::{Buffer, Error, Reserved, Result, TileCoordinate, TileIndices, TileMemory, TileRegion};
use crate::graphics::{BlitCompletion, Renderer, modern::Predicate, tiled::TILE_BYTES};
use std::{ops::Range, rc::Rc};

enum Target {
    Buffer(Buffer),
    Texture(Vec<Rc<Color>>),
}

pub(in crate::direct3d::d3d12) struct Transfer {
    target: Target,
    memory: TileMemory,
    tiles: TileIndices,
    buffer: Buffer,
    bytes: Range<u32>,
    to_tiles: bool,
}

impl Reserved<'_> {
    fn target(
        self,
        start: TileCoordinate,
        region: TileRegion,
        tiles: &TileIndices,
    ) -> Result<Target> {
        let texture = match self {
            Self::Buffer(buffer) => return Ok(Target::Buffer(buffer.clone())),
            Self::Texture(texture) => texture,
        };
        let shape = texture.layout();
        let layout = self.layout()?;
        let mut planes = Vec::new();
        let mut index = start.subresource;
        if let Some([_, _, depth]) = region.box_size {
            // A 3D mip has a single state. A box through a texture array
            // advances by one complete mip chain per slice.
            let layers = if shape.dimension == 4 { 1 } else { depth };
            planes
                .try_reserve_exact(layers as usize)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for layer in 0..layers {
                planes.push(texture.subresource(index + layer * shape.mips)?.color);
            }
        } else {
            let last = tiles
                .clone()
                .nth(tiles.len() - 1)
                .ok_or(Error::INVALID_ARGUMENT)?;
            loop {
                let sub = layout
                    .subresource_tiling(index)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                if sub.first_tile > last {
                    break;
                }
                planes.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                planes.push(texture.subresource(index)?.color);
                index += 1;
                if index == shape.count() {
                    break;
                }
            }
        }
        Ok(Target::Texture(planes))
    }
}

impl CommandList {
    /// Copy complete standard tiles. The virtual region is fixed at record
    /// time while the page addresses are resolved on the executing queue.
    pub fn copy_tiles(
        &mut self,
        resource: Reserved<'_>,
        start: TileCoordinate,
        region: TileRegion,
        linear: &Buffer,
        offset: u64,
        to_tiles: bool,
    ) {
        self.record((|| {
            let memory = resource.checked(self.device())?;
            if self.kind() == QueueType::Bundle
                || !self.device().same_device(linear.device())
                || linear.memory().tiled_resource().is_some()
                || !offset.is_multiple_of(u64::from(TILE_BYTES))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let tiles = memory
                .layout()
                .region(start, region, false)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let size = (tiles.len() as u32)
                .checked_mul(TILE_BYTES)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let offset = linear.offset(
                offset.try_into().map_err(|_| Error::INVALID_ARGUMENT)?,
                size,
            )?;
            Ok(Command::CopyTiles(Box::new(Transfer {
                target: resource.target(start, region, &tiles)?,
                memory: memory.clone(),
                tiles,
                buffer: linear.clone(),
                bytes: offset..offset + size,
                to_tiles,
            })))
        })());
    }
}

impl Transfer {
    pub(in crate::direct3d::d3d12) fn preflight<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
    ) -> Result<()> {
        let (linear, tiled) = if self.to_tiles {
            (S::COPY_SOURCE, S::COPY_DEST)
        } else {
            (S::COPY_DEST, S::COPY_SOURCE)
        };
        states.access_buffer_range(&self.buffer, linear, self.bytes.clone())?;
        match &self.target {
            Target::Buffer(b) => states.access_buffer(b, tiled),
            Target::Texture(planes) => {
                for tracker in planes.iter().flat_map(|plane| plane.trackers()) {
                    states.access(tracker, tiled)?;
                }
                Ok(())
            }
        }
    }
    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        let copies = self.memory.copies(
            self.tiles.clone(),
            self.buffer.memory(),
            self.bytes.start.into(),
            self.to_tiles,
        )?;
        renderer.copy_tile_buffers(&copies, predicate)?;
        if !self.to_tiles {
            self.buffer
                .publish_mapped(renderer, self.bytes.clone(), deliver)?;
        }
        Ok(())
    }
}
