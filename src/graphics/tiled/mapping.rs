use super::{TILE_BYTES, TileIndices, TileLayout};
use crate::graphics::{
    RenderError,
    modern::{BufferMemory, Predicate, WeakBufferMemory},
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
    revision: Rc<Cell<u64>>,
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
            revision: Rc::default(),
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
        let bytes = BufferMemory::physical_tile(TILE_BYTES, self.0.revision.clone());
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
enum Address {
    Page(Page),
    Conditional(Rc<Choice>),
}

struct Choice {
    predicate: Predicate,
    when_true: Option<Address>,
    when_false: Option<Address>,
}

#[derive(Clone)]
pub(crate) struct TilePageAccess {
    pub(crate) memory: Option<BufferMemory>,
    pub(crate) predicates: Vec<Predicate>,
}

pub(crate) enum TileAccesses {
    Single(Option<BufferMemory>),
    Conditional(Vec<TilePageAccess>),
}

impl TileAccesses {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Single(_) => 1,
            Self::Conditional(accesses) => accesses.len(),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn iter(&self) -> impl Iterator<Item = TilePageAccess> + '_ {
        let (single, conditional) = match self {
            Self::Single(memory) => (Some(memory.clone()), &[][..]),
            Self::Conditional(accesses) => (None, accesses.as_slice()),
        };
        single
            .into_iter()
            .map(|memory| TilePageAccess {
                memory,
                predicates: Vec::new(),
            })
            .chain(conditional.iter().cloned())
    }
}

impl IntoIterator for TileAccesses {
    type Item = TilePageAccess;
    type IntoIter =
        std::iter::Chain<std::option::IntoIter<TilePageAccess>, std::vec::IntoIter<TilePageAccess>>;

    fn into_iter(self) -> Self::IntoIter {
        let (single, conditional) = match self {
            Self::Single(memory) => (
                Some(TilePageAccess {
                    memory,
                    predicates: Vec::new(),
                }),
                Vec::new(),
            ),
            Self::Conditional(accesses) => (None, accesses),
        };
        single.into_iter().chain(conditional)
    }
}

impl Address {
    fn select(
        predicate: Option<&Predicate>,
        when_true: Option<Self>,
        when_false: Option<Self>,
    ) -> Option<Self> {
        let Some(predicate) = predicate else {
            return when_true;
        };
        if when_true.is_none() && when_false.is_none() {
            return None;
        }
        let collapse = |entry: Option<Self>, value: bool| {
            if let Some(Self::Conditional(choice)) = &entry {
                let (old, sense) = choice.predicate.gpu_scope();
                let (new, expected) = predicate.gpu_scope();
                if old.id() == new.id() {
                    return if value == (sense == expected) {
                        choice.when_true.clone()
                    } else {
                        choice.when_false.clone()
                    };
                }
            }
            entry
        };
        let when_true = collapse(when_true, true);
        let when_false = collapse(when_false, false);
        if let (Some(Self::Page(a)), Some(Self::Page(b))) = (&when_true, &when_false)
            && a.bytes.id() == b.bytes.id()
        {
            return when_true;
        }
        Some(Self::Conditional(Rc::new(Choice {
            predicate: predicate.clone(),
            when_true,
            when_false,
        })))
    }

    fn same_binding(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Page(a), Self::Page(b)) => a.bytes.id() == b.bytes.id(),
            (Self::Conditional(a), Self::Conditional(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn retain_pool(&self, pool: &TilePool) -> Option<Self> {
        match self {
            Self::Page(page) => pool.same(&page.pool).then(|| self.clone()),
            Self::Conditional(choice) => Self::select(
                Some(&choice.predicate),
                choice
                    .when_true
                    .as_ref()
                    .and_then(|entry| entry.retain_pool(pool)),
                choice
                    .when_false
                    .as_ref()
                    .and_then(|entry| entry.retain_pool(pool)),
            ),
        }
    }

    fn candidates(
        entry: Option<&Self>,
    ) -> impl Iterator<Item = (Option<&Page>, Vec<Predicate>)> {
        let mut pending = vec![(entry, Vec::new())];
        std::iter::from_fn(move || {
            loop {
                let (entry, tests) = pending.pop()?;
                match entry {
                    None => return Some((None, tests)),
                    Some(Self::Page(page)) => return Some((Some(page), tests)),
                    Some(Self::Conditional(choice)) => {
                        let (scope, value) = choice.predicate.gpu_scope();
                        if let Some(prior) = tests
                            .iter()
                            .find(|test: &&Predicate| test.gpu_scope().0.id() == scope.id())
                        {
                            let selected = prior.gpu_scope().1 == value;
                            pending.push((
                                (if selected {
                                    &choice.when_true
                                } else {
                                    &choice.when_false
                                })
                                .as_ref(),
                                tests,
                            ));
                            continue;
                        }
                        if let Some(Ok(selected)) = choice.predicate.known_passes() {
                            pending.push((
                                (if selected {
                                    &choice.when_true
                                } else {
                                    &choice.when_false
                                })
                                .as_ref(),
                                tests,
                            ));
                            continue;
                        }
                        let mut alternate = tests.clone();
                        alternate.push(choice.predicate.inverted());
                        pending.push((choice.when_false.as_ref(), alternate));
                        let mut tests = tests;
                        tests.push(choice.predicate.clone());
                        pending.push((choice.when_true.as_ref(), tests));
                    }
                }
            }
        })
    }
}

#[derive(Clone)]
pub(crate) struct TileMemory(Rc<Resource>);

struct Resource {
    layout: TileLayout,
    mappings: RefCell<Mappings>,
}

#[derive(Default)]
struct Mappings {
    revision: u64,
    uniform_pool: Option<TilePool>,
    pages: HashMap<u32, Address>,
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

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn binding_revision(&self) -> Option<[u64; 2]> {
        let mappings = self.0.mappings.borrow();
        let pool = if let Some(pool) = &mappings.uniform_pool {
            pool.0.revision.get()
        } else if mappings.pages.is_empty() {
            0
        } else {
            return None;
        };
        Some([mappings.revision, pool])
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn mapped_indices(&self, range: std::ops::Range<u32>) -> Vec<u32> {
        let mappings = self.0.mappings.borrow();
        if range.len() <= mappings.pages.len() {
            return range
                .filter(|index| mappings.pages.contains_key(index))
                .collect();
        }
        let mut indices: Vec<_> = mappings
            .pages
            .keys()
            .copied()
            .filter(|index| range.contains(index))
            .collect();
        indices.sort_unstable();
        indices
    }

    pub(crate) fn accesses(&self, tile: u32) -> TileAccesses {
        let mappings = self.0.mappings.borrow();
        match mappings.pages.get(&tile) {
            None => TileAccesses::Single(None),
            Some(Address::Page(page)) => TileAccesses::Single(Some(page.bytes.clone())),
            Some(entry) => TileAccesses::Conditional(
                Address::candidates(Some(entry))
                    .map(|(page, predicates)| TilePageAccess {
                        memory: page.map(|page| page.bytes.clone()),
                        predicates,
                    })
                    .collect(),
            ),
        }
    }

    #[cfg(test)]
    fn page(&self, tile: u32) -> Option<BufferMemory> {
        let bindings = self.accesses(tile);
        assert_eq!(bindings.len(), 1);
        let binding = bindings.into_iter().next().unwrap();
        assert!(binding.predicates.is_empty());
        binding.memory
    }

    pub(crate) fn update(
        &self,
        pool: Option<&TilePool>,
        regions: Vec<TileIndices>,
        ranges: &[TileRange],
        predicate: Option<&Predicate>,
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
                updates.insert(tile, page.map(Address::Page));
            }
        }
        let mut mappings = self.0.mappings.borrow_mut();
        let mut uniform_pool = mappings.uniform_pool.clone();
        if let Some(pool) = pool {
            let same_pool = uniform_pool.as_ref().is_some_and(|prior| prior.same(pool));
            if !same_pool {
                updates
                    .try_reserve(mappings.pages.len())
                    .map_err(|_| RenderError::OutOfMemory)?;
                for (&tile, prior) in &mappings.pages {
                    if matches!(prior, Address::Page(page) if pool.same(&page.pool)) {
                        continue;
                    }
                    updates
                        .entry(tile)
                        .or_insert_with(|| prior.retain_pool(pool));
                }
            }
            uniform_pool = (predicate.is_none() || same_pool || mappings.pages.is_empty())
                .then(|| pool.clone());
        }
        mappings.apply(updates, predicate)?;
        mappings.uniform_pool = uniform_pool;
        Ok(())
    }

    /// The source mapping is captured before any overlapping destination entries change.
    pub(crate) fn copy_mappings(
        &self,
        destination: TileIndices,
        source: &Self,
        source_tiles: TileIndices,
        predicate: Option<&Predicate>,
    ) -> Result<(), RenderError> {
        if destination.len() != source_tiles.len() {
            return Err(RenderError::InvalidCall);
        }
        let mut updates = HashMap::new();
        updates
            .try_reserve(destination.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        let source_pool = {
            let source = source.0.mappings.borrow();
            for (to, from) in destination.zip(source_tiles) {
                updates.insert(to, source.pages.get(&from).cloned());
            }
            source.uniform_pool.clone()
        };
        let mut mappings = self.0.mappings.borrow_mut();
        if !updates.values().any(Option::is_some) {
            return mappings.apply(updates, predicate);
        }
        let preserves_prior = mappings
            .pages
            .keys()
            .any(|index| !updates.contains_key(index));
        if preserves_prior && let (Some(old), Some(new)) = (&mappings.uniform_pool, &source_pool) {
            if !old.same(new) {
                return Err(RenderError::InvalidCall);
            }
            return mappings.apply(updates, predicate);
        }
        for incoming in updates.values().flatten().filter(|_| preserves_prior) {
            for (copied, conditions) in Address::candidates(Some(incoming)) {
                let Some(copied) = copied else {
                    continue;
                };
                if let Some(active) = predicate
                    && conditions.iter().any(|condition| {
                        let (a, sense_a) = active.gpu_scope();
                        let (b, sense_b) = condition.gpu_scope();
                        a.id() == b.id() && sense_a != sense_b
                    })
                {
                    continue;
                }
                for (&index, prior) in &mappings.pages {
                    if updates.contains_key(&index) {
                        continue;
                    }
                    for (remaining, other) in Address::candidates(Some(prior)) {
                        if let Some(remaining) = remaining
                            && !copied.pool.same(&remaining.pool)
                            && (predicate.into_iter().chain(&conditions)).all(|a| {
                                other.iter().all(|b| {
                                    a.gpu_scope().0.id() != b.gpu_scope().0.id()
                                        || a.gpu_scope().1 == b.gpu_scope().1
                                })
                            })
                        {
                            return Err(RenderError::InvalidCall);
                        }
                    }
                }
            }
        }
        let uniform_pool = if preserves_prior || predicate.is_some() && !mappings.pages.is_empty() {
            match (&mappings.uniform_pool, source_pool) {
                (Some(old), Some(new)) if old.same(&new) => Some(new),
                _ => None,
            }
        } else {
            source_pool
        };
        mappings.apply(updates, predicate)?;
        mappings.uniform_pool = uniform_pool;
        Ok(())
    }
}

impl Mappings {
    fn apply(
        &mut self,
        updates: HashMap<u32, Option<Address>>,
        predicate: Option<&Predicate>,
    ) -> Result<(), RenderError> {
        self.pages
            .try_reserve(updates.values().filter(|page| page.is_some()).count())
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut changed = false;
        for (tile, page) in updates {
            let previous = self.pages.get(&tile);
            let page = Address::select(predicate, page, previous.cloned());
            match (previous, page) {
                (None, None) => {}
                (Some(previous), Some(page)) if previous.same_binding(&page) => {}
                (_, Some(page)) => {
                    self.pages.insert(tile, page);
                    changed = true;
                }
                (Some(_), None) => {
                    self.pages.remove(&tile);
                    changed = true;
                }
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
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
                None,
            )
            .unwrap();
        let first = memory.page(0).unwrap().id();
        let second = memory.page(1).unwrap().id();
        assert_eq!(memory.page(2).unwrap().id(), first);
        assert!(memory.page(3).is_none());
        memory
            .copy_mappings(linear(&memory, 1, 3), &memory, linear(&memory, 0, 3), None)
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
            .update(Some(&pool), vec![linear(&memory, 0, 1)], &updates, None)
            .unwrap();
        let initial_page = memory.page(0).unwrap().id();
        pool.resize(u64::from(TILE_BYTES)).unwrap();
        assert_eq!(pool.size(), u64::from(TILE_BYTES));
        assert_eq!(memory.page(0).unwrap().id(), initial_page);
        assert!(
            memory
                .update(Some(&pool), vec![linear(&memory, 1, 1)], &updates, None)
                .is_err()
        );
        assert!(memory.page(1).is_none());
        pool.resize(2 * u64::from(TILE_BYTES)).unwrap();
        memory
            .update(Some(&pool), vec![linear(&memory, 1, 1)], &updates, None)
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
            .update(Some(&a), vec![linear(&source, 0, 1)], &range, None)
            .unwrap();
        dest.update(Some(&b), vec![linear(&dest, 1, 1)], &range, None)
            .unwrap();
        assert_eq!(
            dest.copy_mappings(linear(&dest, 0, 1), &source, linear(&source, 0, 1), None),
            Err(RenderError::InvalidCall)
        );
        assert!(dest.page(0).is_none());
        assert!(dest.page(1).is_some());
        dest.copy_mappings(linear(&dest, 0, 2), &source, linear(&source, 0, 2), None)
            .unwrap();
        assert_eq!(dest.page(0).unwrap().id(), source.page(0).unwrap().id());
        assert!(dest.page(1).is_none());
        dest.update(Some(&b), vec![linear(&dest, 1, 1)], &range, None)
            .unwrap();
        assert!(dest.page(0).is_none());
        assert!(dest.page(1).is_some());
    }
    #[test]
    fn opaque_pool_changes_keep_previous_pages_and_snapshot_copied_choices() {
        use crate::graphics::GpuPredicate;

        let a = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let b = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let source = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
        let dest = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
        let range = [TileRange {
            count: 1,
            kind: TileRangeKind::Reuse { tile: 0 },
        }];
        source
            .update(Some(&a), vec![linear(&source, 0, 1)], &range, None)
            .unwrap();
        let original = source.page(0).unwrap().id();
        let result = GpuPredicate::default();
        let predicate = Predicate {
            scope: BufferMemory::zeroed(4),
            value: false,
            result: result.clone(),
        };
        source
            .update(
                Some(&b),
                vec![linear(&source, 1, 1)],
                &range,
                Some(&predicate),
            )
            .unwrap();
        dest.copy_mappings(linear(&dest, 0, 2), &source, linear(&source, 0, 2), None)
            .unwrap();

        for resource in [&source, &dest] {
            let old: Vec<_> = resource.accesses(0).into_iter().collect();
            let new: Vec<_> = resource.accesses(1).into_iter().collect();
            assert_eq!((old.len(), new.len()), (2, 2));
            assert!(old[0].memory.is_none());
            assert_eq!(old[1].memory.as_ref().unwrap().id(), original);
            assert!(new[0].memory.is_some());
            assert!(new[1].memory.is_none());
            assert!(!old[0].predicates[0].gpu_scope().1);
            assert!(old[1].predicates[0].gpu_scope().1);
        }
        source
            .update(Some(&a), vec![linear(&source, 0, 1)], &range, None)
            .unwrap();
        result.finish(Ok(true));
        assert_eq!(source.page(0).unwrap().id(), original);
        assert!(dest.page(0).is_none());
        assert_eq!(dest.page(1).unwrap().id(), b.page(0).unwrap().bytes.id());
    }
    #[test]
    fn shared_physical_writes_invalidate_every_uniform_mapping() {
        let pool = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let a = TileMemory::new(TileLayout::buffer(TILE_BYTES).unwrap());
        let b = TileMemory::new(TileLayout::buffer(TILE_BYTES).unwrap());
        let ranges = [TileRange {
            count: 1,
            kind: TileRangeKind::Reuse { tile: 0 },
        }];
        for memory in [&a, &b] {
            memory
                .update(Some(&pool), vec![linear(memory, 0, 1)], &ranges, None)
                .unwrap();
        }
        let before = a.binding_revision().unwrap();
        assert_eq!(b.binding_revision(), Some(before));
        a.update(Some(&pool), vec![linear(&a, 0, 1)], &ranges, None)
            .unwrap();
        assert_eq!(a.binding_revision(), Some(before));
        b.page(0).unwrap().mark_gpu_write();
        assert_eq!(a.binding_revision(), Some([before[0], before[1] + 1]));
        assert_eq!(a.binding_revision(), b.binding_revision());
    }
}
