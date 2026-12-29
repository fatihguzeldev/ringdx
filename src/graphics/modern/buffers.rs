use crate::graphics::{
    RenderError, Renderer,
    memory::BackingCharge,
    tiled::{TileClass, TileLayout, TileMemory, TilePool},
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

// Stream output appends into a logical resource range. Whole dense
// allocations can be bound in place. Other ranges preserve unwritten
// bytes by loading and storing just that window around each draw.
impl super::StreamOutputBuffer {
    pub(crate) fn bounded(target: &BufferMemory, size: u32, cursor: BufferMemory) -> Self {
        let memory = if size == target.size() && target.tiled_resource().is_none() {
            target.clone()
        } else {
            BufferMemory::zeroed(size)
        };
        Self { memory, cursor }
    }

    pub(crate) fn load(
        &self,
        gpu: &mut impl Renderer,
        target: &BufferMemory,
        offset: u32,
    ) -> Result<(), RenderError> {
        if self.memory.id() != target.id() {
            gpu.copy_modern_buffer(target, offset, &self.memory, 0, self.memory.size())?;
        }
        Ok(())
    }

    pub(crate) fn store(
        &self,
        gpu: &mut impl Renderer,
        target: &BufferMemory,
        offset: u32,
    ) -> Result<(), RenderError> {
        if self.memory.id() != target.id() {
            gpu.copy_modern_buffer(&self.memory, 0, target, offset, self.memory.size())?;
        }
        Ok(())
    }
}

static NEXT_BUFFER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct BufferMemory(Rc<Contents>);

#[derive(Debug)]
struct Contents {
    id: u64,
    size: u32,
    zero_revision: Cell<Option<u64>>,
    charge: RefCell<Option<BackingCharge>>,
    offered: Cell<bool>,
    revision: Cell<u64>,
    cpu: RefCell<Option<Rc<[u8]>>>,
    range_view: Option<(BufferMemory, u32)>,
    binding: Option<Box<BufferBinding>>,
    #[cfg(any(test, target_arch = "wasm32"))]
    indirect: std::cell::OnceCell<RefCell<Option<Box<KnownWords>>>>,
}

enum BufferBinding {
    IndirectUavs,
    Feedback([u32; 2]),
    Resource(TileMemory),
    IndexedPages(TileMemory, u32),
    Pool(TilePool),
    Page(Rc<Cell<u64>>, RefCell<super::multisample::DepthRegions>),
}

impl std::fmt::Debug for BufferBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IndirectUavs => formatter.write_str("IndirectUavs"),
            Self::Feedback(layout) => formatter
                .debug_tuple("SamplerFeedback")
                .field(layout)
                .finish(),
            Self::Resource(memory) => formatter
                .debug_tuple("TiledResource")
                .field(memory.layout())
                .finish(),
            Self::IndexedPages(_, words) => {
                formatter.debug_tuple("IndexedPages").field(words).finish()
            }
            Self::Pool(pool) => formatter
                .debug_tuple("TilePool")
                .field(&pool.size())
                .finish(),
            Self::Page(epoch, _) => formatter
                .debug_tuple("PhysicalTile")
                .field(&epoch.get())
                .finish(),
        }
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
const MAX_KNOWN_WORDS: usize = 32;
#[cfg(any(test, target_arch = "wasm32"))]
const MAX_SNAPSHOT_BYTES: u32 = 64 * 1024;

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Debug)]
struct KnownWords {
    base: Option<Rc<[u8]>>,
    writes: Vec<(u32, u32)>,
}

#[derive(Clone)]
pub struct WeakBufferMemory(Weak<Contents>);

impl WeakBufferMemory {
    pub fn is_live(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(crate) fn upgrade(&self) -> Option<BufferMemory> {
        self.0.upgrade().map(BufferMemory)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn refers_to(&self, memory: &BufferMemory) -> bool {
        std::ptr::eq(self.0.as_ptr(), Rc::as_ptr(&memory.0))
    }
}

impl BufferMemory {
    pub(crate) fn new(bytes: Rc<[u8]>) -> Self {
        Self::allocate(bytes.len() as u32, Some(bytes), false, false)
    }

    pub(crate) fn new_indirect(bytes: Rc<[u8]>) -> Self {
        Self::allocate(bytes.len() as u32, Some(bytes), false, true)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn device_allocation(size: u32) -> Self {
        Self::allocate(size, None, false, false)
    }

    pub(crate) fn zeroed(size: u32) -> Self {
        Self::allocate(size, None, true, false)
    }

    // All root UAVs in this stream can name the same GPU word. They share
    // one backing and must be packed into one writable WebGPU binding.
    pub(crate) fn indirect_uavs(size: u32) -> Self {
        let mut buffer = Self::zeroed(size);
        Rc::get_mut(&mut buffer.0).unwrap().binding = Some(Box::new(BufferBinding::IndirectUavs));
        buffer
    }

    pub(crate) fn shares_indirect_uavs(&self) -> bool {
        matches!(self.0.binding.as_deref(), Some(BufferBinding::IndirectUavs))
    }

    pub(crate) fn physical_tile(size: u32, epoch: Rc<Cell<u64>>) -> Self {
        let mut buffer = Self::zeroed(size);
        Rc::get_mut(&mut buffer.0).unwrap().binding =
            Some(Box::new(BufferBinding::Page(epoch, RefCell::default())));
        buffer
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn is_physical_tile(&self) -> bool {
        matches!(self.0.binding.as_deref(), Some(BufferBinding::Page(..)))
    }

    pub(crate) fn depth_regions(&self) -> &RefCell<super::multisample::DepthRegions> {
        let Some(BufferBinding::Page(_, regions)) = self.0.binding.as_deref() else {
            unreachable!("only physical tiles carry depth regions")
        };
        regions
    }

    pub(crate) fn with_tiled_resource(size: u32, memory: TileMemory, indirect: bool) -> Self {
        let mut buffer = Self::allocate(size, None, false, indirect);
        Rc::get_mut(&mut buffer.0).unwrap().binding =
            Some(Box::new(BufferBinding::Resource(memory)));
        buffer
    }

    // Large read-only SRV payloads bind a directory of one word per tile.
    // Its byte size remains distinct from the virtual extent in words.
    pub(crate) fn indexed_pages(words: u32) -> Option<Self> {
        let layout = TileLayout::word_buffer(words)?;
        let mut buffer = Self::allocate(layout.total_tiles() * 4, None, false, false);
        let pages = TileMemory::reserved(layout, TileClass::Buffer);
        Rc::get_mut(&mut buffer.0)?.binding =
            Some(Box::new(BufferBinding::IndexedPages(pages, words)));
        Some(buffer)
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn indexed_words(&self) -> Option<u32> {
        match self.0.binding.as_deref()? {
            BufferBinding::IndexedPages(_, words) => Some(*words),
            _ => None,
        }
    }

    pub(crate) fn with_tile_pool(pool: TilePool) -> Self {
        let mut buffer = Self::allocate(0, None, false, false);
        Rc::get_mut(&mut buffer.0).unwrap().binding = Some(Box::new(BufferBinding::Pool(pool)));
        buffer
    }

    pub(crate) fn feedback(size: u32, layout: [u32; 2]) -> Self {
        let mut buffer = Self::zeroed(size);
        Rc::get_mut(&mut buffer.0).unwrap().binding =
            Some(Box::new(BufferBinding::Feedback(layout)));
        buffer
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn feedback_layout(&self) -> Option<[u32; 2]> {
        match self.0.binding.as_deref()? {
            BufferBinding::Feedback(layout) => Some(*layout),
            _ => None,
        }
    }

    pub(crate) fn tiled_resource(&self) -> Option<&TileMemory> {
        match self.0.binding.as_deref()? {
            BufferBinding::Resource(memory) | BufferBinding::IndexedPages(memory, _) => {
                Some(memory)
            }
            BufferBinding::IndirectUavs
            | BufferBinding::Pool(_)
            | BufferBinding::Page(..)
            | BufferBinding::Feedback(_) => None,
        }
    }

    pub(crate) fn tile_pool(&self) -> Option<&TilePool> {
        match self.0.binding.as_deref()? {
            BufferBinding::Pool(pool) => Some(pool),
            BufferBinding::IndirectUavs
            | BufferBinding::Resource(_)
            | BufferBinding::IndexedPages(..)
            | BufferBinding::Page(..)
            | BufferBinding::Feedback(_) => None,
        }
    }

    pub fn is_initial_zero(&self) -> bool {
        self.0.zero_revision.get() == Some(self.revision())
    }

    fn allocate(size: u32, cpu: Option<Rc<[u8]>>, zero_on_create: bool, _indirect: bool) -> Self {
        Self(Rc::new(Contents {
            id: NEXT_BUFFER.fetch_add(1, Ordering::Relaxed),
            size,
            zero_revision: Cell::new(zero_on_create.then_some(0)),
            charge: RefCell::new(None),
            offered: Cell::new(false),
            revision: Cell::new(0),
            cpu: RefCell::new(cpu),
            range_view: None,
            binding: None,
            #[cfg(any(test, target_arch = "wasm32"))]
            indirect: if _indirect {
                RefCell::new(None).into()
            } else {
                Default::default()
            },
        }))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn size(&self) -> u32 {
        self.0.size
    }

    pub(crate) fn set_charge(&self, charge: Option<crate::graphics::AllocationCharge>) {
        self.0
            .charge
            .replace(charge.map(|_charge| BackingCharge::Dedicated { _charge }));
    }

    pub(crate) fn set_shared_charge(&self, charge: &Rc<crate::graphics::AllocationCharge>) {
        self.0.charge.replace(Some(BackingCharge::Shared {
            _lease: charge.clone(),
        }));
    }

    pub(crate) fn is_offered(&self) -> bool {
        self.0
            .range_view
            .as_ref()
            .map_or_else(|| self.0.offered.get(), |(source, _)| source.is_offered())
    }

    pub(crate) fn set_offered(&self, value: bool) {
        self.0.offered.set(value);
    }

    pub(crate) fn reset_discarded_contents(&self) {
        let revision = self.mark_gpu_write();
        self.0.zero_revision.set(Some(revision));
    }

    pub fn revision(&self) -> u64 {
        self.0
            .range_view
            .as_ref()
            .map_or_else(|| self.0.revision.get(), |(source, _)| source.revision())
    }

    pub fn cpu_contents(&self) -> Option<Rc<[u8]>> {
        if let Some((source, offset)) = &self.0.range_view {
            if self.size() == 0 {
                return Some(Rc::from([]));
            }
            let bytes = source.cpu_contents()?;
            return Some(Rc::from(
                &bytes[*offset as usize..(*offset + self.size()) as usize],
            ));
        }
        self.0.cpu.borrow().clone()
    }

    pub(crate) fn range_view(&self, offset: u32, limit: u32) -> Self {
        let available = self.size().saturating_sub(offset);
        // Ranged constant bindings on placed buffers are relative to the
        // resource. Keep a single backing and clip before adding its offset.
        let (source, base) = self.view_source().unwrap_or((self, 0));
        Self(Rc::new(Contents {
            charge: RefCell::new(None),
            id: NEXT_BUFFER.fetch_add(1, Ordering::Relaxed),
            size: available.min(limit),
            zero_revision: Cell::new(None),
            offered: Cell::new(false),
            revision: Cell::new(0),
            cpu: RefCell::default(),
            range_view: Some((source.clone(), base.saturating_add(offset))),
            binding: None,
            #[cfg(any(test, target_arch = "wasm32"))]
            indirect: Default::default(),
        }))
    }

    pub(crate) fn view_source(&self) -> Option<(&BufferMemory, u32)> {
        self.0
            .range_view
            .as_ref()
            .map(|(source, offset)| (source, *offset))
    }

    pub fn downgrade(&self) -> WeakBufferMemory {
        WeakBufferMemory(Rc::downgrade(&self.0))
    }

    pub(crate) fn is_uniquely_owned(&self) -> bool {
        Rc::strong_count(&self.0) == 1
    }

    fn advance_revision(&self) -> u64 {
        let revision = self.revision().wrapping_add(1);
        self.0.revision.set(revision);
        if let Some(BufferBinding::Page(epoch, _)) = self.0.binding.as_deref() {
            epoch.set(epoch.get().wrapping_add(1));
        }
        revision
    }

    /// Modify a CPU-resident allocation without changing previously captured snapshots.
    pub(crate) fn write_upload(
        &self,
        start: usize,
        bytes: &[u8],
    ) -> Result<(), crate::graphics::RenderError> {
        use crate::graphics::RenderError;

        let size = self.size() as usize;
        let end = start
            .checked_add(bytes.len())
            .filter(|&n| n <= size)
            .ok_or(RenderError::InvalidCall)?;
        let mut cpu = self.0.cpu.borrow_mut();
        if let Some(data) = cpu.as_mut().and_then(Rc::get_mut) {
            data[start..end].copy_from_slice(bytes);
        } else if bytes.len() == size {
            *cpu = Some(Rc::from(bytes));
        } else {
            let mut data = Vec::new();
            data.try_reserve_exact(size)
                .map_err(|_| RenderError::OutOfMemory)?;
            match cpu.as_deref() {
                Some(old) => data.extend_from_slice(old),
                None if self.is_initial_zero() => data.resize(size, 0),
                None => return Err(RenderError::WouldBlock),
            }
            data[start..end].copy_from_slice(bytes);
            *cpu = Some(data.into());
        }
        self.discard_known_words();
        self.advance_revision();
        Ok(())
    }

    pub(crate) fn replace_cpu_contents(&self, bytes: Rc<[u8]>) {
        debug_assert_eq!(bytes.len(), self.size() as usize);
        *self.0.cpu.borrow_mut() = Some(bytes);
        self.discard_known_words();
        self.advance_revision();
    }

    pub fn mark_gpu_write(&self) -> u64 {
        *self.0.cpu.borrow_mut() = None;
        self.discard_known_words();
        self.advance_revision()
    }

    fn discard_known_words(&self) {
        #[cfg(any(test, target_arch = "wasm32"))]
        if let Some(track) = self.0.indirect.get() {
            *track.borrow_mut() = None;
        }
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn track_indirect_words(&self) {
        self.0.indirect.get_or_init(RefCell::default);
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn tracks_indirect_words(&self) -> bool {
        self.0.indirect.get().is_some()
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn mark_gpu_word_writes(&self, writes: impl IntoIterator<Item = (u32, u32)>) -> u64 {
        let Some(track) = self.0.indirect.get() else {
            return self.mark_gpu_write();
        };
        let cpu = self.0.cpu.take();
        let mut track = track.borrow_mut();
        let known = track.get_or_insert_with(|| {
            Box::new(KnownWords {
                // Large argument arrays can retain their explicitly proved words
                // without keeping a second copy of their original upload alive.
                base: cpu.filter(|_| self.size() <= MAX_SNAPSHOT_BYTES),
                writes: Vec::new(),
            })
        });
        for (offset, word) in writes {
            if let Some(entry) = known.writes.iter_mut().find(|item| item.0 == offset) {
                entry.1 = word;
            } else if known.writes.len() == MAX_KNOWN_WORDS {
                *track = None;
                break;
            } else {
                known.writes.push((offset, word));
            }
        }
        self.advance_revision()
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn mark_gpu_word_copy(
        &self,
        source: &Self,
        source_offset: u32,
        destination_offset: u32,
        size: u32,
    ) -> u64 {
        let mut words = [0; MAX_KNOWN_WORDS];
        if (destination_offset | size).is_multiple_of(4)
            && destination_offset
                .checked_add(size)
                .is_some_and(|end| end <= self.size())
            && let Some(words) = words.get_mut(..size as usize / 4)
            && source.read_known_words(source_offset, words)
        {
            return self.mark_gpu_word_writes(
                words
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(i, value)| (destination_offset + i as u32 * 4, value)),
            );
        }
        self.mark_gpu_write()
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn read_known_words(&self, offset: u32, words: &mut [u32]) -> bool {
        let bytes = words
            .len()
            .checked_mul(4)
            .and_then(|size| u32::try_from(size).ok());
        if !offset.is_multiple_of(4)
            || bytes
                .and_then(|size| offset.checked_add(size))
                .is_none_or(|end| end > self.size())
        {
            return false;
        }
        if self.is_initial_zero() {
            words.fill(0);
            return true;
        }
        let cpu = self.0.cpu.borrow();
        if let Some(cpu) = cpu.as_ref() {
            let start = offset as usize;
            for (word, bytes) in words.iter_mut().zip(cpu[start..].chunks_exact(4)) {
                *word = u32::from_le_bytes(bytes.try_into().unwrap());
            }
            return true;
        }
        let Some(track) = self.0.indirect.get() else {
            return false;
        };
        let track = track.borrow();
        let Some(known) = track.as_ref() else {
            return false;
        };
        for (index, word) in words.iter_mut().enumerate() {
            let address = offset + index as u32 * 4;
            if let Some(&(_, exact)) = known.writes.iter().find(|item| item.0 == address) {
                *word = exact;
            } else if let Some(base) = &known.base {
                let address = address as usize;
                *word = u32::from_le_bytes(base[address..address + 4].try_into().unwrap());
            } else {
                return false;
            }
        }
        true
    }

    pub fn accept_readback(&self, revision: u64, bytes: Rc<[u8]>) -> bool {
        if revision != self.revision() || bytes.len() != self.size() as usize {
            return false;
        }
        *self.0.cpu.borrow_mut() = Some(bytes);
        self.discard_known_words();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dxbc as dxbc_fixture;

    #[test]
    fn nested_buffer_ranges_stop_at_the_logical_resource_end() {
        let heap = BufferMemory::new(Rc::from([0, 1, 2, 3, 4, 5, 6, 7]));
        let resource = heap.range_view(2, 4);
        let binding = resource.range_view(2, 8);
        let (source, offset) = binding.view_source().unwrap();
        assert_eq!((source.id(), offset), (heap.id(), 4));
        assert_eq!(&*binding.cpu_contents().unwrap(), &[4, 5]);
        assert_eq!(resource.range_view(u32::MAX, 8).size(), 0);
        heap.mark_gpu_write();
        assert_eq!(heap.revision(), binding.revision());
        assert!(binding.cpu_contents().is_none());
    }

    #[test]
    fn readback_cannot_replace_a_newer_buffer_version() {
        let memory = BufferMemory::new(Rc::from([1, 2, 3, 4]));
        let captured = memory.cpu_contents().unwrap();
        let written = memory.mark_gpu_write();
        assert!(memory.cpu_contents().is_none());
        assert!(memory.accept_readback(written, Rc::from([4, 3, 2, 1])));
        memory.replace_cpu_contents(Rc::from([5, 6, 7, 8]));
        assert!(!memory.accept_readback(written, Rc::from([4, 3, 2, 1])));
        assert_eq!(&*captured, &[1, 2, 3, 4]);
        assert_eq!(&*memory.cpu_contents().unwrap(), &[5, 6, 7, 8]);
    }

    #[test]
    fn exact_dispatch_words_follow_the_view_and_buffer_revision() {
        use crate::shaders::dxbc::ComputeShader;
        let initial = [0u32, 1, 22, 3]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Rc<[u8]>>();
        let memory = BufferMemory::new_indirect(initial);
        assert!(memory.tracks_indirect_words());
        let shader = ComputeShader::parse(&dxbc_fixture::compute_fill_shader_from(7)).unwrap();
        let atomic =
            ComputeShader::parse(&dxbc_fixture::compute_structured_atomic_shader()).unwrap();
        let first = shader.indirect_writes(0, [1, 1, 1], 0, 4).unwrap();
        let last = shader.indirect_writes(0, [1, 1, 1], 8, 8).unwrap();
        assert!(shader.indirect_writes(0, [1, 2, 1], 0, 4).is_none());
        assert!(atomic.indirect_writes(0, [1, 1, 1], 0, 4).is_none());
        memory.mark_gpu_word_writes(first);
        let written = memory.mark_gpu_word_writes(last);
        let mut words = [0; 4];
        assert!(memory.cpu_contents().is_none());
        assert!(memory.read_known_words(0, &mut words));
        assert_eq!(words, [7, 1, 7, 8]);
        memory.mark_gpu_write();
        assert!(!memory.read_known_words(0, &mut words));
        assert!(!memory.accept_readback(written, Rc::from([0; 16])));
        memory.mark_gpu_word_writes([(4, 31)]);
        assert!(memory.read_known_words(4, &mut words[..1]));
        assert_eq!(words[0], 31);
        assert!(!memory.read_known_words(0, &mut words));
    }

    #[test]
    fn exact_copies_preserve_untouched_words_and_unknown_copies_invalidate() {
        let source = BufferMemory::new(Rc::from([4, 0, 0, 0, 5, 0, 0, 0]));
        let first = BufferMemory::new_indirect(Rc::from([8, 0, 0, 0, 9, 0, 0, 0]));
        let second = BufferMemory::new_indirect(Rc::from([10, 0, 0, 0, 11, 0, 0, 0]));
        first.mark_gpu_word_copy(&source, 4, 0, 4);
        second.mark_gpu_word_copy(&first, 0, 4, 4);
        let mut words = [0; 2];
        assert!(second.cpu_contents().is_none());
        assert!(second.read_known_words(0, &mut words));
        assert_eq!(words, [10, 5]);
        source.mark_gpu_write();
        second.mark_gpu_word_copy(&source, 0, 0, 4);
        assert!(!second.read_known_words(0, &mut words));
    }

    #[test]
    fn a_sparse_write_releases_a_large_indirect_upload() {
        let upload = Rc::<[u8]>::from(vec![0; MAX_SNAPSHOT_BYTES as usize + 4]);
        let weak = Rc::downgrade(&upload);
        let memory = BufferMemory::new_indirect(upload);
        memory.mark_gpu_word_writes([(0, 9)]);
        assert!(weak.upgrade().is_none());
        let mut word = [0];
        assert!(memory.read_known_words(0, &mut word));
        assert_eq!(word, [9]);
        assert!(!memory.read_known_words(4, &mut word));
    }
}
