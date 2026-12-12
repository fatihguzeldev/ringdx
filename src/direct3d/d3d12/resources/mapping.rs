use super::{Buffer, Error, HeapType, Renderer, Result};
use crate::graphics::{BlitCompletion, DeviceLossReason};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::{Rc, Weak},
};

/// A lease pins a caller allocation. Resolve the current view on every operation.
/// Read copies upload data from the caller. Write publishes readable bytes to it.
pub trait BufferLease {
    fn read(&self, offset: u32, output: &mut [u8]) -> Result<()>;
    fn write(&self, offset: u32, bytes: &[u8]) -> Result<()>;

    /// A value must change on every external write or mapping generation change.
    fn revision(&self) -> Option<u64> {
        None
    }
}

#[derive(Default)]
pub(super) struct Mappings {
    active: RefCell<Vec<Weak<Mapping>>>,
    last_delivery: RefCell<Option<BlitCompletion>>,
}

struct Mapping {
    buffer: Buffer,
    lease: Rc<dyn BufferLease>,
    readable: Range<u32>,
    active: Cell<bool>,
    captured: Cell<Option<(u64, u64, u32, u32)>>,
}

/// Dropping this guard cancels publication through this particular map generation.
pub struct MappedBuffer(Rc<Mapping>);

fn checked_range(buffer: &Buffer, range: Option<Range<u32>>) -> Result<Range<u32>> {
    let range = range.unwrap_or(0..buffer.size());
    if range.start > range.end || range.end > buffer.size() {
        return Err(Error::INVALID_ARGUMENT);
    }
    let base = buffer.0.offset;
    Ok(base + range.start..base + range.end)
}

fn scratch(size: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

impl Buffer {
    pub async fn map(
        &self,
        renderer: &mut impl Renderer,
        read_range: Option<Range<u32>>,
        lease: Rc<dyn BufferLease>,
    ) -> Result<MappedBuffer> {
        self.device().check_renderer(renderer)?;
        if self.heap_type() == HeapType::Default {
            return Err(Error::INVALID_ARGUMENT);
        }
        let readable = checked_range(self, read_range)?;
        let mappings = self.0.heap.0.mappings.get_or_init(Box::default);
        let map = Rc::new(Mapping {
            buffer: self.clone(),
            lease,
            readable: readable.clone(),
            active: Cell::new(true),
            captured: Cell::new(None),
        });
        if !readable.is_empty() {
            let offset = readable.start - self.0.offset;
            if let Some(bytes) = self.memory().cpu_contents() {
                map.lease.write(
                    offset,
                    &bytes[readable.start as usize..readable.end as usize],
                )?;
            } else if self.memory().is_initial_zero() {
                map.lease.write(offset, &scratch(readable.len())?)?;
            } else {
                let receipt = mappings.publish(renderer, &map, readable)?;
                self.device().loss().while_live(receipt.wait()).await?;
            }
            self.device().check_live()?;
        }
        let mut active = mappings.active.borrow_mut();
        active.retain(|weak| weak.strong_count() != 0);
        active.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        active.push(Rc::downgrade(&map));
        Ok(MappedBuffer(map))
    }

    pub(in crate::direct3d::d3d12) fn publish_mapped(
        &self,
        renderer: &mut impl Renderer,
        written: Range<u32>,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        let Some(mappings) = self.0.heap.0.mappings.get() else {
            return Ok(());
        };
        let active = mappings.active.borrow().clone();
        for weak in active {
            if let Some(map) = weak.upgrade().filter(|map| map.active.get()) {
                let range =
                    written.start.max(map.readable.start)..written.end.min(map.readable.end);
                if !range.is_empty() {
                    deliver(mappings.publish(renderer, &map, range)?);
                }
            }
        }
        Ok(())
    }
}

impl Mappings {
    fn publish(
        &self,
        renderer: &mut impl Renderer,
        map: &Rc<Mapping>,
        range: Range<u32>,
    ) -> Result<BlitCompletion> {
        let offset = range.start - map.buffer.0.offset;
        let weak = Rc::downgrade(map);
        let prior = self
            .last_delivery
            .borrow()
            .clone()
            .filter(|m| !m.is_complete());
        let marker =
            renderer.publish_buffer_range(map.buffer.memory(), range, prior, move |bytes| {
                let Some(map) = weak.upgrade().filter(|map| map.active.get()) else {
                    return;
                };
                let loss = map.buffer.device().loss();
                if !loss.is_lost()
                    && bytes
                        .map_err(Error::from)
                        .and_then(|bytes| map.lease.write(offset, bytes))
                        .is_err()
                {
                    // No successful fence can cover a failed visible write.
                    loss.report_reason(DeviceLossReason::DriverInternal);
                }
            })?;
        self.last_delivery.replace(Some(marker.clone()));
        Ok(marker)
    }
}

impl Mapping {
    fn capture(&self, range: Range<u32>) -> Result<()> {
        let memory = self.buffer.memory();
        let stamp = self.lease.revision();
        if range.is_empty()
            || self.captured.get().is_some_and(|(rev, epoch, start, end)| {
                stamp == Some(rev)
                    && epoch == memory.revision()
                    && start <= range.start
                    && end >= range.end
            })
        {
            return Ok(());
        }
        let mut bytes = scratch(range.len())?;
        self.lease
            .read(range.start - self.buffer.0.offset, &mut bytes)?;
        self.buffer.device().check_live()?;
        if !self.active.get() || self.lease.revision() != stamp {
            return Err(Error::WAS_STILL_DRAWING);
        }
        memory.write_upload(range.start as usize, &bytes)?;
        self.captured
            .set(stamp.map(|rev| (rev, memory.revision(), range.start, range.end)));
        Ok(())
    }
}

impl MappedBuffer {
    pub fn unmap(&self, written_range: Option<Range<u32>>) -> Result<()> {
        if !self.0.active.get() {
            return Err(Error::INVALID_CALL);
        }
        let buffer = &self.0.buffer;
        buffer.device().check_live()?;
        let range = checked_range(buffer, written_range)?;
        if buffer.heap_type() == HeapType::Upload {
            self.0.capture(range)?;
        }
        self.0.active.set(false);
        Ok(())
    }
}

impl Drop for MappedBuffer {
    fn drop(&mut self) {
        self.0.active.set(false);
    }
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Uploads(Vec<(Rc<Mapping>, Range<u32>)>);

impl Uploads {
    pub(in crate::direct3d::d3d12) fn use_range(
        &mut self,
        buffer: &Buffer,
        used: Range<u32>,
    ) -> Result<()> {
        let Some(mappings) = buffer.0.heap.0.mappings.get() else {
            return Ok(());
        };
        if buffer.heap_type() != HeapType::Upload || used.is_empty() {
            return Ok(());
        }
        for map in mappings.active.borrow().iter().filter_map(Weak::upgrade) {
            if !map.active.get() {
                continue;
            }
            let start = map.buffer.0.offset;
            let range = used.start.max(start)..used.end.min(start + map.buffer.size());
            if !range.is_empty() {
                self.0.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                self.0.push((map, range));
            }
        }
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn capture(&mut self) -> Result<()> {
        self.0
            .sort_unstable_by_key(|(map, range)| (Rc::as_ptr(map), range.start));
        let mut spans = self.0.drain(..).peekable();
        while let Some((map, mut span)) = spans.next() {
            while let Some((_, next)) =
                spans.next_if(|(other, next)| Rc::ptr_eq(&map, other) && next.start <= span.end)
            {
                span.end = span.end.max(next.end);
            }
            map.capture(span)?;
        }
        Ok(())
    }
}
