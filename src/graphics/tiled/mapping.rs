use super::{TILE_BYTES, TileBufferCopy, TileIndices, TileLayout};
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

#[derive(Clone, Copy)]
pub(crate) enum TileClass {
    Buffer,
    Texture,
    Attachment,
}

pub(crate) struct TileUsage {
    pub buffers: bool,
    pub textures: bool,
    pub attachments: bool,
}

/// Reserved-resource pages keep the heap's existing allocation alive without
/// retaining its public views or charging the page a second time.
struct Pool {
    lease: Option<Rc<crate::graphics::AllocationCharge>>,
    usage: TileUsage,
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
        Self::with_lease(
            bytes,
            None,
            TileUsage {
                buffers: true,
                textures: true,
                attachments: true,
            },
        )
    }

    pub(crate) fn with_lease(
        bytes: u64,
        lease: Option<Rc<crate::graphics::AllocationCharge>>,
        usage: TileUsage,
    ) -> Option<Self> {
        let capacity = pages_for_bytes(bytes)?;
        Some(Self(Rc::new(Pool {
            capacity: Cell::new(capacity),
            lease,
            usage,
            revision: Rc::default(),
            pages: RefCell::default(),
        })))
    }

    fn allows(&self, class: TileClass) -> bool {
        match class {
            TileClass::Buffer => self.0.usage.buffers,
            TileClass::Texture => self.0.usage.textures,
            TileClass::Attachment => self.0.usage.attachments,
        }
    }

    pub(crate) fn has_bindings(&self) -> bool {
        Rc::strong_count(&self.0) > 1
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

trait BindingValue: Clone {
    fn same_value(&self, other: &Self) -> bool;
}

impl BindingValue for Page {
    fn same_value(&self, other: &Self) -> bool {
        self.bytes.id() == other.bytes.id()
    }
}

impl BindingValue for TilePool {
    fn same_value(&self, other: &Self) -> bool {
        self.same(other)
    }
}

type Address = Binding<Page>;
type PoolBinding = Binding<TilePool>;

#[derive(Clone)]
enum Binding<T> {
    Value(T),
    Conditional(Rc<Choice<T>>),
}

struct Choice<T> {
    predicate: Predicate,
    when_true: Option<Binding<T>>,
    when_false: Option<Binding<T>>,
}

impl<T> Choice<T> {
    fn alternative(&self, passes: bool) -> Option<&Binding<T>> {
        if passes {
            self.when_true.as_ref()
        } else {
            self.when_false.as_ref()
        }
    }
}

#[derive(Clone)]
pub(crate) struct TilePageAccess {
    pub(crate) memory: Option<BufferMemory>,
    pub(crate) predicates: Vec<Predicate>,
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct TilePageRef<'a> {
    pub(crate) memory: Option<&'a BufferMemory>,
    pub(crate) predicates: &'a [Predicate],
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
    pub(crate) fn iter(&self) -> impl Iterator<Item = TilePageRef<'_>> {
        let (single, conditional) = match self {
            Self::Single(memory) => (Some(memory.as_ref()), &[][..]),
            Self::Conditional(accesses) => (None, accesses.as_slice()),
        };
        single
            .into_iter()
            .map(|memory| TilePageRef {
                memory,
                predicates: &[],
            })
            .chain(conditional.iter().map(|access| TilePageRef {
                memory: access.memory.as_ref(),
                predicates: &access.predicates,
            }))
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

impl<T: BindingValue> Binding<T> {
    fn select(
        predicate: Option<&Predicate>,
        when_true: Option<Self>,
        when_false: Option<Self>,
    ) -> Option<Self> {
        let Some(predicate) = predicate else {
            return when_true;
        };
        if let Some(Ok(selected)) = predicate.known_passes() {
            return if selected { when_true } else { when_false };
        }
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
        if Self::same_selection(when_true.as_ref(), when_false.as_ref()) {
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
            (Self::Value(a), Self::Value(b)) => a.same_value(b),
            (Self::Conditional(a), Self::Conditional(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn same_selection(a: Option<&Self>, b: Option<&Self>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => a.same_binding(b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Address {
    fn retain_pool(&self, pool: Option<&PoolBinding>) -> Option<Self> {
        let pool = match pool? {
            PoolBinding::Value(pool) => pool,
            PoolBinding::Conditional(choice) => {
                if let Some(Ok(passes)) = choice.predicate.known_passes() {
                    return self.retain_pool(choice.alternative(passes));
                }
                if let Self::Conditional(address) = self {
                    let (pool_scope, pool_value) = choice.predicate.gpu_scope();
                    let (page_scope, page_value) = address.predicate.gpu_scope();
                    if pool_scope.id() == page_scope.id() {
                        let aligned = pool_value == page_value;
                        let retain = |passes| {
                            address.alternative(passes).and_then(|entry| {
                                entry.retain_pool(choice.alternative(passes == aligned))
                            })
                        };
                        let when_true = retain(true);
                        let when_false = retain(false);
                        if Self::same_selection(address.when_true.as_ref(), when_true.as_ref())
                            && Self::same_selection(
                                address.when_false.as_ref(),
                                when_false.as_ref(),
                            )
                        {
                            return Some(self.clone());
                        }
                        return Self::select(Some(&address.predicate), when_true, when_false);
                    }
                }
                return Self::select(
                    Some(&choice.predicate),
                    self.retain_pool(choice.when_true.as_ref()),
                    self.retain_pool(choice.when_false.as_ref()),
                );
            }
        };
        self.retain_page(pool)
    }

    fn retain_page(&self, pool: &TilePool) -> Option<Self> {
        match self {
            Self::Value(page) => pool.same(&page.pool).then(|| self.clone()),
            Self::Conditional(choice) => {
                let retain = |passes| {
                    choice
                        .alternative(passes)
                        .and_then(|entry| entry.retain_page(pool))
                };
                if let Some(Ok(passes)) = choice.predicate.known_passes() {
                    return retain(passes);
                }
                let when_true = retain(true);
                let when_false = retain(false);
                if Self::same_selection(choice.when_true.as_ref(), when_true.as_ref())
                    && Self::same_selection(choice.when_false.as_ref(), when_false.as_ref())
                {
                    return Some(self.clone());
                }
                Self::select(Some(&choice.predicate), when_true, when_false)
            }
        }
    }

    fn candidates(entry: Option<&Self>) -> impl Iterator<Item = (Option<&Page>, Vec<Predicate>)> {
        let mut pending = vec![(entry, Vec::new())];
        std::iter::from_fn(move || {
            loop {
                let (entry, tests) = pending.pop()?;
                match entry {
                    None => return Some((None, tests)),
                    Some(Self::Value(page)) => return Some((Some(page), tests)),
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
    // D3D11 changes the pool for the entire resource. D3D12 reserves an
    // address space whose pages may come from independent heaps.
    reserved: Option<TileClass>,
    pins: Option<TileBindings>,
    revision: u64,
    pool: Option<PoolBinding>,
    pages: HashMap<u32, Address>,
}

/// An in-flight submission only needs one lease per physical heap, independent
/// of later changes to the virtual mapping.
#[derive(Clone)]
pub(crate) struct TileBindings {
    pools: Rc<Vec<TilePool>>,
}

impl TileBindings {
    pub(crate) fn id(&self) -> usize {
        Rc::as_ptr(&self.pools) as usize
    }

    fn resident(&self) -> Result<Self, RenderError> {
        if self.pools.iter().any(|pool| {
            pool.0
                .lease
                .as_ref()
                .is_some_and(|charge| !charge.resident())
        }) {
            return Err(RenderError::InvalidCall);
        }
        Ok(self.clone())
    }
}

impl super::TileImage {
    /// Visit only mapped physical intervals. D3D12 queue mappings are
    /// unconditional and stable during command group validation.
    pub(crate) fn visit_reserved_pages<E>(
        &self,
        mut visit: impl FnMut(&BufferMemory, std::ops::Range<u32>) -> Result<(), E>,
    ) -> Result<(), E> {
        let layout = self.memory.layout();
        let (_, level) = layout.level(self.subresource).expect("validated image");
        let [width, height, _] = level.extent;
        let (first, start) = layout.address(self.subresource, [0, 0, self.z]).unwrap();
        let (last, end) = layout
            .address(self.subresource, [width - 1, height - 1, self.z])
            .unwrap();
        let [tile_width, tile_height, _] = layout.shape;
        let stride = tile_width / layout.block_extent * layout.element_bytes;
        let right =
            ((width - 1) % tile_width + 1).div_ceil(layout.block_extent) * layout.element_bytes;
        let bottom = ((height - 1) % tile_height + 1).div_ceil(layout.block_extent);
        let mappings = self.memory.0.mappings.borrow();
        debug_assert!(mappings.reserved.is_some());
        let mut apply = |index: u32, page: &Address| {
            let Address::Value(page) = page else {
                unreachable!("conditional D3D11 mapping")
            };
            if level.packed_byte_offset.is_some() {
                let lo = if index == first { start } else { 0 };
                let hi = if index == last {
                    end + layout.element_bytes
                } else {
                    TILE_BYTES
                };
                return visit(&page.bytes, lo..hi);
            }
            // Edge padding may alias a packed mip in another image. A full
            // tile or bottom strip is contiguous. Only a clipped right edge
            // needs a visit per row of blocks.
            let remaining = last - index;
            let rows = if remaining < level.size[0] {
                bottom
            } else {
                tile_height / layout.block_extent
            };
            if right == stride || !remaining.is_multiple_of(level.size[0]) {
                return visit(&page.bytes, start..start + rows * stride);
            }
            for i in 0..rows {
                let lo = start + i * stride;
                visit(&page.bytes, lo..lo + right)?;
            }
            Ok(())
        };
        if last - first < mappings.pages.len() as u32 {
            for index in first..=last {
                if let Some(page) = mappings.pages.get(&index) {
                    apply(index, page)?;
                }
            }
        } else {
            for (&index, page) in &mappings.pages {
                if (first..=last).contains(&index) {
                    apply(index, page)?;
                }
            }
        }
        Ok(())
    }
}

impl TileMemory {
    pub(crate) fn new(layout: TileLayout) -> Self {
        Self(Rc::new(Resource {
            layout,
            mappings: RefCell::default(),
        }))
    }

    pub(crate) fn reserved(layout: TileLayout, class: TileClass) -> Self {
        Self(Rc::new(Resource {
            layout,
            mappings: RefCell::new(Mappings {
                reserved: Some(class),
                ..Default::default()
            }),
        }))
    }

    pub(crate) fn is_reserved(&self) -> bool {
        self.0.mappings.borrow().reserved.is_some()
    }

    pub(crate) fn pin(&self) -> Result<Option<TileBindings>, RenderError> {
        let mut mappings = self.0.mappings.borrow_mut();
        if mappings.reserved.is_none() || mappings.pages.is_empty() {
            return Ok(None);
        }
        if let Some(pins) = &mappings.pins {
            return pins.resident().map(Some);
        }
        let mut pools = Vec::new();
        if let Some(PoolBinding::Value(pool)) = &mappings.pool {
            pools.push(pool.clone());
        } else {
            // Only mixed-heap resources need a scan, once per mapping change.
            let mut seen = std::collections::HashSet::new();
            for page in mappings.pages.values() {
                let Address::Value(page) = page else {
                    return Err(RenderError::Unsupported);
                };
                seen.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                if seen.insert(Rc::as_ptr(&page.pool.0)) {
                    pools.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                    pools.push(page.pool.clone());
                }
            }
        }
        let pins = TileBindings {
            pools: Rc::new(pools),
        };
        mappings.pins = Some(pins.clone());
        pins.resident().map(Some)
    }

    pub(crate) fn layout(&self) -> &TileLayout {
        &self.0.layout
    }

    // A cached view has one revision pair. Use it only when it describes
    // every tiled layer in the immutable view, including aliased pools.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn shared_binding_revision<'a>(
        mut layers: impl Iterator<Item = &'a Self>,
    ) -> Option<[u64; 2]> {
        let Some(first) = layers.next() else {
            return Some([0; 2]);
        };
        let revision = first.binding_revision()?;
        layers
            .all(|memory| {
                Rc::ptr_eq(&memory.0, &first.0) || memory.binding_revision() == Some(revision)
            })
            .then_some(revision)
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    fn binding_revision(&self) -> Option<[u64; 2]> {
        let mappings = self.0.mappings.borrow();
        let pool = if let Some(PoolBinding::Value(pool)) = &mappings.pool {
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
            Some(Address::Value(page)) => TileAccesses::Single(Some(page.bytes.clone())),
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

    /// Resolve at execution, after queue-ordered remapping. A null page
    /// reads as zero and has no write destination.
    pub(crate) fn copies(
        &self,
        tiles: TileIndices,
        linear: &BufferMemory,
        offset: u64,
        to_tiles: bool,
    ) -> Result<Vec<TileBufferCopy>, RenderError> {
        let offset = u32::try_from(offset).map_err(|_| RenderError::InvalidCall)?;
        if offset > linear.size() || tiles.len() > ((linear.size() - offset) / TILE_BYTES) as usize
        {
            return Err(RenderError::InvalidCall);
        }
        let mut zero = None;
        let mut copies = Vec::new();
        copies
            .try_reserve_exact(tiles.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for (index, tile) in tiles.enumerate() {
            let offset = offset + index as u32 * TILE_BYTES;
            let accesses = self.accesses(tile);
            copies
                .try_reserve(accesses.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for access in accesses {
                let ((source, source_offset), (destination, destination_offset)) = if to_tiles {
                    let Some(page) = access.memory else { continue };
                    ((linear.clone(), offset), (page, 0))
                } else {
                    let page = access.memory.unwrap_or_else(|| {
                        zero.get_or_insert_with(|| BufferMemory::zeroed(TILE_BYTES))
                            .clone()
                    });
                    ((page, 0), (linear.clone(), offset))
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
        Ok(copies)
    }

    pub(crate) fn validate_update(
        &self,
        pool: Option<&TilePool>,
        regions: &[TileIndices],
        ranges: &[TileRange],
    ) -> Result<(), RenderError> {
        if let (Some(class), Some(pool)) = (self.0.mappings.borrow().reserved, pool)
            && !pool.allows(class)
        {
            return Err(RenderError::InvalidCall);
        }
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
        Ok(())
    }

    pub(crate) fn update(
        &self,
        pool: Option<&TilePool>,
        regions: Vec<TileIndices>,
        ranges: &[TileRange],
        predicate: Option<&Predicate>,
    ) -> Result<(), RenderError> {
        self.validate_update(pool, &regions, ranges)?;
        let mut updates = HashMap::new();
        let mut tiles = regions.into_iter().flatten();
        let mapped = self.0.mappings.borrow();
        for range in ranges {
            if range.count == 0 {
                continue;
            }
            if range.kind == TileRangeKind::Skip
                || range.kind == TileRangeKind::Null
                    && mapped.pages.is_empty()
                    && updates.is_empty()
            {
                tiles.nth(range.count as usize - 1);
                continue;
            }
            if range.kind != TileRangeKind::Null {
                updates
                    .try_reserve(range.count as usize)
                    .map_err(|_| RenderError::OutOfMemory)?;
            }
            for (offset, tile) in (0..range.count).zip(tiles.by_ref()) {
                let page = match range.kind {
                    TileRangeKind::Sequential { first_tile } => {
                        Some(pool.unwrap().page(first_tile + offset)?)
                    }
                    TileRangeKind::Reuse { tile } => Some(pool.unwrap().page(tile)?),
                    TileRangeKind::Null => {
                        if !updates.contains_key(&tile) {
                            if !mapped.pages.contains_key(&tile) {
                                continue;
                            }
                            updates
                                .try_reserve(1)
                                .map_err(|_| RenderError::OutOfMemory)?;
                        }
                        None
                    }
                    TileRangeKind::Skip => unreachable!(),
                };
                updates.insert(tile, page.map(Address::Value));
            }
        }
        drop(mapped);
        let mut mappings = self.0.mappings.borrow_mut();
        let pool = pool.map_or_else(
            || mappings.pool.clone(),
            |pool| Some(PoolBinding::Value(pool.clone())),
        );
        mappings.apply(updates, pool, predicate)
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
        let (updates, source_pool) = {
            let source = source.0.mappings.borrow();
            let previous = self.0.mappings.borrow();
            let mut updates = HashMap::new();
            let mapped = source.pages.len().saturating_add(previous.pages.len());
            updates
                .try_reserve(destination.len().min(mapped))
                .map_err(|_| RenderError::OutOfMemory)?;
            let capacity = source
                .pages
                .capacity()
                .saturating_add(previous.pages.capacity());
            if destination.len() <= capacity {
                for (to, from) in destination.zip(source_tiles) {
                    let page = source.pages.get(&from).cloned();
                    if page.is_some() || previous.pages.contains_key(&to) {
                        updates.insert(to, page);
                    }
                }
            } else {
                // Clear changed destinations even when there is no source page at that ordinal.
                for &to in previous.pages.keys() {
                    if destination.position_of(to).is_some() {
                        updates.insert(to, None);
                    }
                }
                for (&from, page) in &source.pages {
                    if let Some(index) = source_tiles.position_of(from) {
                        let to = destination.clone().nth(index).unwrap();
                        updates.insert(to, Some(page.clone()));
                    }
                }
            }
            (updates, source.pool.clone())
        };
        self.0
            .mappings
            .borrow_mut()
            .apply(updates, source_pool, predicate)
    }
}

impl Mappings {
    fn apply(
        &mut self,
        mut updates: HashMap<u32, Option<Address>>,
        pool: Option<PoolBinding>,
        predicate: Option<&Predicate>,
    ) -> Result<(), RenderError> {
        let single_pool =
            self.pages.is_empty() || PoolBinding::same_selection(self.pool.as_ref(), pool.as_ref());
        if self.reserved.is_none() && !single_pool {
            let distinct_fixed_pools = matches!(
                (&self.pool, &pool),
                (Some(PoolBinding::Value(_)), Some(PoolBinding::Value(_)))
            );
            updates
                .try_reserve(self.pages.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for (&index, old) in &self.pages {
                updates.entry(index).or_insert_with(|| {
                    if distinct_fixed_pools {
                        None
                    } else {
                        old.retain_pool(pool.as_ref())
                    }
                });
            }
        }
        // Copies can cross heap classes and may contain pages from several
        // pools. Validate every physical source before publishing any change.
        let mut added = 0;
        for address in updates.values().flatten() {
            if let Some(class) = self.reserved
                && !matches!(address, Address::Value(page) if page.pool.allows(class))
            {
                return Err(RenderError::InvalidCall);
            }
            added += 1;
        }
        self.pages
            .try_reserve(added)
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
        // A single heap revision can validate cached bindings only while all
        // pages agree. Mixed heaps fall back to uncached bindings.
        self.pool = if self.reserved.is_some() {
            if self.pages.is_empty() || !single_pool {
                None
            } else {
                pool
            }
        } else {
            PoolBinding::select(predicate, pool, self.pool.clone())
        };
        if changed {
            self.pins = None;
            if self.pages.is_empty() {
                self.pages = HashMap::new();
            }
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
    fn copying_sparse_boxes_moves_only_mapped_pages_and_clears_holes() {
        use crate::graphics::{PixelFormat, modern::TextureDimension};

        let resource = || {
            TileMemory::new(
                TileLayout::texture(
                    [256, 128, 64],
                    1,
                    1,
                    TextureDimension::D3,
                    PixelFormat::Abgr8888,
                    1,
                )
                .unwrap(),
            )
        };
        let source = resource();
        let destination = resource();
        let pool = TilePool::new(2 * u64::from(TILE_BYTES)).unwrap();
        let region = |resource: &TileMemory, [x, y, z]: [u32; 3], tiles, box_size| {
            resource
                .layout()
                .region(
                    TileCoordinate {
                        x,
                        y,
                        z,
                        subresource: 0,
                    },
                    TileRegion { tiles, box_size },
                    true,
                )
                .unwrap()
        };
        for (resource, xyz, tile) in [
            (&source, [2, 2, 1], 1),
            (&source, [0, 2, 1], 0),
            (&destination, [2, 0, 1], 0),
            (&destination, [0, 1, 2], 0),
        ] {
            resource
                .update(
                    Some(&pool),
                    vec![region(resource, xyz, 1, None)],
                    &[TileRange {
                        count: 1,
                        kind: TileRangeKind::Reuse { tile },
                    }],
                    None,
                )
                .unwrap();
        }
        let shape = Some([4, 2, 3]);
        destination
            .copy_mappings(
                region(&destination, [2, 0, 1], 24, shape),
                &source,
                region(&source, [1, 1, 0], 24, shape),
                None,
            )
            .unwrap();
        let page = |xyz| {
            let index = region(&destination, xyz, 1, None).next().unwrap();
            destination.page(index).map(|page| page.id())
        };
        assert_eq!(page([2, 0, 1]), None);
        assert_eq!(page([3, 1, 2]), Some(pool.page(1).unwrap().bytes.id()));
        assert_eq!(page([0, 1, 2]), Some(pool.page(0).unwrap().bytes.id()));
        assert_eq!(destination.0.mappings.borrow().pages.len(), 2);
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
    fn copying_from_another_pool_replaces_the_destination_pool() {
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
        dest.copy_mappings(linear(&dest, 0, 1), &source, linear(&source, 0, 1), None)
            .unwrap();
        assert_eq!(dest.page(0).unwrap().id(), source.page(0).unwrap().id());
        assert!(dest.page(1).is_none());
        dest.update(Some(&b), vec![linear(&dest, 1, 1)], &range, None)
            .unwrap();
        assert!(dest.page(0).is_none());
        assert!(dest.page(1).is_some());
    }

    #[test]
    fn null_only_mapping_switches_reset_previous_pool_only_when_executed() {
        use crate::graphics::GpuPredicate;

        for supplied in [None, Some(false), Some(true)] {
            for execute in [false, true] {
                let a = TilePool::new(2 * u64::from(TILE_BYTES)).unwrap();
                let b = TilePool::new(u64::from(TILE_BYTES)).unwrap();
                let resource = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
                resource
                    .update(
                        Some(&a),
                        vec![linear(&resource, 0, 2)],
                        &[TileRange {
                            count: 2,
                            kind: TileRangeKind::Sequential { first_tile: 0 },
                        }],
                        None,
                    )
                    .unwrap();
                let first = resource.page(0).unwrap().id();
                let second = resource.page(1).unwrap().id();
                let result = GpuPredicate::default();
                let predicate = Predicate {
                    scope: BufferMemory::zeroed(4),
                    value: false,
                    result: result.clone(),
                };
                resource
                    .update(
                        supplied.map(|switches| if switches { &b } else { &a }),
                        vec![linear(&resource, 1, 1)],
                        &[TileRange {
                            count: 1,
                            kind: TileRangeKind::Null,
                        }],
                        Some(&predicate),
                    )
                    .unwrap();
                let switches = supplied == Some(true);
                assert_eq!(resource.accesses(0).len(), if switches { 2 } else { 1 });
                assert_eq!(resource.accesses(1).len(), 2);
                result.finish(Ok(execute));
                assert_eq!(
                    resource.page(0).map(|page| page.id()),
                    (!(switches && execute)).then_some(first),
                );
                assert_eq!(
                    resource.page(1).map(|page| page.id()),
                    (!execute).then_some(second)
                );
            }
        }
    }

    #[test]
    fn conditional_source_pool_resets_only_foreign_destination_tiles() {
        for switched in [false, true] {
            let a = TilePool::new(u64::from(TILE_BYTES)).unwrap();
            let b = TilePool::new(u64::from(TILE_BYTES)).unwrap();
            let source = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
            let destination = TileMemory::new(TileLayout::buffer(2 * TILE_BYTES).unwrap());
            let range = [TileRange {
                count: 1,
                kind: TileRangeKind::Reuse { tile: 0 },
            }];
            source
                .update(Some(&a), vec![linear(&source, 0, 1)], &range, None)
                .unwrap();
            destination
                .update(Some(&a), vec![linear(&destination, 1, 1)], &range, None)
                .unwrap();
            let previous = destination.page(1).unwrap().id();
            let result = crate::graphics::GpuPredicate::default();
            let predicate = Predicate {
                scope: BufferMemory::zeroed(4),
                value: false,
                result: result.clone(),
            };
            source
                .update(
                    Some(&b),
                    vec![linear(&source, 0, 1)],
                    &range,
                    Some(&predicate),
                )
                .unwrap();
            destination
                .copy_mappings(
                    linear(&destination, 0, 1),
                    &source,
                    linear(&source, 0, 1),
                    None,
                )
                .unwrap();
            assert_eq!(destination.accesses(1).len(), 2);
            result.finish(Ok(switched));
            assert_eq!(
                destination.page(0).unwrap().id(),
                source.page(0).unwrap().id()
            );
            assert_eq!(
                destination.page(1).map(|page| page.id()),
                (!switched).then_some(previous)
            );
        }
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
    fn packed_view_drops_its_cached_revision_when_a_later_pool_changes() {
        let [a, b] = [(); 2].map(|_| {
            let memory = TileMemory::new(TileLayout::buffer(TILE_BYTES).unwrap());
            let pool = TilePool::new(u64::from(TILE_BYTES)).unwrap();
            memory
                .update(
                    Some(&pool),
                    vec![linear(&memory, 0, 1)],
                    &[TileRange {
                        count: 1,
                        kind: TileRangeKind::Reuse { tile: 0 },
                    }],
                    None,
                )
                .unwrap();
            memory
        });
        let revision =
            |layers: [&TileMemory; 2]| TileMemory::shared_binding_revision(layers.into_iter());
        let before = revision([&a, &b]).unwrap();
        b.page(0).unwrap().mark_gpu_write();
        assert_eq!(revision([&a, &b]), None);
        assert_eq!(revision([&b, &a]), None);
        assert_eq!(revision([&a, &a]), Some(before));
        assert_ne!(revision([&b, &b]), Some(before));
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
    #[test]
    fn null_ranges_override_only_present_and_pending_mapping_entries() {
        let pool = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let resource = TileMemory::new(TileLayout::buffer(3 * TILE_BYTES).unwrap());
        resource
            .update(
                Some(&pool),
                vec![linear(&resource, 0, 1)],
                &[TileRange {
                    count: 1,
                    kind: TileRangeKind::Reuse { tile: 0 },
                }],
                None,
            )
            .unwrap();
        resource
            .update(
                Some(&pool),
                vec![linear(&resource, 1, 1), linear(&resource, 1, 2)],
                &[
                    TileRange {
                        count: 1,
                        kind: TileRangeKind::Reuse { tile: 0 },
                    },
                    TileRange {
                        count: 2,
                        kind: TileRangeKind::Null,
                    },
                ],
                None,
            )
            .unwrap();
        assert!(resource.page(0).is_some());
        assert!(resource.page(1).is_none());
        assert!(resource.page(2).is_none());
    }
    #[test]
    fn equivalent_opaque_pool_choices_preserve_shared_address_graphs() {
        let a = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let b = TilePool::new(u64::from(TILE_BYTES)).unwrap();
        let predicate = Predicate {
            scope: BufferMemory::zeroed(4),
            value: false,
            result: crate::graphics::GpuPredicate::default(),
        };
        let address = Address::select(
            Some(&predicate),
            Some(Address::Value(a.page(0).unwrap())),
            Some(Address::Value(b.page(0).unwrap())),
        )
        .unwrap();
        let pool = PoolBinding::select(
            Some(&predicate.inverted()),
            Some(PoolBinding::Value(b)),
            Some(PoolBinding::Value(a)),
        );
        assert!(address.same_binding(&address.retain_pool(pool.as_ref()).unwrap()));
    }
}
