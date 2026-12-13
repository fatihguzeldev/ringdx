use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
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
        let charge = self.unpinned(process, bytes);
        let mut ledger = self.0.borrow_mut();
        let total = ledger.total.usage.checked_add(bytes)?;
        if bytes != 0 {
            ledger.account(process)?.usage += bytes;
        }
        ledger.total.usage = total;
        charge.pins.set(1);
        Some(charge)
    }

    pub(crate) fn unpinned(&self, process: u64, bytes: u64) -> AllocationCharge {
        AllocationCharge {
            ledger: self.0.clone(),
            process,
            bytes,
            pins: Cell::new(0),
            priority: Cell::new(0x7800_0000),
        }
    }
}

/// Retained by the physical backing, never by each view or handle.
#[derive(Debug)]
pub struct AllocationCharge {
    ledger: Rc<RefCell<Ledger>>,
    process: u64,
    bytes: u64,
    pins: Cell<u32>,
    priority: Cell<u32>,
}

impl AllocationCharge {
    /// Paging hints belong to physical storage and survive eviction. Logical
    /// residency never discards pinned storage to satisfy a higher priority.
    pub(crate) fn set_priority(&self, priority: u32) {
        self.priority.set(priority);
    }

    pub(crate) fn resident(&self) -> bool {
        self.pins.get() != 0
    }
}

/// Changes the logical video-memory budget. Browser storage is retained so
/// eviction preserves contents, mappings and GPU virtual addresses.
#[derive(Default)]
pub(crate) struct ResidencyBatch {
    changes: HashMap<*const AllocationCharge, (Rc<AllocationCharge>, u32)>,
}

impl ResidencyBatch {
    pub(crate) fn add(&mut self, charge: &Rc<AllocationCharge>) -> Option<()> {
        self.changes.try_reserve(1).ok()?;
        let (_, count) = self
            .changes
            .entry(Rc::as_ptr(charge))
            .or_insert_with(|| (charge.clone(), 0));
        *count = count.checked_add(1)?;
        Some(())
    }

    /// Preflight all reference counts and reserve any account storage before
    /// publishing the first change. All entries must belong to one device.
    pub(crate) fn apply(self, acquire: bool) -> Result<(), crate::graphics::RenderError> {
        use crate::graphics::RenderError as E;
        let Some((first, _)) = self.changes.values().next() else {
            return Ok(());
        };
        let process = first.process;
        let mut bytes = 0u64;
        for (charge, n) in self.changes.values() {
            if charge.process != process || !Rc::ptr_eq(&charge.ledger, &first.ledger) {
                return Err(E::InvalidCall);
            }
            let old = charge.pins.get();
            if acquire {
                old.checked_add(*n).ok_or(E::OutOfMemory)?;
            } else if old < *n {
                return Err(E::InvalidCall);
            }
            if (acquire && old == 0) || (!acquire && old == *n) {
                bytes = bytes.checked_add(charge.bytes).ok_or(E::OutOfMemory)?;
            }
        }
        if bytes != 0 {
            let mut ledger = first.ledger.borrow_mut();
            if acquire {
                if bytes > ledger.budget.saturating_sub(ledger.total.usage) {
                    return Err(E::OutOfMemory);
                }
                ledger.account(process).ok_or(E::OutOfMemory)?.usage += bytes;
                ledger.total.usage += bytes;
            } else {
                ledger.total.usage -= bytes;
                ledger.accounts.get_mut(&process).unwrap().usage -= bytes;
                ledger.prune(process);
            }
        }
        for (charge, n) in self.changes.into_values() {
            let old = charge.pins.get();
            charge.pins.set(if acquire { old + n } else { old - n });
        }
        Ok(())
    }
}

impl Drop for AllocationCharge {
    fn drop(&mut self) {
        if self.bytes == 0 || !self.resident() {
            return;
        }
        let mut ledger = self.ledger.borrow_mut();
        ledger.total.usage -= self.bytes;
        ledger.accounts.get_mut(&self.process).unwrap().usage -= self.bytes;
        ledger.prune(self.process);
    }
}

#[test]
fn residency_preflights_budget_and_duplicate_references_as_one_change() {
    use crate::graphics::RenderError as E;
    let budget = AdapterBudget::default();
    let first = Rc::new(budget.charge(1, 32).unwrap());
    let second = Rc::new(budget.charge(1, 64).unwrap());
    let batch = |items: &[&Rc<AllocationCharge>], acquire| {
        let mut b = ResidencyBatch::default();
        for item in items {
            b.add(item).unwrap();
        }
        b.apply(acquire)
    };
    assert_eq!(
        batch(&[&first, &second, &second], false),
        Err(E::InvalidCall)
    );
    assert_eq!(budget.info(1).current_usage, 96);
    batch(&[&first, &second], false).unwrap();
    assert_eq!(budget.info(1).current_usage, 0);
    first.set_priority(0xa001_1234);
    budget.change_limit(90);
    assert_eq!(batch(&[&first, &second], true), Err(E::OutOfMemory));
    assert!(!first.resident() && !second.resident());
    assert_eq!(budget.info(1).current_usage, 0);
    assert_eq!(first.priority.get(), 0xa001_1234);
    assert_eq!(second.priority.get(), 0x7800_0000);
    budget.change_limit(96);
    batch(&[&first, &first, &second], true).unwrap();
    assert_eq!(budget.info(1).current_usage, 96);
    batch(&[&first], false).unwrap();
    assert!(first.resident());
    batch(&[&first], false).unwrap();
    assert_eq!(budget.info(1).current_usage, 64);
    drop((first, second));
    assert_eq!(budget.info(1).current_usage, 0);
}
