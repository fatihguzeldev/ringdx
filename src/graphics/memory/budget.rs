use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoMemoryInfo {
    pub budget: u64,
    pub current_usage: u64,
    pub available_for_reservation: u64,
    pub current_reservation: u64,
}

#[derive(Debug, Default, Clone, Copy)]
struct Account {
    usage: u64,
    reservation: u64,
}

#[derive(Debug)]
struct Ledger {
    budget: u64,
    total: Account,
    accounts: HashMap<u64, Account>,
}

impl Ledger {
    fn info(&self, process: u64) -> VideoMemoryInfo {
        let personal = self.accounts.get(&process).copied().unwrap_or_default();
        let unavailable =
            (self.total.usage - personal.usage).max(self.total.reservation - personal.reservation);
        VideoMemoryInfo {
            budget: self.budget,
            current_usage: personal.usage,
            available_for_reservation: self.budget.saturating_sub(unavailable),
            current_reservation: personal.reservation,
        }
    }

    fn account(&mut self, process: u64) -> Option<&mut Account> {
        if !self.accounts.contains_key(&process) {
            self.accounts.try_reserve(1).ok()?;
        }
        Some(self.accounts.entry(process).or_default())
    }

    fn prune(&mut self, process: u64) {
        let entry = &self.accounts[&process];
        if entry.usage == 0 && entry.reservation == 0 {
            self.accounts.remove(&process);
        }
    }
}

/// Soft pressure accounting, distinct from the hard legacy video memory pool.
#[derive(Debug)]
pub(crate) struct AdapterBudget(Rc<RefCell<Ledger>>);

impl Default for AdapterBudget {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Ledger {
            budget: 512 << 20,
            total: Account::default(),
            accounts: HashMap::new(),
        })))
    }
}

impl AdapterBudget {
    pub(crate) fn info(&self, process: u64) -> VideoMemoryInfo {
        self.0.borrow().info(process)
    }

    pub(crate) fn change_limit(&self, bytes: u64) -> bool {
        std::mem::replace(&mut self.0.borrow_mut().budget, bytes) != bytes
    }

    pub(crate) fn release_reservation(&self, process: u64) {
        let mut ledger = self.0.borrow_mut();
        if let Some(account) = ledger.accounts.get_mut(&process) {
            let reserved = std::mem::take(&mut account.reservation);
            ledger.total.reservation -= reserved;
            ledger.prune(process);
        }
    }

    pub(crate) fn reserve(&self, process: u64, bytes: u64) -> Option<bool> {
        let mut ledger = self.0.borrow_mut();
        let info = ledger.info(process);
        if bytes > info.available_for_reservation {
            return Some(false);
        }
        ledger.account(process)?.reservation = bytes;
        ledger.total.reservation = ledger.total.reservation - info.current_reservation + bytes;
        ledger.prune(process);
        Some(true)
    }

    pub(crate) fn charge(&self, process: u64, bytes: u64) -> Option<AllocationCharge> {
        let mut ledger = self.0.borrow_mut();
        let total = ledger.total.usage.checked_add(bytes)?;
        if bytes != 0 {
            ledger.account(process)?.usage += bytes;
        }
        ledger.total.usage = total;
        Some(AllocationCharge {
            ledger: self.0.clone(),
            process,
            bytes,
        })
    }
}

/// Retained by the physical backing, never by each view or handle.
#[derive(Debug)]
pub struct AllocationCharge {
    ledger: Rc<RefCell<Ledger>>,
    process: u64,
    bytes: u64,
}

impl Drop for AllocationCharge {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let mut ledger = self.ledger.borrow_mut();
        ledger.total.usage -= self.bytes;
        ledger.accounts.get_mut(&self.process).unwrap().usage -= self.bytes;
        ledger.prune(self.process);
    }
}

/// Physical image planes in a placed allocation share a single budget charge.
/// Until the backend can alias images, only disjoint live ranges are safe.
pub(crate) struct ImageHeap {
    charge: AllocationCharge,
    ranges: RefCell<BTreeMap<u64, u64>>,
}

pub(crate) struct ImagePlacement {
    heap: Rc<ImageHeap>,
    start: u64,
}

impl ImageHeap {
    pub(crate) fn new(charge: AllocationCharge) -> Rc<Self> {
        Rc::new(Self {
            charge,
            ranges: RefCell::default(),
        })
    }

    pub(crate) fn size(&self) -> u64 {
        self.charge.bytes
    }

    pub(crate) fn reserve(self: &Rc<Self>, start: u64, bytes: u64) -> Option<Rc<ImagePlacement>> {
        let end = start.checked_add(bytes)?;
        let mut ranges = self.ranges.borrow_mut();
        if bytes == 0
            || end > self.size()
            || ranges
                .range(..end)
                .next_back()
                .is_some_and(|(_, last)| *last > start)
        {
            return None;
        }
        ranges.insert(start, end);
        Some(Rc::new(ImagePlacement {
            heap: self.clone(),
            start,
        }))
    }
}

impl Drop for ImagePlacement {
    fn drop(&mut self) {
        self.heap.ranges.borrow_mut().remove(&self.start);
    }
}
