use super::{Error, Result};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    task::Waker,
};

pub(super) struct D3d10ThreadState {
    protected: Cell<bool>,
    owner: Cell<Option<(u64, u32)>>,
    waiters: RefCell<Vec<Weak<ThreadWaiter>>>,
}

#[derive(Default)]
pub(super) struct ThreadWaiter {
    registered: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl D3d10ThreadState {
    pub(super) fn new(protected: bool) -> Self {
        Self {
            protected: Cell::new(protected),
            owner: Cell::default(),
            waiters: RefCell::default(),
        }
    }

    pub(super) fn blocks(&self, thread: u64, explicit: bool) -> bool {
        self.owner(explicit).is_some_and(|owner| owner != thread)
    }

    pub(super) fn owner(&self, explicit: bool) -> Option<u64> {
        if explicit || self.protected.get() {
            self.owner.get().map(|(owner, _)| owner)
        } else {
            None
        }
    }

    pub(super) fn enter(&self, thread: u64) -> Result<()> {
        let depth = match self.owner.get() {
            None => 1,
            Some((owner, depth)) if owner == thread => {
                depth.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?
            }
            _ => return Err(Error::WAS_STILL_DRAWING),
        };
        self.owner.set(Some((thread, depth)));
        Ok(())
    }

    pub(super) fn leave(&self, thread: u64) -> Result<()> {
        let (owner, depth) = self.owner.get().ok_or(Error::INVALID_CALL)?;
        if owner != thread {
            return Err(Error::INVALID_CALL);
        }
        self.owner.set((depth > 1).then_some((owner, depth - 1)));
        if depth == 1 {
            self.wake_waiters();
        }
        Ok(())
    }

    pub(super) fn set_protected(&self, protected: bool) -> bool {
        let previous = self.protected.replace(protected);
        if previous && !protected {
            self.wake_waiters();
        }
        previous
    }

    pub(super) fn protected(&self) -> bool {
        self.protected.get()
    }

    pub(super) fn register(&self, waiter: &Rc<ThreadWaiter>, waker: &Waker) -> Result<()> {
        if !waiter.registered.get() {
            let mut waiters = self.waiters.borrow_mut();
            waiters.retain(|waiting| waiting.strong_count() != 0);
            waiters.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            waiters.push(Rc::downgrade(waiter));
            waiter.registered.set(true);
        }
        let mut next = waiter.waker.borrow_mut();
        if next.as_ref().is_none_or(|prior| !prior.will_wake(waker)) {
            *next = Some(waker.clone());
        }
        Ok(())
    }

    fn wake_waiters(&self) {
        let waiters = std::mem::take(&mut *self.waiters.borrow_mut());
        for waiter in waiters.into_iter().filter_map(|waiter| waiter.upgrade()) {
            waiter.registered.set(false);
            let waker = waiter.waker.borrow_mut().take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

impl Drop for D3d10ThreadState {
    fn drop(&mut self) {
        self.wake_waiters();
    }
}
