use super::{TILE_BYTES, TileIndices, TileLayout};
use crate::graphics::{
    RenderError,
    modern::{BufferMemory, WeakBufferMemory},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TileRangeKind {
    Sequential { first_tile: u32 },
    Reuse { tile: u32 },
    Null,
    Skip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TileRange {
    pub count: u32,
    pub kind: TileRangeKind,
}

#[derive(Clone)]
pub(crate) struct TilePool(Rc<Pool>);

struct Pool {
    capacity: Cell<u32>,
    pages: RefCell<HashMap<u32, PoolSlot>>,
}

enum PoolSlot {
    Allocated(BufferMemory),
    Retired(WeakBufferMemory),
}

impl TilePool {
    pub(crate) fn new(bytes: u64) -> Option<Self> {
        let capacity = pages_for_bytes(bytes)?;
        Some(Self(Rc::new(Pool {
            capacity: Cell::new(capacity),
            pages: RefCell::default(),
        })))
    }

    pub(crate) fn size(&self) -> u64 {
        u64::from(self.0.capacity.get()) * u64::from(TILE_BYTES)
    }

    pub(crate) fn resize(&self, bytes: u64) -> Result<(), RenderError> {
        let capacity = pages_for_bytes(bytes).ok_or(RenderError::InvalidCall)?;
        if self.0.capacity.replace(capacity) == capacity {
            return Ok(());
        }
        self.0.pages.borrow_mut().retain(|&index, page| {
            if index < capacity {
                if let PoolSlot::Retired(retired) = page {
                    let Some(memory) = retired.upgrade() else {
                        return false;
                    };
                    *page = PoolSlot::Allocated(memory);
                }
            } else if let PoolSlot::Allocated(memory) = page {
                if memory.is_uniquely_owned() {
                    return false;
                }
                *page = PoolSlot::Retired(memory.downgrade());
            }
            !matches!(page, PoolSlot::Retired(memory) if !memory.is_live())
        });
        Ok(())
    }

    fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    fn page(&self, index: u32) -> Result<Page, RenderError> {
        if index >= self.0.capacity.get() {
            return Err(RenderError::InvalidCall);
        }
        let mut pages = self.0.pages.borrow_mut();
        if let Some(PoolSlot::Allocated(memory)) = pages.get(&index) {
            return Ok(Page {
                pool: self.clone(),
                bytes: memory.clone(),
            });
        }
        pages.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
        let bytes = BufferMemory::zeroed(TILE_BYTES);
        pages.insert(index, PoolSlot::Allocated(bytes.clone()));
        Ok(Page {
            pool: self.clone(),
            bytes,
        })
    }
}

fn pages_for_bytes(bytes: u64) -> Option<u32> {
    if !bytes.is_multiple_of(u64::from(TILE_BYTES)) {
        return None;
    }
    u32::try_from(bytes / u64::from(TILE_BYTES)).ok()
}

#[derive(Clone)]
struct Page {
    pool: TilePool,
    bytes: BufferMemory,
}

#[derive(Clone)]
pub(crate) struct TileMemory(Rc<Resource>);

struct Resource {
    layout: TileLayout,
    mappings: RefCell<Mappings>,
}

#[derive(Default)]
struct Mappings {
    pool: Option<TilePool>,
    pages: HashMap<u32, Page>,
}

impl TileMemory {
    pub(crate) fn new(layout: TileLayout) -> Self {
        Self(Rc::new(Resource {
            layout,
            mappings: RefCell::default(),
        }))
    }

    pub(crate) fn layout(&self) -> &TileLayout {
        &self.0.layout
    }

    pub(crate) fn page(&self, tile: u32) -> Option<BufferMemory> {
        self.0
            .mappings
            .borrow()
            .pages
            .get(&tile)
            .map(|page| page.bytes.clone())
    }

    pub(crate) fn update(
        &self,
        pool: Option<&TilePool>,
        regions: Vec<TileIndices>,
        ranges: &[TileRange],
    ) -> Result<(), RenderError> {
        let total = regions
            .iter()
            .try_fold(0u32, |count, region| count.checked_add(region.len() as u32));
        let count = ranges
            .iter()
            .try_fold(0u32, |count, range| count.checked_add(range.count));
        if total.is_none() || total != count || count == Some(0) {
            return Err(RenderError::InvalidCall);
        }
        for range in ranges {
            let end = match range.kind {
                TileRangeKind::Sequential { first_tile } => first_tile.checked_add(range.count),
                TileRangeKind::Reuse { tile } => tile.checked_add(1),
                TileRangeKind::Null | TileRangeKind::Skip => continue,
            };
            if pool.is_none_or(|pool| end.is_none_or(|end| end > pool.0.capacity.get())) {
                return Err(RenderError::InvalidCall);
            }
        }
        let mut updates = HashMap::new();
        let mut tiles = regions.into_iter().flatten();
        for range in ranges {
            updates
                .try_reserve(range.count as usize)
                .map_err(|_| RenderError::OutOfMemory)?;
            for (offset, tile) in (0..range.count).zip(tiles.by_ref()) {
                let page = match range.kind {
                    TileRangeKind::Sequential { first_tile } => {
                        Some(pool.unwrap().page(first_tile + offset)?)
                    }
                    TileRangeKind::Reuse { tile } => Some(pool.unwrap().page(tile)?),
                    TileRangeKind::Null => None,
                    TileRangeKind::Skip => continue,
                };
                updates.insert(tile, page);
            }
        }
        let mut mappings = self.0.mappings.borrow_mut();
        if let Some(pool) = pool
            && mappings
                .pool
                .as_ref()
                .is_none_or(|current| !current.same(pool))
        {
            let mut new = Mappings {
                pool: Some(pool.clone()),
                pages: HashMap::new(),
            };
            new.apply(updates)?;
            *mappings = new;
        } else {
            mappings.apply(updates)?;
        }
        Ok(())
    }

    /// The source mapping is captured before any overlapping destination entries change.
    pub(crate) fn copy_mappings(
        &self,
        destination: TileIndices,
        source: &Self,
        source_tiles: TileIndices,
    ) -> Result<(), RenderError> {
        if destination.len() != source_tiles.len() {
            return Err(RenderError::InvalidCall);
        }
        let mut updates = HashMap::new();
        updates
            .try_reserve(destination.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        {
            let source = source.0.mappings.borrow();
            for (to, from) in destination.zip(source_tiles) {
                updates.insert(to, source.pages.get(&from).cloned());
            }
        }
        let mut mappings = self.0.mappings.borrow_mut();
        let copied_pool = updates.values().flatten().next().map(|page| &page.pool);
        if let Some(pool) = copied_pool
            && mappings
                .pool
                .as_ref()
                .is_none_or(|current| !current.same(pool))
        {
            if mappings
                .pages
                .keys()
                .any(|index| !updates.contains_key(index))
            {
                return Err(RenderError::InvalidCall);
            }
            let mut new = Mappings {
                pool: Some(pool.clone()),
                pages: HashMap::new(),
            };
            new.apply(updates)?;
            *mappings = new;
        } else {
            mappings.apply(updates)?;
        }
        Ok(())
    }
}

impl Mappings {
    fn apply(&mut self, updates: HashMap<u32, Option<Page>>) -> Result<(), RenderError> {
        self.pages
            .try_reserve(updates.values().filter(|page| page.is_some()).count())
            .map_err(|_| RenderError::OutOfMemory)?;
        for (tile, page) in updates {
            if let Some(page) = page {
                self.pages.insert(tile, page);
            } else {
                self.pages.remove(&tile);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::tiled::{TileCoordinate, TileRegion};

    fn linear(resource: &TileMemory, x: u32, len: u32) -> TileIndices {
        resource
            .layout()
            .region(
                TileCoordinate {
                    x,
                    ..Default::default()
                },
                TileRegion {
                    tiles: len,
                    box_size: None,
                },
                true,
            )
            .unwrap()
    }

    #[test]
    fn remaps_and_overlapping_mapping_copies_keep_physical_aliases() {
        let pool = TilePool::new(4 * u64::from(TILE_BYTES)).unwrap();
        let memory = TileMemory::new(TileLayout::buffer(4 * TILE_BYTES).unwrap());
        memory
            .update(
                Some(&pool),
                vec![linear(&memory, 0, 4)],
                &[
                    TileRange {
                        count: 2,
                        kind: TileRangeKind::Sequential { first_tile: 0 },
                    },
                    TileRange {
                        count: 1,
                        kind: TileRangeKind::Reuse { tile: 0 },
                    },
                    TileRange {
                        count: 1,
                        kind: TileRangeKind::Null,
                    },
                ],
            )
            .unwrap();
        let first = memory.page(0).unwrap().id();
        let second = memory.page(1).unwrap().id();
        assert_eq!(memory.page(2).unwrap().id(), first);
        assert!(memory.page(3).is_none());
        memory
            .copy_mappings(linear(&memory, 1, 3), &memory, linear(&memory, 0, 3))
            .unwrap();
        assert_eq!(memory.page(1).unwrap().id(), first);
        assert_eq!(memory.page(2).unwrap().id(), second);
        assert_eq!(memory.page(3).unwrap().id(), first);
    }

    #[test]
    fn shrink_retains_live_mappings_and_regrowth_preserves_page_identity() {
        let pool = TilePool::new(2 * u64::from(TILE_BYTES)).unwrap();
        let memory = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
        let updates = [TileRange {
            count: 1,
            kind: TileRangeKind::Reuse { tile: 1 },
        }];
        memory
            .update(Some(&pool), vec![linear(&memory, 0, 1)], &updates)
            .unwrap();
        let initial_page = memory.page(0).unwrap().id();
        pool.resize(u64::from(TILE_BYTES)).unwrap();
        assert_eq!(pool.size(), u64::from(TILE_BYTES));
        assert_eq!(memory.page(0).unwrap().id(), initial_page);
        assert!(
            memory
                .update(Some(&pool), vec![linear(&memory, 1, 1)], &updates)
                .is_err()
        );
        assert!(memory.page(1).is_none());
        pool.resize(2 * u64::from(TILE_BYTES)).unwrap();
        memory
            .update(Some(&pool), vec![linear(&memory, 1, 1)], &updates)
            .unwrap();
        assert_eq!(memory.page(1).unwrap().id(), initial_page);
    }

    #[test]
    fn cannot_copy_mappings_from_two_pools_into_one_resource() {
        let a = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let b = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let source = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
        let dest = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
        let range = [TileRange {
            count: 1,
            kind: TileRangeKind::Reuse { tile: 0 },
        }];
        source
            .update(Some(&a), vec![linear(&source, 0, 1)], &range)
            .unwrap();
        dest.update(Some(&b), vec![linear(&dest, 1, 1)], &range)
            .unwrap();
        assert_eq!(
            dest.copy_mappings(linear(&dest, 0, 1), &source, linear(&source, 0, 1)),
            Err(RenderError::InvalidCall)
        );
        assert!(dest.page(0).is_none());
        assert!(dest.page(1).is_some());
        dest.copy_mappings(linear(&dest, 0, 2), &source, linear(&source, 0, 2))
            .unwrap();
        assert_eq!(dest.page(0).unwrap().id(), source.page(0).unwrap().id());
        assert!(dest.page(1).is_none());
        dest.update(Some(&b), vec![linear(&dest, 1, 1)], &range)
            .unwrap();
        assert!(dest.page(0).is_none());
        assert!(dest.page(1).is_some());
    }
}
