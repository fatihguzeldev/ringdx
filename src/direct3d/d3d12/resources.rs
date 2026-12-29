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
    fn buffer_class(self, flags: u32) -> Result<Class> {
        match self {
            Self::Default if flags & !5 == 0 => Ok(Class::Buffer { flags }),
            Self::Upload if flags == 0 => Ok(Class::Upload),
            Self::Readback if flags == 0 => Ok(Class::Readback),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

struct Allocation {
    device: super::device::Owner,
    kind: HeapType,
    flags: u32,
    largest_view: Cell<u32>,
    memory: BufferMemory,
    charge: Option<Rc<dxgi::AllocationCharge>>,
    address: u64,
    placements: Option<Rc<super::state::alias::Heap>>,
    mappings: OnceCell<Box<mapping::Mappings>>,
    tiles: super::tiled::HeapTiles,
}

#[derive(Clone)]
pub struct BufferHeap(Rc<Allocation>);

impl BufferHeap {
    pub(crate) fn residency(&self) -> Result<&Rc<dxgi::AllocationCharge>> {
        self.0.charge.as_ref().ok_or(Error::INVALID_ARGUMENT)
    }

    pub fn size(&self) -> u32 {
        self.0.memory.size()
    }

    pub fn kind(&self) -> HeapType {
        self.0.kind
    }

    pub(super) fn tile_pool(&self, device: &Device) -> Result<crate::graphics::tiled::TilePool> {
        if !self.0.device.same_device(device.dxgi_device()) || self.kind() != HeapType::Default {
            return Err(Error::INVALID_ARGUMENT);
        }
        let start = self.0.address;
        let end = start + u64::from(self.size());
        if self
            .0
            .device
            .addresses()
            .0
            .borrow()
            .range((start, 0)..(end, 0))
            .next()
            .is_some()
        {
            return Err(Error::UNSUPPORTED);
        }
        self.0
            .tiles
            .pool(self.size().into(), self.residency()?, self.0.flags)
    }

    fn place(&self, offset: u32, size: u32, initial: ResourceState, flags: u32) -> Result<Buffer> {
        if size == 0
            || !offset.is_multiple_of(PLACEMENT_ALIGNMENT)
            || offset.checked_add(size).is_none_or(|end| end > self.size())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut tracking = Tracking::new(self.kind().buffer_class(flags)?, initial)?;
        self.0.tiles.prepare_placement()?;
        tracking.charge = self.0.charge.clone();
        tracking.tiles = self.0.memory.tiled_resource().cloned();
        tracking.placement = self
            .0
            .placements
            .as_ref()
            .map(|heap| heap.place(offset.into(), size.into()));
        let view = Rc::new(View {
            heap: self.clone(),
            offset,
            size,
            tracking,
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

impl AddressSpace {
    pub(super) fn live_inputs(&self) -> Vec<Buffer> {
        self.0
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
            .map(Buffer)
            .filter(|b| b.heap_type() != HeapType::Readback)
            .collect()
    }
}

struct View {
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
    /// A GPU address alone does not identify a placed resource. Filter by
    /// the complete required span and flags before testing uniqueness.
    pub(crate) fn buffer_view_at(
        &self,
        address: u64,
        size: u32,
        needs_uav: bool,
    ) -> Result<(Buffer, u32)> {
        self.check_live()?;
        if size == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let owner = self.owner();
        let addresses = owner.addresses().0.borrow();
        let mut candidates = addresses.range(..=(address, usize::MAX)).rev();
        let (&(start, _), weak) = candidates.next().ok_or(Error::INVALID_ARGUMENT)?;
        let nearest = weak.upgrade().ok_or(Error::INVALID_ARGUMENT)?;
        let heap = &nearest.heap.0;
        let end = address
            .checked_add(u64::from(size))
            .ok_or(Error::INVALID_ARGUMENT)?;
        if end - heap.address > u64::from(heap.memory.size()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let covers = |view: &View, base| {
            (!needs_uav || view.tracking.resource_flags() & 4 != 0)
                && end - base <= u64::from(view.size)
        };
        if heap.placements.is_none() {
            return if covers(&nearest, start) {
                Ok((Buffer(nearest), (address - start) as u32))
            } else {
                Err(Error::INVALID_ARGUMENT)
            };
        }
        let mut found =
            covers(&nearest, start).then(|| (Buffer(nearest.clone()), (address - start) as u32));
        let span = u64::from(heap.largest_view.get());
        for (&(base, _), weak) in candidates {
            if base < heap.address || end - base > span {
                break;
            }
            let view = weak.upgrade().ok_or(Error::INVALID_ARGUMENT)?;
            if covers(&view, base)
                && found
                    .replace((Buffer(view), (address - base) as u32))
                    .is_some()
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

    pub(super) fn heap_charge(
        &self,
        bytes: u64,
        flags: u32,
    ) -> Result<Rc<crate::graphics::AllocationCharge>> {
        let adapter = self.dxgi_device().adapter();
        let charge = if flags & super::CREATE_NOT_RESIDENT == 0 {
            adapter.charge(self.process(), bytes)?
        } else {
            adapter.unpinned(self.process(), bytes)?
        };
        Ok(Rc::new(charge))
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
        let charge = self.heap_charge(u64::from(size).next_multiple_of(4), flags)?;
        let memory = BufferMemory::zeroed(size);
        memory.set_shared_charge(&charge);
        Ok(BufferHeap(Rc::new(Allocation {
            device,
            kind,
            flags,
            charge: Some(charge),
            largest_view: Cell::default(),
            memory,
            address: self.reserve_gpu_address(u64::from(size))?,
            placements: placed.then(Rc::default),
            mappings: OnceCell::new(),
            tiles: Default::default(),
        })))
    }

    /// The originating API already owns the allocation and its charge.
    pub(crate) fn import_interop_buffer(&self, memory: BufferMemory) -> Result<Buffer> {
        self.check_live()?;
        let size = memory.size();
        if size == 0 || u64::from(size).next_multiple_of(4) > self.buffer_limit() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.bind_memory(memory, ResourceState::COMMON, 4)
    }

    pub fn create_reserved_buffer(
        &self,
        size: u32,
        initial: ResourceState,
        allow_uav: bool,
    ) -> Result<Buffer> {
        self.reserved_buffer_with_flags(size, initial, u32::from(allow_uav) << 2)
    }

    pub(crate) fn reserved_buffer_with_flags(
        &self,
        size: u32,
        initial: ResourceState,
        flags: u32,
    ) -> Result<Buffer> {
        use crate::graphics::tiled::{TileClass, TileLayout, TileMemory};
        self.validate_buffer_size(size)?;
        let layout = TileLayout::buffer(size).ok_or(Error::INVALID_ARGUMENT)?;
        let memory = BufferMemory::with_tiled_resource(
            size,
            TileMemory::reserved(layout, TileClass::Buffer),
            true,
        );
        self.bind_memory(memory, initial, flags)
    }

    fn bind_memory(
        &self,
        memory: BufferMemory,
        initial: ResourceState,
        flags: u32,
    ) -> Result<Buffer> {
        let size = memory.size();
        BufferHeap(Rc::new(Allocation {
            device: self.owner(),
            kind: HeapType::Default,
            flags: 0,
            charge: None,
            largest_view: Cell::default(),
            memory,
            address: self.reserve_gpu_address(u64::from(size))?,
            placements: None,
            mappings: OnceCell::new(),
            tiles: Default::default(),
        }))
        .place(0, size, initial, flags)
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
        if flags & !(0xc0 | super::CREATE_NOT_RESIDENT) != 0 {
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
        self.create_buffer_with_flags(
            kind,
            size,
            initial,
            if kind == HeapType::Default { 4 } else { 0 },
        )
    }

    /// Resource flags are the D3D12 ALLOW_RENDER_TARGET and ALLOW_UNORDERED_ACCESS bits.
    pub fn create_buffer_with_flags(
        &self,
        kind: HeapType,
        size: u32,
        initial: ResourceState,
        flags: u32,
    ) -> Result<Buffer> {
        self.committed_buffer_with_flags(kind, size, initial, flags, 0)
    }

    pub(crate) fn committed_buffer_with_flags(
        &self,
        kind: HeapType,
        size: u32,
        initial: ResourceState,
        flags: u32,
        heap_flags: u32,
    ) -> Result<Buffer> {
        if !kind.buffer_class(flags)?.allows(initial) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.allocate_buffer(kind, size, false, heap_flags)?
            .place(0, size, initial, flags)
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
            if heap.kind() == HeapType::Default {
                4
            } else {
                0
            },
        )
    }

    pub(crate) fn create_placed_buffer_view(
        &self,
        heap: &BufferHeap,
        offset: u32,
        size: u32,
        initial: ResourceState,
        flags: u32,
    ) -> Result<Buffer> {
        self.check_live()?;
        if !heap.0.device.same_device(self.dxgi_device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        heap.place(offset, size, initial, flags)
    }
}

impl Buffer {
    pub(crate) fn committed_charge(&self) -> Result<&Rc<dxgi::AllocationCharge>> {
        if self.is_placed() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.heap.residency()
    }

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
        self.flags() & 4 != 0
    }

    pub(crate) fn flags(&self) -> u32 {
        self.tracking().resource_flags()
    }

    pub(crate) fn heap_flags(&self) -> u32 {
        self.0.heap.0.flags
    }

    pub(super) fn is_placed(&self) -> bool {
        self.0.heap.0.placements.is_some()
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
        let (resolved, offset) = device.buffer_view_at(base + 31, 1, false).unwrap();
        assert!(resolved.same_object(&buffer));
        assert_eq!(offset, 31);
        assert!(device.buffer_view_at(base + 32, 1, false).is_err());
        assert!(device.buffer_view_at(base - 1, 1, false).is_err());
        assert!(device.buffer_view_at(u64::MAX, 1, false).is_err());
        drop((buffer, resolved));
        assert!(device.buffer_view_at(base, 1, false).is_err());
        assert!(device.owner().addresses().0.borrow().is_empty());
    }

    #[test]
    fn placed_gpu_addresses_require_a_unique_live_view_and_keep_per_resource_flags() {
        let d = device();
        let heap = d
            .create_buffer_heap_with_flags(HeapType::Default, 131072, 0xc0)
            .unwrap();
        let wide = d
            .create_placed_buffer_view(&heap, 0, 65568, ResourceState::COMMON, 0)
            .unwrap();
        let narrow = d
            .create_placed_buffer_view(&heap, 65536, 16, ResourceState::COMMON, 4)
            .unwrap();
        let start = narrow.gpu_virtual_address();
        assert_eq!(start, wide.gpu_virtual_address() + 65536);
        assert!(narrow.allows_uav() && !wide.allows_uav());
        assert_eq!(wide.heap_flags(), 0xc0);
        assert!(matches!(
            d.buffer_view_at(start, 1, false),
            Err(Error::UNSUPPORTED)
        ));
        assert!(
            d.buffer_view_at(start + 16, 1, false)
                .unwrap()
                .0
                .same_object(&wide)
        );
        let (read, offset) = d.buffer_view_at(start, 32, false).unwrap();
        assert!(read.same_object(&wide));
        assert_eq!(offset, 65536);
        let (write, offset) = d.buffer_view_at(start, 16, true).unwrap();
        assert!(write.same_object(&narrow));
        assert_eq!(offset, 0);
        assert!(d.buffer_view_at(start, 17, true).is_err());
        assert!(d.buffer_view_at(start, 33, false).is_err());
        assert!(d.buffer_view_at(u64::MAX - 2, 4, false).is_err());
        drop((read, write));
        drop((heap, wide));
        let (resolved, offset) = d.buffer_view_at(start + 15, 1, false).unwrap();
        assert!(resolved.same_object(&narrow));
        assert_eq!(offset, 15);
        drop((resolved, narrow));
        assert!(d.buffer_view_at(start, 1, false).is_err());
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
    fn buffer_output_flags_are_per_view_and_require_default_heaps() {
        let d = device();
        let make =
            |kind, flags| d.committed_buffer_with_flags(kind, 16, S::RENDER_TARGET, flags, 0);
        assert!(make(HeapType::Default, 0).is_err());
        assert!(make(HeapType::Default, 2).is_err());
        assert!(make(HeapType::Default, 4).is_err());
        assert!(
            d.committed_buffer_with_flags(HeapType::Upload, 16, S::GENERIC_READ, 1, 0)
                .is_err()
        );
        let buffer = make(HeapType::Default, 5).unwrap();
        assert_eq!(buffer.flags(), 5);
        assert!(buffer.allows_uav());
        let heap = d.create_buffer_heap(HeapType::Default, 65536).unwrap();
        let placed = d
            .create_placed_buffer_view(&heap, 0, 16, S::RENDER_TARGET, 1)
            .unwrap();
        let alias = d
            .create_placed_buffer_view(&heap, 0, 16, S::COMMON, 4)
            .unwrap();
        assert!(!placed.allows_uav());
        assert!(!alias.tracking().allows(S::RENDER_TARGET));
        let sparse = d.reserved_buffer_with_flags(65536, S::COMMON, 1).unwrap();
        assert!(sparse.tracking().allows(S::RENDER_TARGET));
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
