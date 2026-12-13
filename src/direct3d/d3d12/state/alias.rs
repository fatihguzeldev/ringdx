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

    fn conflict<'a>(&self, intervals: &'a Intervals) -> Option<&'a Active> {
        // Active intervals are disjoint. Only the last interval starting
        // before our end needs to be checked for an ordinary activation.
        intervals
            .range(..self.end)
            .next_back()
            .map(|(_, v)| v)
            .filter(|v| v.end > self.start)
    }
    fn available(&self, intervals: &Intervals) -> bool {
        self.conflict(intervals)
            .is_none_or(|v| std::ptr::eq(v.owner, self))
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
        self.update_hold(&mut self.heap.held.borrow_mut(), acquire);
    }
    fn update_hold(&self, intervals: &mut Intervals, acquire: bool) {
        if acquire {
            debug_assert!(self.available(intervals));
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

struct Batch<'a> {
    heap: &'a Heap,
    active: Intervals,
    // Ordinary accesses query held ranges in place. Only a split barrier
    // needs a speculative copy to make its changes visible to later commands.
    splits: Option<Intervals>,
}

impl Batch<'_> {
    fn held(&self, p: &Placement) -> Option<Active> {
        match &self.splits {
            Some(pins) => p.conflict(pins).copied(),
            None => p.conflict(&self.heap.held.borrow()).copied(),
        }
    }
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct AliasChanges<'a>(BTreeMap<*const Heap, Batch<'a>>);

impl<'a> AliasChanges<'a> {
    fn batch(&mut self, placement: &'a Placement) -> &mut Batch<'a> {
        let heap = &*placement.heap;
        self.0.entry(heap).or_insert_with(|| Batch {
            heap,
            active: Intervals::new(),
            splits: None,
        })
    }

    pub(in crate::direct3d::d3d12) fn access(&mut self, placement: &'a Placement) -> Result<()> {
        let batch = self.batch(placement);
        if !placement.available(&batch.active)
            || batch
                .held(placement)
                .is_some_and(|a| !std::ptr::eq(a.owner, placement))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        batch
            .active
            .entry(placement.start)
            .or_insert_with(|| placement.entry());
        Ok(())
    }

    pub(super) fn split(&mut self, placement: &'a Placement, begin: bool) {
        let batch = self.batch(placement);
        let pins = batch
            .splits
            .get_or_insert_with(|| batch.heap.held.borrow().clone());
        placement.update_hold(pins, begin);
    }

    pub(super) fn barrier(
        &mut self,
        before: Option<&'a Placement>,
        after: Option<&'a Placement>,
    ) -> Result<()> {
        if before.is_none() && after.is_none() {
            for batch in self.0.values_mut() {
                batch.active.clear();
            }
            return Ok(());
        }
        if let Some(old) = before {
            let batch = self.batch(old);
            if !old.available(&batch.active) || batch.held(old).is_some() {
                return Err(Error::INVALID_ARGUMENT);
            }
            batch.active.remove(&old.start);
        }
        if let Some(new) = after {
            let batch = self.batch(new);
            if batch.held(new).is_some() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let ranges = &mut batch.active;
            // A large destination can overlap several smaller resources.
            while let Some((&start, entry)) = ranges.range(..new.end).next_back() {
                if entry.end <= new.start {
                    break;
                }
                ranges.remove(&start);
            }
            ranges.insert(new.start, new.entry());
        }
        Ok(())
    }
    pub(super) fn publish(self) {
        for batch in self.0.into_values() {
            if let Some(pins) = batch.splits {
                batch.heap.held.replace(pins);
            }
        }
    }
}

#[test]
fn ordinary_groups_borrow_live_ranges_even_across_wildcards() {
    let heap = Rc::new(Heap::default());
    let leased = heap.place(0, 32);
    let other = heap.place(32, 32);
    let span = heap.place(0, 64);
    leased.hold(true);
    let mut changes = AliasChanges::default();
    changes.access(&other).unwrap();
    changes.barrier(None, None).unwrap();
    assert!(changes.barrier(None, Some(&span)).is_err());
    assert!(changes.batch(&leased).splits.is_none());
    changes.publish();
    assert!(!span.can_acquire());
    leased.hold(false);
    assert!(span.can_acquire());
}
