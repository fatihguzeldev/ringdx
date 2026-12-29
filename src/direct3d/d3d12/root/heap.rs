//! D3D12 descriptors do not own the referenced resource. A recorded table
//! identifies a heap generation. Submission retains only its consumed views.
mod arrays;
mod clear;
mod textures;
use super::super::{
    Buffer, Error, HeapType, Result, ShaderTable, Texture, feedback,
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
    generation: Cell<u64>,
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
    Feedback {
        map: Weak<feedback::Storage>,
        paired: Option<WeakTexture>,
    },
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

    pub(crate) fn feedback(map: &feedback::Map, paired: Option<&Texture>) -> Result<Self> {
        if let Some(texture) = paired {
            map.validate_pair(texture)?;
        }
        Ok(Self(View::Feedback {
            map: Rc::downgrade(&map.0),
            paired: paired.map(Texture::weak),
        }))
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
        if (write
            && (resource.flags() & 4 == 0
                || range.format.is_srgb()
                || range.format.block_extent() > 1
                || range.format.is_depth()))
            || (!write && resource.flags() & 8 != 0)
        {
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
            View::Feedback { .. }
            | View::Texture { write: true, .. }
            | View::NullTexture { write: true, .. }
            | View::Buffer {
                read_mapping: None, ..
            } => File::Uav,
            _ => File::Srv,
        }
    }

    // An indirect table can overlap declarations of different kinds. Check
    // the descriptor class before upgrading an unrelated resource handle.
    fn bind_projected(&self, table: &ShaderTable, slot: u32) -> Result<()> {
        use crate::shaders::dxbc::StorageAccess;
        match &self.0 {
            View::Sampler(state) => table.bind_projected_sampler(slot, *state),
            View::Texture {
                write: false,
                range,
                resource,
            } => {
                let Ok(declared) = table.layer_declaration(slot) else {
                    return Ok(());
                };
                if range.dimension != declared.dimension || range.component() != declared.component
                {
                    return Ok(());
                }
                let texture = resource.upgrade()?;
                if declared.samples != 0 && declared.samples != texture.sample_count() {
                    return Ok(());
                }
                table.write_sampled_view(slot, Some((&texture, *range)))
            }
            View::Buffer {
                read_mapping: Some(_),
                stride,
                format,
                ..
            } => {
                if table
                    .declared_buffer(slot, StorageAccess::ReadOnly)
                    .and_then(|d| arrays::projected_stride(d.kind, *stride, *format))
                    .is_none()
                {
                    return Ok(());
                }
                self.bind(table, slot)
            }
            View::NullTexture { write: false, .. } => Ok(()),
            _ => self.bind(table, slot),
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
            View::Feedback { map, paired } => {
                let map = feedback::Map(map.upgrade().ok_or(Error::INVALID_ARGUMENT)?);
                let paired = paired.as_ref().map(WeakTexture::upgrade).transpose()?;
                table.write_feedback(slot, map, paired)
            }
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
            generation: Cell::new(0),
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
        self.generation.set(self.generation.get().wrapping_add(1));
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
    pub(super) fn live(&self, file: File, offset: u32) -> u32 {
        self.heap
            .extent(file)
            .saturating_sub(self.base.saturating_add(offset))
    }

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

#[derive(Clone, Copy)]
pub(super) enum Projection {
    Tail(u32),
    Indirect,
    Layers {
        count: u32,
        dimension: TextureDimension,
    },
    Samplers {
        srv: u32,
        count: u32,
    },
}

pub(in crate::direct3d::d3d12) struct Link {
    pub(super) table: Rc<Bound>,
    pub(super) offset: u32,
    pub(super) file: File,
    pub(super) slot: u32,
    pub(super) projection: Option<Projection>,
    pub(super) array: Option<crate::shaders::dxbc::BufferArray>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ArrayKind {
    Buffer(crate::shaders::dxbc::StorageKind, bool, bool),
    Texture(
        TextureDimension,
        crate::shaders::dxbc::ComponentType,
        u32,
        u64,
    ),
    Sampler {
        comparison: bool,
    },
}
type ArrayKey = (*const Heap, u64, u32, u32, ArrayKind);

// The accepted streams keep the heap identities live. Reuse their volatile
// rows only during this one ExecuteCommandLists call. Each bound table still
// needs its own gather after earlier GPU writes, shared across its stages.
#[derive(Default)]
pub(in crate::direct3d::d3d12) struct SharedArrays {
    views: std::collections::HashMap<ArrayKey, (usize, super::super::descriptors::ArrayView)>,
    table: usize,
}

impl SharedArrays {
    pub(in crate::direct3d::d3d12) fn begin_table(&mut self) {
        self.table += 1;
    }
}

impl Link {
    pub(in crate::direct3d::d3d12) fn exceeds_projection(&self) -> bool {
        matches!(self.projection, Some(Projection::Tail(remaining))
            if self.table.live(self.file, self.offset) > remaining)
    }

    pub(in crate::direct3d::d3d12) fn bind(
        &self,
        table: &ShaderTable,
        shared: &mut SharedArrays,
    ) -> Result<()> {
        let index = self
            .table
            .base
            .checked_add(self.offset)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let heap = &self.table.heap;
        let indexed = if let Some(array) = self.array {
            Some((
                array.count,
                self.slot,
                ArrayKind::Buffer(array.kind, array.payload, array.residency),
            ))
        } else if let Some(Projection::Layers { count, dimension }) = self.projection {
            let declared = table.layer_declaration(self.slot + 1)?;
            Some((
                count,
                self.slot,
                ArrayKind::Texture(
                    dimension,
                    declared.component,
                    declared.samples,
                    declared.feedback_uavs,
                ),
            ))
        } else if let Some(Projection::Samplers { srv, count }) = self.projection {
            let comparison = table.indexed_sampler_comparison(self.slot)?;
            Some((count, srv, ArrayKind::Sampler { comparison }))
        } else {
            None
        };
        if let Some((count, srv, kind)) = indexed {
            let live = self.table.live(self.file, self.offset).min(count);
            // A volatile overwrite can change only a view or its component
            // routing, without changing the table's high-water mark.
            let key = (Rc::as_ptr(heap), heap.generation.get(), index, live, kind);
            if let Some((previous, view)) = shared.views.get_mut(&key) {
                table.share_array(srv, view, *previous != shared.table)?;
                *previous = shared.table;
            } else {
                match kind {
                    ArrayKind::Buffer(..) => {
                        let array = self.array.ok_or(Error::INVALID_ARGUMENT)?;
                        heap.bind_array(table, index, array, live)?
                    }
                    ArrayKind::Texture(dimension, ..) => {
                        heap.bind_texture_array(table, index, srv, live, dimension)?
                    }
                    ArrayKind::Sampler { comparison } => {
                        let entries = heap.entries.borrow();
                        let span = entries
                            .get(index as usize..(index + live) as usize)
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        let states = span.iter().map(|entry| match &entry.as_ref()?.0 {
                            View::Sampler(state) => Some(*state),
                            _ => unreachable!("sampler heaps only accept samplers"),
                        });
                        table.bind_sampler_array(comparison, srv, states)?;
                    }
                }
                shared
                    .views
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let payload = !matches!(
                    kind,
                    ArrayKind::Sampler { .. } | ArrayKind::Buffer(_, false, _)
                );
                shared
                    .views
                    .insert(key, (shared.table, table.array_view(srv, payload)));
            }
        } else if let Some(Projection::Tail(_) | Projection::Indirect) = self.projection {
            // Compact projections include unused entries. Never truncate a
            // live descriptor when a volatile table grows after recording.
            if self.exceeds_projection() {
                return Err(Error::UNSUPPORTED);
            }
            if let Some(Some(view)) = heap.entries.borrow().get(index as usize)
                && view.file() == self.file
            {
                view.bind_projected(table, self.slot)?;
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
mod tests;
