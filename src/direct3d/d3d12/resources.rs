use super::{
    Device, Error, ResourceState, Result,
    state::{Class, Tracking},
};
use crate::{
    dxgi,
    graphics::{Renderer, modern::BufferMemory},
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeMap,
    rc::{Rc, Weak},
};

mod allocation;
mod mapping;
pub(super) use mapping::Uploads;
pub use mapping::{BufferLease, MappedBuffer};

pub(super) const PLACEMENT_ALIGNMENT: u32 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapType {
    Default,
    Upload,
    Readback,
}

impl HeapType {
    fn class(self) -> Class {
        match self {
            Self::Default => Class::Buffer,
            Self::Upload => Class::Upload,
            Self::Readback => Class::Readback,
        }
    }
}

struct Allocation {
    device: super::device::Owner,
    kind: HeapType,
    flags: u32,
    largest_view: Cell<u32>,
    memory: BufferMemory,
    address: u64,
    active: Option<Box<RefCell<Active>>>,
    mappings: OnceCell<Box<mapping::Mappings>>,
}

#[derive(Clone)]
pub struct BufferHeap(Rc<Allocation>);

impl BufferHeap {
    pub fn size(&self) -> u32 {
        self.0.memory.size()
    }

    pub fn kind(&self) -> HeapType {
        self.0.kind
    }

    fn place(
        &self,
        offset: u32,
        size: u32,
        initial: ResourceState,
        allow_uav: bool,
    ) -> Result<Buffer> {
        if size == 0
            || allow_uav && self.kind() != HeapType::Default
            || !allow_uav && initial == ResourceState::UNORDERED_ACCESS
            || !offset.is_multiple_of(PLACEMENT_ALIGNMENT)
            || offset.checked_add(size).is_none_or(|end| end > self.size())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let view = Rc::new(View {
            heap: self.clone(),
            allow_uav,
            offset,
            size,
            tracking: Tracking::new(self.kind().class(), initial)?,
        });
        self.0.largest_view.set(size.max(self.0.largest_view.get()));
        let key = (
            self.0.address + u64::from(offset),
            Rc::as_ptr(&view) as usize,
        );
        self.0
            .device
            .addresses()
            .0
            .borrow_mut()
            .insert(key, Rc::downgrade(&view));
        Ok(Buffer(view))
    }
}

/// Equal GPU addresses can have multiple live placed views. A VA-only
/// operation must never silently pick an arbitrary alias generation.
#[derive(Default)]
pub(super) struct AddressSpace(RefCell<BTreeMap<(u64, usize), Weak<View>>>);

struct View {
    allow_uav: bool,
    heap: BufferHeap,
    offset: u32,
    size: u32,
    tracking: Tracking,
}

impl Drop for View {
    fn drop(&mut self) {
        let heap = &self.heap.0;
        let key = (
            heap.address + u64::from(self.offset),
            self as *const Self as usize,
        );
        heap.device.addresses().0.borrow_mut().remove(&key);
    }
}

/// The public buffer is a view of one charged allocation. Placed aliases share the same bytes.
#[derive(Clone)]
pub struct Buffer(Rc<View>);

pub(super) struct WeakBuffer(Weak<View>);

impl WeakBuffer {
    pub(super) fn upgrade(&self) -> Result<Buffer> {
        self.0.upgrade().map(Buffer).ok_or(Error::INVALID_ARGUMENT)
    }
}

impl Device {
    pub(crate) fn buffer_address(&self, address: u64) -> Result<(Buffer, u32)> {
        self.check_live()?;
        let owner = self.owner();
        let addresses = owner.addresses().0.borrow();
        let mut candidates = addresses.range(..=(address, usize::MAX)).rev();
        let (&(start, _), weak) = candidates.next().ok_or(Error::INVALID_ARGUMENT)?;
        let nearest = weak.upgrade().ok_or(Error::INVALID_ARGUMENT)?;
        let heap = &nearest.heap.0;
        if address - heap.address >= u64::from(heap.memory.size()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let delta = address - start;
        if heap.active.is_none() {
            return Ok((Buffer(nearest), delta as u32));
        }
        let mut found =
            (delta < u64::from(nearest.size)).then(|| (Buffer(nearest.clone()), delta as u32));
        let span = u64::from(heap.largest_view.get());
        for (&(base, _), weak) in candidates {
            let delta = address - base;
            if base < heap.address || delta >= span {
                break;
            }
            let view = weak.upgrade().ok_or(Error::INVALID_ARGUMENT)?;
            if delta < u64::from(view.size) && found.replace((Buffer(view), delta as u32)).is_some()
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        found.ok_or(Error::INVALID_ARGUMENT)
    }

    fn validate_buffer_size(&self, size: u32) -> Result<()> {
        self.check_live()?;
        if size == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if u64::from(size).next_multiple_of(4) > self.buffer_limit() {
            return Err(Error::OUT_OF_MEMORY);
        }
        Ok(())
    }

    fn allocate_buffer(
        &self,
        kind: HeapType,
        size: u32,
        placed: bool,
        flags: u32,
    ) -> Result<BufferHeap> {
        if placed {
            self.validate_buffer_heap(size, flags)?;
        } else {
            self.validate_buffer_size(size)?;
        }
        let device = self.owner();
        let charge = device
            .adapter()
            .charge(self.process(), u64::from(size).next_multiple_of(4))?;
        let memory = BufferMemory::zeroed(size);
        memory.set_charge(Some(charge));
        Ok(BufferHeap(Rc::new(Allocation {
            device,
            kind,
            flags,
            largest_view: Cell::default(),
            memory,
            address: self.reserve_gpu_address(u64::from(size))?,
            active: placed.then(Box::default),
            mappings: OnceCell::new(),
        })))
    }

    /// The originating API already owns the allocation and its charge.
    pub(crate) fn import_interop_buffer(&self, memory: BufferMemory) -> Result<Buffer> {
        self.check_live()?;
        let size = memory.size();
        if size == 0 || u64::from(size).next_multiple_of(4) > self.buffer_limit() {
            return Err(Error::INVALID_ARGUMENT);
        }
        BufferHeap(Rc::new(Allocation {
            device: self.owner(),
            kind: HeapType::Default,
            flags: 0,
            largest_view: Cell::default(),
            memory,
            address: self.reserve_gpu_address(u64::from(size))?,
            active: None,
            mappings: OnceCell::new(),
        }))
        .place(0, size, ResourceState::COMMON, true)
    }

    pub fn create_buffer_heap(&self, kind: HeapType, size: u32) -> Result<BufferHeap> {
        self.create_buffer_heap_with_flags(kind, size, 0)
    }
    pub(crate) fn create_buffer_heap_with_flags(
        &self,
        kind: HeapType,
        size: u32,
        flags: u32,
    ) -> Result<BufferHeap> {
        self.allocate_buffer(kind, size, true, flags)
    }

    pub(crate) fn validate_buffer_heap(&self, size: u32, flags: u32) -> Result<()> {
        if flags & !0xc0 != 0 {
            return Err(Error::UNSUPPORTED);
        }
        if !size.is_multiple_of(PLACEMENT_ALIGNMENT) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.validate_buffer_size(size)
    }

    pub fn create_buffer(
        &self,
        kind: HeapType,
        size: u32,
        initial: ResourceState,
    ) -> Result<Buffer> {
        self.create_committed_buffer(kind, size, initial, kind == HeapType::Default)
    }

    pub(crate) fn create_committed_buffer(
        &self,
        kind: HeapType,
        size: u32,
        initial: ResourceState,
        allow_uav: bool,
    ) -> Result<Buffer> {
        if !kind.class().allows(initial)
            || allow_uav && kind != HeapType::Default
            || !allow_uav && initial == ResourceState::UNORDERED_ACCESS
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.allocate_buffer(kind, size, false, 0)?
            .place(0, size, initial, allow_uav)
    }

    pub fn create_placed_buffer(
        &self,
        heap: &BufferHeap,
        offset: u32,
        size: u32,
        initial: ResourceState,
    ) -> Result<Buffer> {
        self.create_placed_buffer_view(
            heap,
            offset,
            size,
            initial,
            heap.kind() == HeapType::Default,
        )
    }

    pub(crate) fn create_placed_buffer_view(
        &self,
        heap: &BufferHeap,
        offset: u32,
        size: u32,
        initial: ResourceState,
        allow_uav: bool,
    ) -> Result<Buffer> {
        self.check_live()?;
        if !heap.0.device.same_device(self.dxgi_device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        heap.place(offset, size, initial, allow_uav)
    }
}

impl Buffer {
    pub fn size(&self) -> u32 {
        self.0.size
    }

    pub fn heap_type(&self) -> HeapType {
        self.0.heap.kind()
    }

    pub fn state(&self) -> ResourceState {
        self.tracking().state()
    }

    pub fn gpu_virtual_address(&self) -> u64 {
        self.0.heap.0.address + u64::from(self.0.offset)
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub(super) fn overlaps(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0.heap.0, &other.0.heap.0)
            && self.0.offset < other.0.offset + other.size()
            && other.0.offset < self.0.offset + self.size()
    }

    pub(super) fn weak_view(&self) -> WeakBuffer {
        WeakBuffer(Rc::downgrade(&self.0))
    }

    pub(crate) fn weak_native(&self) -> Weak<dyn std::any::Any> {
        Rc::<View>::downgrade(&self.0)
    }

    pub(crate) fn device(&self) -> &dxgi::Device {
        &self.0.heap.0.device
    }

    pub(crate) fn allows_uav(&self) -> bool {
        self.0.allow_uav
    }

    pub(crate) fn heap_flags(&self) -> u32 {
        self.0.heap.0.flags
    }

    pub(super) fn is_placed(&self) -> bool {
        self.0.heap.0.active.is_some()
    }

    pub(super) fn memory(&self) -> &BufferMemory {
        &self.0.heap.0.memory
    }

    pub(super) fn tracking(&self) -> &Tracking {
        &self.0.tracking
    }

    pub(super) fn offset(&self, start: u32, size: u32) -> Result<u32> {
        if start.checked_add(size).is_none_or(|end| end > self.size()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(self.0.offset + start)
    }

    pub fn write(&self, offset: u32, bytes: &[u8]) -> Result<()> {
        self.device().check_live()?;
        if self.heap_type() != HeapType::Upload {
            return Err(Error::INVALID_ARGUMENT);
        }
        let count = u32::try_from(bytes.len()).map_err(|_| Error::INVALID_ARGUMENT)?;
        let start = self.offset(offset, count)? as usize;
        if !bytes.is_empty() {
            self.memory().write_upload(start, bytes)?;
        }
        Ok(())
    }

    pub async fn readback(
        &self,
        renderer: &mut impl Renderer,
        offset: u32,
        size: u32,
    ) -> Result<Rc<[u8]>> {
        self.device().check_renderer(renderer)?;
        if self.heap_type() != HeapType::Readback {
            return Err(Error::INVALID_ARGUMENT);
        }
        let start = self.offset(offset, size)? as usize;
        if size == 0 {
            return Ok(Rc::from([]));
        }
        let memory = self.memory();
        if memory.cpu_contents().is_none() {
            renderer.synchronize_modern_buffer(memory).await?;
        }
        self.device().check_live()?;
        let bytes = memory.cpu_contents().ok_or(Error::WAS_STILL_DRAWING)?;
        Ok(if size == memory.size() {
            bytes
        } else {
            Rc::from(&bytes[start..start + size as usize])
        })
    }
}

// Live intervals are disjoint. Weak identities keep a heap from owning its own views.
type Active = BTreeMap<u32, Weak<View>>;

#[derive(Default)]
pub(super) struct AliasChanges<'a>(BTreeMap<u64, (&'a RefCell<Active>, Active)>);

impl<'a> AliasChanges<'a> {
    pub(super) fn activate(&mut self, buffer: &'a Buffer, before: Option<&Buffer>) -> Result<()> {
        let Some(active) = buffer.0.heap.0.active.as_deref() else {
            return Ok(());
        };
        let id = buffer.memory().id();
        let start = buffer.0.offset;
        let matches = |view: &Weak<View>| view.as_ptr() == Rc::as_ptr(&buffer.0);
        // A steady-state placement needs no copy of the interval map.
        if before.is_none()
            && !self.0.contains_key(&id)
            && active.borrow().get(&start).is_some_and(matches)
        {
            return Ok(());
        }
        let (_, intervals) = self
            .0
            .entry(id)
            .or_insert_with(|| (active, active.borrow().clone()));
        if let Some(before) = before {
            if intervals
                .get(&before.0.offset)
                .is_none_or(|v| v.as_ptr() != Rc::as_ptr(&before.0))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            intervals.remove(&before.0.offset);
        }
        let end = start + buffer.size();
        if let Some(other) = intervals
            .range(..end)
            .rev()
            .find_map(|(_, view)| view.upgrade())
        {
            if Rc::ptr_eq(&buffer.0, &other) {
                return Ok(());
            }
            if start < other.offset + other.size {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        intervals.insert(start, Rc::downgrade(&buffer.0));
        Ok(())
    }

    pub(super) fn publish(self) {
        for (active, intervals) in self.0.into_values() {
            active.replace(intervals);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ResourceState as S, *};
    use crate::graphics::{Clear, Draw, RenderError};

    struct Gpu;

    impl Renderer for Gpu {
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    fn device() -> Device {
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        super::super::Devices::default()
            .create(1, adapter, &Gpu)
            .unwrap()
    }

    #[test]
    fn root_addresses_exclude_padding_and_expire_without_pinning_allocations() {
        let device = device();
        let buffer = device
            .create_buffer(HeapType::Default, 32, ResourceState::COMMON)
            .unwrap();
        let base = buffer.gpu_virtual_address();
        let (resolved, offset) = device.buffer_address(base + 31).unwrap();
        assert!(resolved.same_object(&buffer));
        assert_eq!(offset, 31);
        assert!(device.buffer_address(base + 32).is_err());
        assert!(device.buffer_address(base - 1).is_err());
        assert!(device.buffer_address(u64::MAX).is_err());
        drop((buffer, resolved));
        assert!(device.buffer_address(base).is_err());
        assert!(device.owner().addresses().0.borrow().is_empty());
    }

    #[test]
    fn placed_gpu_addresses_require_a_unique_live_view_and_keep_per_resource_flags() {
        let d = device();
        let heap = d
            .create_buffer_heap_with_flags(HeapType::Default, 131072, 0xc0)
            .unwrap();
        let wide = d
            .create_placed_buffer_view(&heap, 0, 65568, ResourceState::COMMON, false)
            .unwrap();
        let narrow = d
            .create_placed_buffer_view(&heap, 65536, 16, ResourceState::COMMON, true)
            .unwrap();
        let start = narrow.gpu_virtual_address();
        assert_eq!(start, wide.gpu_virtual_address() + 65536);
        assert!(narrow.allows_uav() && !wide.allows_uav());
        assert_eq!(wide.heap_flags(), 0xc0);
        assert!(matches!(d.buffer_address(start), Err(Error::UNSUPPORTED)));
        assert!(d.buffer_address(start + 16).unwrap().0.same_object(&wide));
        drop((heap, wide));
        let (resolved, offset) = d.buffer_address(start + 15).unwrap();
        assert!(resolved.same_object(&narrow));
        assert_eq!(offset, 15);
        drop((resolved, narrow));
        assert!(d.buffer_address(start).is_err());
    }

    #[test]
    fn placed_aliases_keep_one_charge_and_preserve_old_upload_snapshots() {
        let device = device();
        let usage = || {
            device
                .dxgi_device()
                .adapter()
                .query_video_memory_info(1, 0, 0)
                .unwrap()
                .current_usage
        };
        let heap = device.create_buffer_heap(HeapType::Upload, 131072).unwrap();
        let place = |offset| device.create_placed_buffer(&heap, offset, 8, S::GENERIC_READ);
        assert!(place(1).is_err());
        assert!(place(131072).is_err());
        let first = place(0).unwrap();
        let alias = place(0).unwrap();
        let other = place(65536).unwrap();
        assert_eq!(first.gpu_virtual_address(), alias.gpu_virtual_address());
        assert_eq!(
            other.gpu_virtual_address(),
            first.gpu_virtual_address() + 65536
        );
        assert!(!first.same_object(&alias));
        assert_eq!(usage(), 131072);
        drop(heap);
        first.write(1, &[1, 2, 3]).unwrap();
        let old = first.memory().cpu_contents().unwrap();
        alias.write(2, &[4]).unwrap();
        other.write(0, &[5]).unwrap();
        assert_eq!(alias.write(u32::MAX, &[6]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(alias.write(8, &[6]), Err(Error::INVALID_ARGUMENT));
        let current = first.memory().cpu_contents().unwrap();
        assert_eq!(&old[..4], &[0, 1, 2, 3]);
        assert_eq!(&current[..4], &[0, 1, 4, 3]);
        assert_eq!(current[65536], 5);
        drop((first, alias));
        assert_eq!(usage(), 131072);
        drop(other);
        assert_eq!(usage(), 0);
    }

    #[test]
    fn interop_import_reuses_the_charged_storage() {
        let device = device();
        let memory = BufferMemory::zeroed(16);
        let view = device.import_interop_buffer(memory.clone()).unwrap();
        assert_eq!(view.memory().id(), memory.id());
        assert_eq!(view.state(), S::COMMON);
        assert_eq!(view.heap_type(), HeapType::Default);
        assert_eq!(
            device
                .dxgi_device()
                .adapter()
                .query_video_memory_info(1, 0, 0)
                .unwrap()
                .current_usage,
            0
        );
    }

    #[test]
    fn reject_cross_device_placements_and_invalid_heap_states() {
        let first = device();
        let other = device();
        let heap = first.create_buffer_heap(HeapType::Readback, 65536).unwrap();
        assert!(
            other
                .create_placed_buffer(&heap, 0, 4, S::COPY_DEST)
                .is_err()
        );
        assert!(
            first
                .create_placed_buffer(&heap, 0, 4, S::COPY_SOURCE)
                .is_err()
        );
        assert!(
            first
                .create_buffer(HeapType::Default, 0, S::COMMON)
                .is_err()
        );
        assert!(
            first
                .create_buffer(HeapType::Default, 8, S::COPY_SOURCE | S::COPY_DEST)
                .is_err()
        );
        assert!(first.create_buffer(HeapType::Upload, 8, S::COMMON).is_err());
        assert!(
            first
                .create_buffer(HeapType::Default, 8, S::COMMON)
                .unwrap()
                .write(0, &[1])
                .is_err()
        );
    }
}
