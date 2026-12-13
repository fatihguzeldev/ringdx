use super::*;
use std::ops::Range;

struct Span {
    heap: Rc<Heap>,
    slots: Range<u32>,
}

impl Span {
    fn address(&self) -> Range<u64> {
        let address = |slot| self.heap.value.start + STEP * u64::from(slot);
        address(self.slots.start)..address(self.slots.end)
    }
}

impl Handles {
    fn span(&self, d: &api::Device, kind: u32, handle: u64, count: u32) -> Result<Span> {
        let (heap, start) = self.resolve(handle)?;
        if !heap.device.same_object(d)
            || heap.value.kind() != kind
            || count > heap.value.count - start
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Span {
            heap,
            slots: start..start + count,
        })
    }

    fn ranges(
        &self,
        h: &impl Host,
        d: &api::Device,
        kind: u32,
        count: u32,
        handles: u64,
        sizes: u64,
    ) -> Result<Vec<Span>> {
        let starts = memory::pointers(h, handles, count)?;
        if sizes != 0 {
            memory::span(
                h,
                sizes,
                (count as usize)
                    .checked_mul(4)
                    .ok_or(Error::INVALID_ARGUMENT)?,
            )?;
        }
        let mut result = Vec::new();
        for (i, ptr) in starts.enumerate() {
            let count = if sizes == 0 {
                1
            } else {
                u32::from_le_bytes(memory::read(h, sizes + i as u64 * 4)?)
            };
            if count == 0 {
                continue;
            }
            result.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            result.push(self.span(d, kind, ptr?, count)?);
        }
        Ok(result)
    }

    pub(super) fn copy(
        &self,
        h: &impl Host,
        d: &api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (dst, src) = if slot == 24 {
            if a.u32(0) == 0 {
                return Ok(0);
            }
            (
                vec![self.span(d, a.u32(3), a[1], a.u32(0))?],
                vec![self.span(d, a.u32(3), a[2], a.u32(0))?],
            )
        } else {
            (
                self.ranges(h, d, a.u32(6), a.u32(0), a[1], a[2])?,
                self.ranges(h, d, a.u32(6), a.u32(3), a[4], a[5])?,
            )
        };
        // Validate the complete scatter/gather before changing any descriptor.
        // Source ranges may repeat, destination ranges must be disjoint.
        let mut writes = BTreeMap::new();
        let mut remaining = 0u64;
        let mut reserve = BTreeMap::new();
        for span in &dst {
            let addresses = span.address();
            if writes
                .range(..addresses.end)
                .next_back()
                .is_some_and(|(_, end)| *end > addresses.start)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            writes.insert(addresses.start, addresses.end);
            remaining += span.slots.len() as u64;
            let heap = &span.heap.value;
            if let Some(shader) = &heap.shader {
                shader.writable(span.slots.clone())?;
            } else {
                let (_, count) = reserve.entry(heap.start).or_insert((heap, 0usize));
                *count += span.slots.len();
            }
        }
        for span in &src {
            let addresses = span.address();
            let heap = &span.heap.value;
            if heap.visible()
                || writes
                    .range(..addresses.end)
                    .next_back()
                    .is_some_and(|(_, end)| *end > addresses.start)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            remaining = remaining
                .checked_sub(span.slots.len() as u64)
                .ok_or(Error::INVALID_ARGUMENT)?;
            for index in span.slots.clone() {
                if let Some(shader) = &heap.shader {
                    shader.read(index)?;
                } else if !heap.views.borrow().contains_key(&index) {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
        }
        if remaining != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        for (heap, n) in reserve.into_values() {
            heap.views
                .borrow_mut()
                .try_reserve(n)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        fn slots(spans: &[Span]) -> impl Iterator<Item = (&Descriptors, u32)> {
            spans
                .iter()
                .flat_map(|span| span.slots.clone().map(|i| (&span.heap.value, i)))
        }
        if dst
            .first()
            .is_some_and(|span| span.heap.value.shader.is_some())
        {
            // Every span was resolved with the same descriptor heap kind.
            let mut sources =
                slots(&src).map_while(|(heap, index)| Some((heap.shader.as_deref()?, index)));
            for span in &dst {
                span.heap
                    .value
                    .shader()?
                    .copy_range(span.slots.clone(), &mut sources)?;
            }
        } else {
            for ((dst, to), (src, from)) in slots(&dst).zip(slots(&src)) {
                let value = src.views.borrow()[&from].clone();
                dst.views.borrow_mut().insert(to, value);
            }
        }
        Ok(0)
    }
}
