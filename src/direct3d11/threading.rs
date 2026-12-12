use super::{Error, Result};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    task::Waker,
};

#[derive(Default)]
pub(super) struct ThreadState {
    protected: Cell<bool>,
    owner: Cell<Option<(u64, u32)>>,
    waiters: ThreadWaiters,
}

#[derive(Default)]
pub(super) struct ThreadWaiter {
    registered: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl ThreadState {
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
            self.waiters.wake();
        }
        Ok(())
    }

    pub(super) fn set_protected(&self, protected: bool) -> bool {
        let previous = self.protected.replace(protected);
        if previous && !protected {
            self.waiters.wake();
        }
        previous
    }

    pub(super) fn protected(&self) -> bool {
        self.protected.get()
    }

    pub(super) fn register(&self, waiter: &Rc<ThreadWaiter>, waker: &Waker) -> Result<()> {
        if !waiter.registered.get() {
            self.waiters.watch(waiter)?;
            waiter.registered.set(true);
        }
        let mut next = waiter.waker.borrow_mut();
        if next.as_ref().is_none_or(|prior| !prior.will_wake(waker)) {
            *next = Some(waker.clone());
        }
        Ok(())
    }
}

/// The process and the lock watch the same parked call. Only one can take its waker.
#[derive(Default)]
pub(super) struct ThreadWaiters(RefCell<Vec<Weak<ThreadWaiter>>>);

impl ThreadWaiters {
    pub(super) fn watch(&self, waiter: &Rc<ThreadWaiter>) -> Result<()> {
        let mut waiters = self.0.borrow_mut();
        if waiters.len() == waiters.capacity() {
            waiters.retain(|waiting| waiting.strong_count() != 0);
            waiters.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        waiters.push(Rc::downgrade(waiter));
        Ok(())
    }

    fn wake(&self) {
        let waiters = std::mem::take(&mut *self.0.borrow_mut());
        for waiter in waiters.into_iter().filter_map(|waiter| waiter.upgrade()) {
            waiter.registered.set(false);
            let waker = waiter.waker.borrow_mut().take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

impl Drop for ThreadWaiters {
    fn drop(&mut self) {
        self.wake();
    }
}
