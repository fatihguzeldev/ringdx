//! Reserved resources keep the virtual layout, while queue records and page
//! bindings retain the physical heap. No record holds a Device or CommandQueue.
mod transfer;
use super::{Buffer, BufferHeap, CommandQueue, Error, Result, Texture, TextureHeap};
use crate::graphics::tiled::{
    TileCoordinate, TileIndices, TileLayout, TileMemory, TilePool, TileRange, TileRegion, TileUsage,
};
use std::cell::RefCell;
pub(super) use transfer::Transfer;

#[derive(Default)]
pub(super) struct HeapTiles(RefCell<Option<TilePool>>);

impl HeapTiles {
    pub(super) fn pool(
        &self,
        bytes: u64,
        lease: &std::rc::Rc<crate::graphics::AllocationCharge>,
        flags: u32,
    ) -> Result<TilePool> {
        let mut pool = self.0.borrow_mut();
        if let Some(pool) = &*pool {
            return Ok(pool.clone());
        }
        let usage = TileUsage {
            buffers: flags & 4 == 0,
            textures: flags & 0x80 == 0,
            attachments: flags & 0x40 == 0,
        };
        let created = TilePool::with_lease(bytes, Some(lease.clone()), usage)
            .ok_or(Error::INVALID_ARGUMENT)?;
        *pool = Some(created.clone());
        Ok(created)
    }

    // A placed allocation and sparse pages have different physical backings.
    // Allow repurposing once no mapping or queued update still holds the heap.
    pub(super) fn prepare_placement(&self) -> Result<()> {
        let mut pool = self.0.borrow_mut();
        if pool.as_ref().is_some_and(TilePool::has_bindings) {
            return Err(Error::UNSUPPORTED);
        }
        *pool = None;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Reserved<'a> {
    Buffer(&'a Buffer),
    Texture(&'a Texture),
}

pub enum TileHeap<'a> {
    Buffers(&'a BufferHeap),
    Textures(&'a TextureHeap),
}

impl<'a> Reserved<'a> {
    fn memory(self) -> Result<&'a TileMemory> {
        match self {
            Self::Buffer(b) => b.memory().tiled_resource(),
            Self::Texture(t) => t.color.image.tiled_resource().map(|tile| &tile.memory),
        }
        .ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn layout(self) -> Result<&'a TileLayout> {
        Ok(self.memory()?.layout())
    }
    fn checked(self, device: &crate::dxgi::Device) -> Result<&'a TileMemory> {
        device.check_live()?;
        let (owner, state) = match self {
            Self::Buffer(b) => (b.device(), b.tracking()),
            Self::Texture(t) => (t.dxgi_device(), &t.color.tracking),
        };
        if state.ownership().exclusive() {
            return Err(Error::INVALID_CALL);
        }
        if !owner.same_device(device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.memory()
    }
}

pub(super) enum Mapping {
    Update {
        resource: TileMemory,
        pool: Option<TilePool>,
        regions: Vec<TileIndices>,
        ranges: Vec<TileRange>,
    },
    Copy {
        destination: TileMemory,
        to: TileIndices,
        source: TileMemory,
        from: TileIndices,
    },
}

impl Mapping {
    pub(super) fn apply(self) -> Result<()> {
        match self {
            Self::Update {
                resource,
                pool,
                regions,
                ranges,
            } => {
                resource.update(pool.as_ref(), regions, &ranges, None)?;
            }
            Self::Copy {
                destination,
                to,
                source,
                from,
            } => {
                destination.copy_mappings(to, &source, from, None)?;
            }
        }
        Ok(())
    }
}

impl CommandQueue {
    pub fn update_tile_mappings(
        &self,
        resource: Reserved<'_>,
        regions: &[(TileCoordinate, TileRegion)],
        heap: Option<TileHeap<'_>>,
        ranges: Vec<TileRange>,
    ) -> Result<()> {
        let memory = resource.checked(self.device().dxgi_device())?;
        let mut indices = Vec::new();
        indices
            .try_reserve_exact(regions.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for &(start, region) in regions {
            indices.push(
                memory
                    .layout()
                    .region(start, region, true)
                    .ok_or(Error::INVALID_ARGUMENT)?,
            );
        }
        let pool = match heap {
            None => None,
            Some(TileHeap::Buffers(heap)) => Some(heap.tile_pool(self.device())?),
            Some(TileHeap::Textures(heap)) => Some(heap.tile_pool(self.device())?),
        };
        memory
            .validate_update(pool.as_ref(), &indices, &ranges)
            .map_err(|_| Error::INVALID_ARGUMENT)?;
        self.enqueue_mapping(Mapping::Update {
            resource: memory.clone(),
            pool,
            regions: indices,
            ranges,
        })
    }

    pub fn copy_tile_mappings(
        &self,
        destination: Reserved<'_>,
        to: TileCoordinate,
        source: Reserved<'_>,
        from: TileCoordinate,
        region: TileRegion,
    ) -> Result<()> {
        let destination = destination.checked(self.device().dxgi_device())?;
        let source = source.checked(self.device().dxgi_device())?;
        let to = destination
            .layout()
            .region(to, region, true)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let from = source
            .layout()
            .region(from, region, true)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if to.len() != from.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.enqueue_mapping(Mapping::Copy {
            destination: destination.clone(),
            to,
            source: source.clone(),
            from,
        })
    }
}
