//! Only accesses in the same ExecuteCommandLists need an aliasing barrier.
//! Split transitions and interop leases hold their ranges across submissions.
use super::{Error, Result};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy)]
struct Active {
    owner: *const Placement,
    end: u64,
    holds: usize,
}

type Intervals = BTreeMap<u64, Active>;

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Heap {
    held: RefCell<Intervals>,
}

pub(in crate::direct3d::d3d12) struct Placement {
    heap: Rc<Heap>,
    start: u64,
    end: u64,
}

impl Heap {
    pub(in crate::direct3d::d3d12) fn place(
        self: &Rc<Self>,
        start: u64,
        length: u64,
    ) -> Rc<Placement> {
        Rc::new(Placement {
            heap: self.clone(),
            start,
            end: start + length,
        })
    }
}

impl Placement {
    pub(in crate::direct3d::d3d12) fn overlaps(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.heap, &other.heap) && self.start < other.end && other.start < self.end
    }

    fn available(&self, intervals: &Intervals) -> bool {
        // Active intervals are disjoint. Only the last interval starting
        // before our end can overlap an ordinary activation.
        intervals
            .range(..self.end)
            .next_back()
            .is_none_or(|(_, v)| v.end <= self.start || std::ptr::eq(v.owner, self))
    }
    fn entry(&self) -> Active {
        Active {
            owner: self,
            end: self.end,
            holds: 0,
        }
    }
    pub(super) fn can_acquire(&self) -> bool {
        self.available(&self.heap.held.borrow())
    }
    pub(super) fn hold(&self, acquire: bool) {
        let mut intervals = self.heap.held.borrow_mut();
        if acquire {
            debug_assert!(self.available(&intervals));
            intervals
                .entry(self.start)
                .or_insert_with(|| self.entry())
                .holds += 1;
        } else {
            let entry = intervals.get_mut(&self.start).expect("live placement hold");
            debug_assert!(std::ptr::eq(entry.owner, self));
            entry.holds -= 1;
            if entry.holds == 0 {
                intervals.remove(&self.start);
            }
        }
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        let mut held = self.heap.held.borrow_mut();
        if held
            .get(&self.start)
            .is_some_and(|a| std::ptr::eq(a.owner, self))
        {
            held.remove(&self.start);
        }
    }
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct AliasChanges<'a>(
    BTreeMap<*const Heap, (&'a Heap, Intervals)>,
);

impl<'a> AliasChanges<'a> {
    fn intervals(&mut self, placement: &'a Placement) -> &mut Intervals {
        let heap = &*placement.heap;
        &mut self
            .0
            .entry(heap)
            .or_insert_with(|| (heap, heap.held.borrow().clone()))
            .1
    }

    pub(in crate::direct3d::d3d12) fn access(&mut self, placement: &'a Placement) -> Result<()> {
        let intervals = self.intervals(placement);
        if !placement.available(intervals) {
            return Err(Error::INVALID_ARGUMENT);
        }
        intervals
            .entry(placement.start)
            .or_insert_with(|| placement.entry());
        Ok(())
    }

    pub(super) fn split(&mut self, placement: &'a Placement, begin: bool) -> Result<()> {
        let interval = self.intervals(placement).get_mut(&placement.start).unwrap();
        if begin {
            interval.holds += 1;
        } else {
            interval.holds = interval
                .holds
                .checked_sub(1)
                .ok_or(Error::INVALID_ARGUMENT)?;
        }
        Ok(())
    }

    pub(super) fn barrier(
        &mut self,
        before: Option<&'a Placement>,
        after: Option<&'a Placement>,
    ) -> Result<()> {
        if before.is_none() && after.is_none() {
            for (_, ranges) in self.0.values_mut() {
                ranges.retain(|_, a| a.holds != 0);
            }
            return Ok(());
        }
        if let Some(old) = before {
            let ranges = self.intervals(old);
            if !old.available(ranges) || ranges.get(&old.start).is_some_and(|r| r.holds != 0) {
                return Err(Error::INVALID_ARGUMENT);
            }
            ranges.remove(&old.start);
        }
        if let Some(new) = after {
            let ranges = self.intervals(new);
            // A large destination can overlap several smaller resources.
            while let Some((&start, entry)) = ranges.range(..new.end).next_back() {
                if entry.end <= new.start {
                    break;
                }
                if entry.holds != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                ranges.remove(&start);
            }
            ranges.insert(new.start, new.entry());
        }
        Ok(())
    }
    pub(super) fn publish(self) {
        for (heap, mut ranges) in self.0.into_values() {
            ranges.retain(|_, a| a.holds != 0);
            if !ranges.is_empty() || !heap.held.borrow().is_empty() {
                heap.held.replace(ranges);
            }
        }
    }
}
