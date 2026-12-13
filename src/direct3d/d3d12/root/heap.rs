//! D3D12 descriptors do not own the referenced resource. A recorded table
//! identifies a heap generation. Submission retains only its consumed views.
mod arrays;
mod clear;
use super::super::{
    Buffer, Error, HeapType, Result, ShaderTable, Texture,
    resources::WeakBuffer,
    texture::{SampleRange, WeakTexture},
};
use super::{File, Region};
use crate::graphics::{
    PixelFormat, TypedFormat,
    modern::{ComponentMapping, SamplerBinding, TextureDimension, pixel_format},
};
pub(in crate::direct3d::d3d12) use clear::Clear;
pub(crate) use clear::UavResource;
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::{Rc, Weak},
};

pub(crate) struct Heap {
    charge: Option<Rc<crate::graphics::AllocationCharge>>,
    sampler: bool,
    entries: RefCell<Box<[Option<Rc<Descriptor>>]>>,
    // Exclusive end of initialized descriptors by file. Changing the type of
    // a high entry invalidates only that file, repaired lazily for unbounded
    // submissions. Ordinary writes and finite snapshots stay constant time.
    ends: Cell<[Option<u32>; 4]>,
    locks: RefCell<Vec<Weak<Bound>>>,
}

pub(crate) struct Descriptor(View);

enum View {
    Constant(Option<(WeakBuffer, Range<u32>)>),
    Buffer {
        read_mapping: Option<ComponentMapping>,
        resource: Option<WeakBuffer>,
        counter: Option<(WeakBuffer, u32)>,
        range: Range<u32>,
        stride: u32,
        format: Option<TypedFormat>,
    },
    Texture {
        write: bool,
        resource: WeakTexture,
        range: SampleRange,
    },
    NullTexture {
        write: bool,
        dimension: TextureDimension,
        format: PixelFormat,
    },
    Sampler(SamplerBinding),
}

impl Descriptor {
    pub(crate) fn constant(resource: Option<(&Buffer, u32, u32)>) -> Result<Self> {
        let view = if let Some((buffer, start, size)) = resource {
            if buffer.heap_type() == HeapType::Readback
                || !start.is_multiple_of(256)
                || !size.is_multiple_of(256)
                || !(256..=65536).contains(&size)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            buffer.offset(start, size)?;
            Some((buffer.weak_view(), start..start + size))
        } else {
            None
        };
        Ok(Self(View::Constant(view)))
    }

    pub(crate) fn buffer(
        resource: Option<&Buffer>,
        read_mapping: Option<ComponentMapping>,
        first: u64,
        count: u32,
        stride: u32,
        format: u32,
        raw: bool,
    ) -> Result<Self> {
        let write = read_mapping.is_none();
        let (bytes, typed) = match (format, stride, raw) {
            (0, 4..=2048, false) if stride.is_multiple_of(4) => (stride, None),
            (39, 0, true) => (4, None),
            (n, 0, false) if n != 0 => {
                let typed = TypedFormat::buffer_format(n).ok_or(Error::UNSUPPORTED)?;
                if write && !typed.buffer_view().is_some_and(|layout| layout.writable()) {
                    return Err(Error::UNSUPPORTED);
                }
                (typed.bytes_per_pixel(), Some(typed))
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let offset = u32::try_from(first)
            .ok()
            .and_then(|v| v.checked_mul(bytes))
            .ok_or(Error::INVALID_ARGUMENT)?;
        let size = count.checked_mul(bytes).ok_or(Error::INVALID_ARGUMENT)?;
        let end = offset.checked_add(size).ok_or(Error::INVALID_ARGUMENT)?;
        if let Some(buffer) = resource {
            if size == 0
                || buffer.heap_type() == HeapType::Readback
                || write && !buffer.allows_uav()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            buffer.offset(offset, size)?;
        }
        Ok(Self(View::Buffer {
            read_mapping,
            resource: resource.map(Buffer::weak_view),
            counter: None,
            range: offset..end,
            stride,
            format: typed,
        }))
    }

    pub(crate) fn with_counter(mut self, word: &Buffer, at: u64) -> Result<Self> {
        let View::Buffer {
            read_mapping: None,
            resource: Some(resource),
            counter,
            stride: 4..,
            ..
        } = &mut self.0
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let at = u32::try_from(at).map_err(|_| Error::INVALID_ARGUMENT)?;
        resource.upgrade()?.counter_address(word, at)?;
        *counter = Some((word.weak_view(), at));
        Ok(self)
    }

    pub(crate) fn texture(resource: &Texture, write: bool) -> Result<Self> {
        let mut range = resource.full_range();
        if write {
            range.levels = 1;
        }
        Self::texture_view(resource, write, range)
    }

    pub(crate) fn texture_view(
        resource: &Texture,
        write: bool,
        range: SampleRange,
    ) -> Result<Self> {
        if (write && resource.flags() & 4 == 0) || (!write && resource.flags() & 8 != 0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(View::Texture {
            write,
            resource: resource.weak(),
            range: resource.sample_range(range)?,
        }))
    }

    pub(crate) fn null_texture(
        write: bool,
        dimension: TextureDimension,
        dxgi: u32,
    ) -> Result<Self> {
        use TextureDimension::*;
        let format = match (write, dxgi) {
            (false, 21 | 46) => PixelFormat::Typed(TypedFormat::R32Float),
            (false, 22 | 47) => PixelFormat::Typed(TypedFormat::R8Uint),
            _ => pixel_format(dxgi).ok_or(Error::UNSUPPORTED)?,
        };
        if format.is_depth()
            || write
                && (matches!(dimension, Cube | CubeArray | D2Ms | D2MsArray)
                    || format.is_srgb()
                    || format.block_extent() > 1)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(View::NullTexture {
            write,
            dimension,
            format,
        }))
    }

    pub(crate) fn sampler(state: SamplerBinding) -> Self {
        Self(View::Sampler(state))
    }

    fn file(&self) -> File {
        match self.0 {
            View::Constant(_) => File::Cbv,
            View::Sampler(_) => File::Sampler,
            View::Texture { write: true, .. }
            | View::NullTexture { write: true, .. }
            | View::Buffer {
                read_mapping: None, ..
            } => File::Uav,
            _ => File::Srv,
        }
    }

    fn bind(&self, table: &ShaderTable, slot: u32) -> Result<()> {
        match &self.0 {
            View::Constant(view) => {
                let buffer = view.as_ref().map(|(b, _)| b.upgrade()).transpose()?;
                table.write_cbv(
                    slot,
                    buffer.as_ref().zip(view.as_ref().map(|(_, r)| r.clone())),
                )
            }
            View::Sampler(s) => table.write_sampler(slot, Some(*s)),
            View::Texture {
                write,
                resource,
                range,
            } => {
                let texture = resource.upgrade()?;
                if *write {
                    table.write_storage_view(slot, Some((&texture, *range)))
                } else {
                    table.write_sampled_view(slot, Some((&texture, *range)))
                }
            }
            View::NullTexture {
                write,
                dimension,
                format,
            } => table.write_null_texture(slot, *write, *dimension, *format),
            View::Buffer {
                read_mapping,
                resource,
                range,
                stride,
                format,
                counter,
            } => {
                let counter = counter
                    .as_ref()
                    .map(|(word, offset)| word.upgrade().map(|b| (b, *offset)))
                    .transpose()?;
                let buffer = resource.as_ref().map(WeakBuffer::upgrade).transpose()?;
                table.bind_buffer_descriptor(
                    slot,
                    *read_mapping,
                    *stride,
                    *format,
                    buffer.as_ref().map(|b| (b, range.clone())),
                    counter.as_ref().map(|(b, at)| (b, *at)),
                )
            }
        }
    }
}

impl Heap {
    pub(crate) fn new(
        sampler: bool,
        count: u32,
        charge: Option<Rc<crate::graphics::AllocationCharge>>,
    ) -> Result<Rc<Self>> {
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        entries.resize_with(count as usize, || None);
        Ok(Rc::new(Self {
            sampler,
            charge,
            entries: RefCell::new(entries.into_boxed_slice()),
            ends: Cell::new([Some(0); 4]),
            locks: RefCell::default(),
        }))
    }

    pub(crate) fn read(&self, index: u32) -> Result<Rc<Descriptor>> {
        self.entries
            .borrow()
            .get(index as usize)
            .and_then(Clone::clone)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(crate) fn writable(&self, range: Range<u32>) -> Result<()> {
        if range.end as usize > self.entries.borrow().len()
            || self
                .locks
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .any(|b| {
                    b.fixed
                        .iter()
                        .any(|span| span.start < range.end && range.start < span.end)
                })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(crate) fn write(&self, index: u32, descriptor: Rc<Descriptor>) -> Result<()> {
        self.writable(index..index.checked_add(1).ok_or(Error::INVALID_ARGUMENT)?)?;
        self.replace(index, descriptor)
    }

    // The guest owner preflights the complete scatter/gather, including all
    // source slots. Check the static locks once per contiguous destination
    // here, even when its input comes from many discontiguous source spans.
    pub(crate) fn copy_range<'a>(
        &self,
        slots: Range<u32>,
        sources: &mut impl Iterator<Item = (&'a Heap, u32)>,
    ) -> Result<()> {
        self.writable(slots.clone())?;
        for to in slots {
            let (source, from) = sources.next().ok_or(Error::INVALID_ARGUMENT)?;
            self.replace(to, source.read(from)?)?;
        }
        Ok(())
    }

    fn replace(&self, index: u32, descriptor: Rc<Descriptor>) -> Result<()> {
        if self.sampler != (descriptor.file() == File::Sampler) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let file = descriptor.file() as usize;
        let mut ends = self.ends.get();
        let previous = self.entries.borrow_mut()[index as usize].replace(descriptor);
        if let Some(old) = previous
            && old.file() as usize != file
            && ends[old.file() as usize] == Some(index + 1)
        {
            ends[old.file() as usize] = None;
        }
        ends[file] = ends[file].map(|end| end.max(index + 1));
        self.ends.set(ends);
        Ok(())
    }

    fn extent(&self, file: File) -> u32 {
        let mut ends = self.ends.get();
        if let Some(end) = ends[file as usize] {
            return end;
        }
        let end = self
            .entries
            .borrow()
            .iter()
            .rposition(|v| v.as_ref().is_some_and(|d| d.file() == file))
            .map_or(0, |i| i as u32 + 1);
        ends[file as usize] = Some(end);
        self.ends.set(ends);
        end
    }
}

pub(super) struct Bound {
    heap: Rc<Heap>,
    base: u32,
    fixed: Vec<Range<u32>>,
    lock_index: Cell<usize>,
}

// Each static table owns its registration until the last recorded reference
// is released. Moving the last lock into a vacated slot keeps both insertion
// and retirement constant time even for out-of-order command list resets.
impl Drop for Bound {
    fn drop(&mut self) {
        if self.fixed.is_empty() {
            return;
        }
        let mut locks = self.heap.locks.borrow_mut();
        let index = self.lock_index.get();
        locks.swap_remove(index);
        if let Some(moved) = locks.get(index).and_then(Weak::upgrade) {
            moved.lock_index.set(index);
        }
    }
}

impl Bound {
    pub(super) fn new<'a>(
        heap: Rc<Heap>,
        base: u32,
        ranges: impl Iterator<Item = &'a Region>,
    ) -> Result<Rc<Self>> {
        let count = heap.entries.borrow().len() as u32;
        let mut fixed = Vec::new();
        for region in ranges {
            let start = base
                .checked_add(region.offset)
                .filter(|&n| n < count)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let end = if region.count == u32::MAX {
                count
            } else {
                start
                    .checked_add(region.count)
                    .filter(|&n| n <= count)
                    .ok_or(Error::INVALID_ARGUMENT)?
            };
            if region.flags & 1 == 0 {
                fixed.push(start..end);
            }
        }
        let binding = Rc::new(Self {
            heap,
            base,
            fixed,
            lock_index: Cell::new(0),
        });
        if !binding.fixed.is_empty() {
            let mut locks = binding.heap.locks.borrow_mut();
            binding.lock_index.set(locks.len());
            locks.push(Rc::downgrade(&binding));
        }
        Ok(binding)
    }
}

pub(in crate::direct3d::d3d12) struct Link {
    pub(super) table: Rc<Bound>,
    pub(super) offset: u32,
    pub(super) file: File,
    pub(super) slot: u32,
    pub(super) projection: Option<u32>,
    pub(super) array: Option<crate::shaders::dxbc::BufferArray>,
}

// Scope the cache to one graphics snapshot. The links keep all heaps alive
// for its duration; subsequent command submissions must rescan volatile rows.
pub(in crate::direct3d::d3d12) type SharedArrays = std::collections::HashMap<
    (
        *const Heap,
        u32,
        u32,
        crate::shaders::dxbc::StorageKind,
        bool,
    ),
    super::super::descriptors::ArrayView,
>;

impl Link {
    pub(in crate::direct3d::d3d12) fn bind(
        &self,
        table: &ShaderTable,
        shared: Option<&mut SharedArrays>,
    ) -> Result<()> {
        let index = self
            .table
            .base
            .checked_add(self.offset)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let heap = &self.table.heap;
        if let Some(array) = self.array {
            let key = (
                Rc::as_ptr(heap),
                index,
                array.count,
                array.kind,
                array.payload,
            );
            if let Some(view) = shared.as_ref().and_then(|cache| cache.get(&key)) {
                table.share_array(array.slot, view)?;
            } else {
                heap.bind_array(table, index, array)?;
                if let Some(cache) = shared {
                    cache.insert(key, table.array_view(array.slot));
                }
            }
        } else if let Some(remaining) = self.projection {
            // A shader and root table may both be unbounded. Only initialized
            // entries of this file can be valid operands. Never truncate a live
            // descriptor when a volatile table grows after command recording.
            if heap.extent(self.file) > index.saturating_add(remaining) {
                return Err(Error::UNSUPPORTED);
            }
            if let Some(Some(view)) = heap.entries.borrow().get(index as usize)
                && view.file() == self.file
            {
                view.bind(table, self.slot)?;
            }
        } else {
            let view = heap.read(index)?;
            if view.file() != self.file {
                return Err(Error::INVALID_ARGUMENT);
            }
            view.bind(table, self.slot)?;
        }
        // Entries are captured on acceptance, but a queue wait may order
        // MakeResident or Evict before the first command accesses this heap.
        if let Some(charge) = &self.table.heap.charge {
            table.retain_heap(self.table.heap.sampler, charge)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d::d3d12::{Device, Devices, QueueType, ResourceState},
        dxgi,
        graphics::{Clear, Draw, RenderError, Renderer, ResidencyBatch, modern::Dispatch},
    };

    #[derive(Default)]
    struct Gpu(usize);
    impl Renderer for Gpu {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn dispatch_modern(&mut self, _: &Dispatch<'_>) -> std::result::Result<(), RenderError> {
            self.0 += 1;
            Ok(())
        }
        fn copy_tile_buffers(
            &mut self,
            copies: &[crate::graphics::tiled::TileBufferCopy],
            _: Option<&crate::graphics::modern::Predicate>,
        ) -> std::result::Result<(), RenderError> {
            assert_eq!(copies.len(), 2);
            self.0 += 1;
            Ok(())
        }
    }

    fn device(gpu: &Gpu) -> Device {
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        Devices::default().create(1, adapter, gpu).unwrap()
    }

    #[test]
    fn graphics_arrays_link_per_stage_and_check_shared_uavs_before_gather() {
        use super::super::{Pipeline, Signature, Stage, State};
        use crate::{
            direct3d::d3d12::state::GroupStates, graphics::programmable::Assembly,
            shaders::dxbc::RegisterLink,
        };
        let device = device(&Gpu::default());
        let (vs, ps) = crate::test_dxbc::graphics_large_srv_arrays();
        let signature = |flags, visibility| {
            let words = [
                1u32,
                1,
                24,
                0,
                0,
                flags,
                0,
                visibility,
                36,
                1,
                44,
                0,
                u32::MAX,
                17,
                5,
                2,
            ];
            Rc::new(Signature::decode(words.map(u32::to_le_bytes).as_flattened()).unwrap())
        };
        let link = |root: Rc<Signature>| {
            let mut link = RegisterLink::default();
            let (vs, vertex) = root.shader(&mut link, Stage::Vertex, &vs)?;
            let (ps, pixel) = root.shader(&mut link, Stage::Pixel, &ps)?;
            let pipeline = device.create_graphics_pipeline(&vs, &ps, Assembly::Triangles, &[])?;
            let mut regs: [crate::shaders::dxbc::Registers; 5] = Default::default();
            regs[0] = vertex;
            regs[1] = pixel;
            Pipeline::graphics(root, pipeline, regs)
        };
        let root = signature(0, 0);
        let pso = link(root.clone()).unwrap();
        assert_eq!(pso.inputs.len(), 2);
        assert!(link(signature(32, 0)).is_err());
        assert!(link(signature(0, 5)).is_err());
        let super::super::Program::Graphics(graphics) = &pso.program else {
            unreachable!()
        };
        let module = naga::front::wgsl::parse_str(graphics.pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let table = graphics.create_table().unwrap();
        let heap = Heap::new(false, 1024, None).unwrap();
        let mut state = State::default();
        state.graphics.signature(Some(root.clone()));
        state
            .set_heaps(QueueType::Direct, [Some(heap.clone()), None])
            .unwrap();
        state.table(true, 0, heap.clone(), false, 1).unwrap();
        for (input, stage) in pso.inputs.iter().zip([table.vertex(), table.pixel()]) {
            state.graphics.apply(input, &root, stage).unwrap();
        }
        let a = device
            .create_buffer(HeapType::Upload, 8, ResourceState::GENERIC_READ)
            .unwrap();
        let b = device
            .create_buffer(HeapType::Default, 8, ResourceState::COMMON)
            .unwrap();
        for (index, buffer) in [(3, &a), (3 + 255, &b)] {
            let descriptor = Descriptor::buffer(
                Some(buffer),
                Some(ComponentMapping::default()),
                0,
                2,
                0,
                39,
                true,
            )
            .unwrap();
            heap.write(index, Rc::new(descriptor)).unwrap();
        }
        let views = table.snapshot().unwrap();
        let mut gpu = Gpu::default();
        for stage in views.iter().flatten() {
            assert_eq!(stage.reads[0].as_ref().unwrap().size, 256 * 8);
            assert_eq!(stage.reads[1].as_ref().unwrap().size, 16);
            stage.gather_arrays(&mut gpu).unwrap();
        }
        assert_eq!(gpu.0, 1);
        for slot in 0..2 {
            let ids = [0, 1].map(|stage| {
                views[stage].as_ref().unwrap().reads[slot]
                    .as_ref()
                    .unwrap()
                    .buffer
                    .id()
            });
            assert_eq!(ids[0], ids[1]);
        }
        let writes = device
            .create_compute_pipeline(&crate::test_dxbc::compute_fill_shader())
            .unwrap()
            .create_table()
            .unwrap();
        writes.write_uav(0, Some((&b, 0..8))).unwrap();
        let uavs = ShaderTable::snapshot(&writes).unwrap();
        for (stage, usage) in [
            ResourceState::NON_PIXEL_SHADER_RESOURCE,
            ResourceState::PIXEL_SHADER_RESOURCE,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                views[stage].as_ref().unwrap().validate_with_uavs(
                    &mut GroupStates::default(),
                    usage,
                    &uavs,
                ),
                Err(Error::UNSUPPORTED)
            );
        }
        // The next snapshot must honor volatile writes, even when the heap,
        // offset and range have not changed.
        let replacement = Descriptor::buffer(
            Some(&a),
            Some(ComponentMapping::default()),
            0,
            2,
            0,
            39,
            true,
        )
        .unwrap();
        heap.write(3 + 255, Rc::new(replacement)).unwrap();
        for stage in table.snapshot().unwrap().iter().flatten() {
            assert_eq!(
                stage.reads[1].as_ref().unwrap().buffer.id(),
                a.memory().id()
            );
        }
    }

    #[test]
    fn indexed_typed_views_preserve_packed_formats_and_reject_incompatible_payloads() {
        use crate::shaders::dxbc::{BindingRange, RegisterLink};
        let device = device(&Gpu::default());
        let shader =
            crate::test_dxbc::compute_large_srv_array(crate::test_dxbc::ArrayInput::Uint, u32::MAX);
        let (code, registers) = RegisterLink::default()
            .shader(&shader, &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(u32::MAX),
            })
            .unwrap();
        let table = device
            .compile_compute(&code)
            .unwrap()
            .create_table()
            .unwrap();
        let heap = Heap::new(false, 130, None).unwrap();
        table.link(Link {
            table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
            offset: 0,
            file: File::Srv,
            slot: 0,
            projection: None,
            array: Some(registers.buffer_array(0).unwrap()),
        });
        let a = device
            .create_buffer(HeapType::Default, 64, ResourceState::COMMON)
            .unwrap();
        let b = device
            .create_buffer(HeapType::Default, 64, ResourceState::COMMON)
            .unwrap();
        let mapping = ComponentMapping::new(0x1a81).unwrap();
        let set = |slot, buffer, format, first, count| {
            let descriptor =
                Descriptor::buffer(buffer, Some(mapping), first, count, 0, format as u32, false)
                    .unwrap();
            heap.write(slot, Rc::new(descriptor)).unwrap();
        };
        set(129, None, TypedFormat::Rg32Uint, 0, 1);
        let empty = ShaderTable::snapshot(&table).unwrap();
        assert!(empty.reads.get(1).is_none_or(Option::is_none));
        assert_eq!(empty.reads[0].as_ref().unwrap().size, 130 * 8);
        set(128, Some(&a), TypedFormat::Rg8Uint, 1, 1);
        let single = ShaderTable::snapshot(&table).unwrap();
        let payload = single.reads[1].as_ref().unwrap();
        assert_eq!(payload.components, mapping);
        assert_eq!(
            (payload.typed_format, payload.offset, payload.size),
            (Some(TypedFormat::Rg8Uint), 2, 2)
        );
        // Round down the start of one range and up the end of the
        // other. Neither logical view includes its neighboring half-word.
        set(0, Some(&b), TypedFormat::Rg8Uint, 0, 1);
        let halves = ShaderTable::snapshot(&table).unwrap();
        assert_eq!(halves.reads[1].as_ref().unwrap().size, 8);
        let rows = halves.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap();
        assert_eq!(&rows[..8], [0u32, 1].map(u32::to_le_bytes).as_flattened());
        assert_eq!(
            &rows[128 * 8..129 * 8],
            [3u32, 1].map(u32::to_le_bytes).as_flattened()
        );

        let short = device
            .create_buffer(HeapType::Default, 6, ResourceState::COMMON)
            .unwrap();
        set(128, Some(&short), TypedFormat::Rg8Uint, 2, 1);
        assert!(matches!(
            ShaderTable::snapshot(&table),
            Err(Error::UNSUPPORTED)
        ));
        set(128, Some(&a), TypedFormat::Rg8Uint, 2, 2);
        let packed = ShaderTable::snapshot(&table).unwrap();
        let payload = packed.reads[1].as_ref().unwrap();
        assert_eq!(payload.components, mapping);
        let metadata = packed.reads[0].as_ref().unwrap();
        assert_eq!(metadata.components, ComponentMapping::default());
        assert_eq!(metadata.size, 130 * 8);
        assert_eq!(
            (payload.typed_format, payload.size),
            (Some(TypedFormat::Rg8Uint), 8)
        );
        let identity = Descriptor::buffer(
            Some(&a),
            Some(ComponentMapping::default()),
            0,
            2,
            0,
            TypedFormat::Rg8Uint as u32,
            false,
        )
        .unwrap();
        heap.write(128, Rc::new(identity)).unwrap();
        assert!(matches!(
            ShaderTable::snapshot(&table),
            Err(Error::UNSUPPORTED)
        ));
        set(128, Some(&a), TypedFormat::Rg16Uint, 0, 2);
        assert!(matches!(
            ShaderTable::snapshot(&table),
            Err(Error::UNSUPPORTED)
        ));
        set(128, Some(&a), TypedFormat::Rg16Sint, 0, 2);
        assert!(matches!(
            ShaderTable::snapshot(&table),
            Err(Error::INVALID_ARGUMENT)
        ));
    }

    #[test]
    fn large_views_pack_each_resource_once_and_snapshot_volatile_rows() {
        use crate::direct3d::d3d12::{BufferLease, state::GroupStates};
        use crate::shaders::dxbc::{BindingRange, RegisterLink};
        use std::task::{Context, Poll, Waker};
        struct Upload;
        impl BufferLease for Upload {
            fn read(&self, start: u32, bytes: &mut [u8]) -> Result<()> {
                assert_eq!((start, bytes.len()), (16, 24));
                bytes.fill(0xa5);
                Ok(())
            }
            fn write(&self, _: u32, _: &[u8]) -> Result<()> {
                unreachable!()
            }
        }
        let mut gpu = Gpu::default();
        let device = device(&gpu);
        let shader = crate::test_dxbc::compute_large_srv_array(
            crate::test_dxbc::ArrayInput::Structured,
            1_000_000,
        );
        let (code, regs) = RegisterLink::default()
            .shader(&shader, &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(u32::MAX),
            })
            .unwrap();
        let table = device
            .compile_compute(&code)
            .unwrap()
            .create_table()
            .unwrap();
        let heap = Heap::new(false, 1_000_000, None).unwrap();
        table.link(Link {
            table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
            offset: 0,
            file: File::Srv,
            slot: 0,
            projection: None,
            array: Some(regs.buffer_array(0).unwrap()),
        });
        let placed = device.create_buffer_heap(HeapType::Upload, 131072).unwrap();
        let a = device
            .create_placed_buffer(&placed, 65536, 64, ResourceState::GENERIC_READ)
            .unwrap();
        let Poll::Ready(Ok(_map)) = std::pin::pin!(a.map(&mut gpu, Some(0..0), Rc::new(Upload)))
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("upload map");
        };
        let b = device
            .create_buffer(HeapType::Default, 64, ResourceState::COMMON)
            .unwrap();
        let descriptor = |buffer, first| {
            Rc::new(
                Descriptor::buffer(
                    buffer,
                    Some(ComponentMapping::default()),
                    first,
                    1,
                    8,
                    0,
                    false,
                )
                .unwrap(),
            )
        };
        heap.write(0, descriptor(Some(&a), 2)).unwrap();
        heap.write(127, descriptor(Some(&b), 4)).unwrap();
        heap.write(128, descriptor(Some(&a), 4)).unwrap();
        heap.write(999_998, descriptor(None, 0)).unwrap();
        heap.write(999_999, descriptor(Some(&b), 2)).unwrap();
        let rows = || {
            let views = ShaderTable::snapshot(&table).unwrap();
            let mut states = GroupStates::default();
            views
                .validate(&mut states, ResourceState::NON_PIXEL_SHADER_RESOURCE)
                .unwrap();
            states.uploads.capture().unwrap();
            let data = views.reads[0]
                .as_ref()
                .unwrap()
                .buffer
                .cpu_contents()
                .unwrap();
            (data, views.reads[1].as_ref().unwrap().size)
        };
        let (first, size) = rows();
        let data = a.memory().cpu_contents().unwrap();
        assert_eq!(&data[65536 + 16..65536 + 40], &[0xa5; 24]);
        assert_eq!(size, 48);
        assert_eq!(first.len(), 8_000_000);
        assert_eq!(
            &first[127 * 8..129 * 8],
            [5u32, 1, 2, 1].map(u32::to_le_bytes).as_flattened()
        );
        heap.write(999_999, descriptor(None, 0)).unwrap();
        let (next, size) = rows();
        assert_eq!(size, 32);
        assert_eq!(&next[999_998 * 8..], &[0; 16]);
        assert_eq!(
            &first[999_998 * 8..],
            [0u32, 0, 3, 1].map(u32::to_le_bytes).as_flattened()
        );
        heap.write(127, descriptor(None, 0)).unwrap();
        let (single, size) = rows();
        assert_eq!(size, 24);
        assert_eq!(
            &single[128 * 8..129 * 8],
            [2u32, 1].map(u32::to_le_bytes).as_flattened()
        );

        // Materialization must not hide simultaneous UAV use of a source.
        heap.write(127, descriptor(Some(&b), 4)).unwrap();
        table.write_uav(0, Some((&b, 0..64))).unwrap();
        let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.set_compute_table(&table);
        list.dispatch([1; 3]);
        list.close().unwrap();
        let queue = device
            .create_command_queue(QueueType::Direct, 0, 0)
            .unwrap();
        queue.execute_command_lists(&[&list]).unwrap();
        assert_eq!(device.submit(&mut gpu), Err(Error::UNSUPPORTED));
        assert_eq!(gpu.0, 0);
    }

    #[test]
    fn descriptor_heap_residency_is_checked_after_the_queue_wait() {
        let mut gpu = Gpu::default();
        let device = device(&gpu);
        let charge = Rc::new(device.dxgi_device().adapter().charge(1, 32).unwrap());
        let heap = Heap::new(false, 1, Some(charge.clone())).unwrap();
        let data = device
            .create_buffer(HeapType::Default, 16, ResourceState::COMMON)
            .unwrap();
        let view = Descriptor::buffer(Some(&data), None, 0, 4, 4, 0, false).unwrap();
        heap.write(0, Rc::new(view)).unwrap();
        let table = device
            .create_compute_pipeline(&crate::test_dxbc::compute_fill_shader())
            .unwrap()
            .create_table()
            .unwrap();
        table.link(Link {
            table: Bound::new(heap, 0, std::iter::empty()).unwrap(),
            offset: 0,
            file: File::Uav,
            slot: 0,
            projection: None,
            array: None,
        });
        let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.set_compute_table(&table);
        list.dispatch([1; 3]);
        list.close().unwrap();
        let gate = device.create_fence(0, 0).unwrap();
        let queue = device
            .create_command_queue(QueueType::Direct, 0, 0)
            .unwrap();
        let set_resident = |acquire| {
            let mut batch = ResidencyBatch::default();
            batch.add(&charge).unwrap();
            batch.apply(acquire).unwrap();
        };
        set_resident(false);
        for (value, expected) in [(1, Ok(())), (2, Err(Error::INVALID_CALL))] {
            queue.wait(&gate, value).unwrap();
            queue.execute_command_lists(&[&list]).unwrap();
            device.submit(&mut gpu).unwrap();
            set_resident(value == 1);
            gate.signal(value).unwrap();
            assert_eq!(device.submit(&mut gpu), expected);
            assert_eq!(gpu.0, 1);
        }
    }

    #[test]
    fn null_textures_check_dimension_and_component_at_bind_time() {
        use TextureDimension::{D2, D2Array, D2Ms};
        let device = device(&Gpu::default());
        for (write, shader, slot, format, incompatible) in [
            (
                false,
                crate::test_dxbc::compute_texture_shader(false),
                4,
                28,
                42,
            ),
            (
                true,
                crate::test_dxbc::compute_store_texture_value(0x4444, [1; 4]),
                0,
                42,
                28,
            ),
        ] {
            let table = device
                .create_compute_pipeline(&shader)
                .unwrap()
                .create_table()
                .unwrap();
            for (dim, fmt, expected) in [
                (D2, format, true),
                (D2Array, format, false),
                (D2, incompatible, false),
            ] {
                let view = Descriptor::null_texture(write, dim, fmt).unwrap();
                assert_eq!(view.bind(&table, slot).is_ok(), expected);
            }
        }
        assert!(Descriptor::null_texture(true, D2Ms, 42).is_err());
        assert!(Descriptor::null_texture(false, D2, 0).is_err());
    }

    #[test]
    fn static_descriptor_ranges_exclude_writes_only_while_recorded() {
        let heap = Heap::new(false, 8, None).unwrap();
        let mut region = Region {
            file: File::Cbv,
            visibility: 0,
            index: 0,
            space: 0,
            first: 0,
            count: 3,
            offset: 1,
            flags: 0,
        };
        let view = Rc::new(Descriptor::constant(None).unwrap());
        let pin = Bound::new(heap.clone(), 2, std::iter::once(&region)).unwrap();
        assert!(heap.write(2, view.clone()).is_ok());
        assert!(heap.write(3, view.clone()).is_err());
        assert!(heap.writable(5..7).is_err());
        assert!(heap.writable(6..8).is_ok());
        let mut sources = std::iter::repeat_n((heap.as_ref(), 2), 2);
        assert_eq!(
            heap.copy_range(2..4, &mut sources),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(sources.len(), 2);
        heap.copy_range(6..8, &mut sources).unwrap();
        assert_eq!(sources.len(), 0);
        assert!(Rc::ptr_eq(&heap.read(6).unwrap(), &view));
        assert!(Rc::ptr_eq(&heap.read(7).unwrap(), &view));
        assert_eq!(heap.extent(File::Cbv), 8);
        let second = Bound::new(heap.clone(), 0, std::iter::once(&region)).unwrap();
        let third = Bound::new(heap.clone(), 4, std::iter::once(&region)).unwrap();
        drop(pin);
        assert!(heap.writable(6..8).is_err());
        drop(third);
        assert!(heap.writable(6..8).is_ok());
        assert!(heap.writable(1..2).is_err());
        drop(second);
        assert!(heap.locks.borrow().is_empty());
        region.flags = 1;
        let _pin = Bound::new(heap.clone(), 2, std::iter::once(&region)).unwrap();
        assert!(heap.write(3, view).is_ok());
        assert!(Bound::new(heap, 5, std::iter::once(&region)).is_err());
    }
}
