use super::{Error, Result};
use crate::graphics::DeviceLoss;
use std::{
    any::Any,
    cell::RefCell,
    collections::VecDeque,
    future::{Future, poll_fn},
    pin::pin,
    rc::{Rc, Weak},
    task::{Poll, Waker},
};

const FAIL: Error = Error(0x8000_4005);
const WAIT_ABANDONED: Error = Error(0x80);
const WAIT_TIMEOUT: Error = Error(0x102);

pub(crate) type KeyedOwner = Weak<dyn Any>;

pub(crate) struct KeyedState {
    backend: Option<DeviceLoss>,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    owner: Option<KeyedOwner>,
    generation: u64,
    key: u64,
    abandoned: bool,
    waiters: VecDeque<Weak<Waiter>>,
}

struct Waiter {
    owner: KeyedOwner,
    key: u64,
    waker: RefCell<Option<Waker>>,
}

pub(crate) struct KeyedWait {
    mutex: Rc<KeyedState>,
    waiter: Rc<Waiter>,
}

impl State {
    fn first_matching(&self) -> Option<Rc<Waiter>> {
        self.waiters
            .iter()
            .filter_map(Weak::upgrade)
            .find(|waiter| waiter.key == self.key)
    }

    fn removal(&mut self, waiter: &Rc<Waiter>) {
        let id = Rc::as_ptr(waiter);
        self.waiters.retain(|entry| entry.as_ptr() != id);
    }

    fn claim(&mut self, owner: &KeyedOwner) {
        self.generation = self.generation.wrapping_add(1);
        self.owner = Some(owner.clone());
    }

    fn can_acquire(&self, owner: &KeyedOwner, key: u64) -> Result<bool> {
        if self.abandoned {
            return Err(WAIT_ABANDONED);
        }
        match &self.owner {
            Some(current) if current.ptr_eq(owner) => Err(FAIL),
            Some(_) => Ok(false),
            None => Ok(self.key == key),
        }
    }

    fn next_wake(&self) -> Option<Waker> {
        if self.owner.is_some() || self.abandoned {
            return None;
        }
        self.first_matching()
            .and_then(|waiter| waiter.waker.borrow_mut().take())
    }
}

impl KeyedState {
    pub(crate) fn new(backend: Option<DeviceLoss>) -> Self {
        Self {
            backend,
            state: RefCell::default(),
        }
    }

    fn abandon(&self, wake_waiters: bool) {
        let pending = {
            let mut state = self.state.borrow_mut();
            state.abandoned = true;
            state.owner = None;
            std::mem::take(&mut state.waiters)
        };
        if wake_waiters {
            for waiter in pending.into_iter().filter_map(|waiter| waiter.upgrade()) {
                let waker = waiter.waker.borrow_mut().take();
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        }
    }

    fn observe_loss(&self) {
        if self.backend.as_ref().is_some_and(DeviceLoss::is_lost) {
            self.abandon(false);
        }
    }

    pub(crate) fn owner_retired(&self) {
        let retired = self
            .state
            .borrow()
            .owner
            .as_ref()
            .is_some_and(|owner| owner.strong_count() == 0);
        if retired {
            self.abandon(!self.backend.as_ref().is_some_and(DeviceLoss::is_lost));
        }
    }

    pub(crate) fn try_acquire(&self, owner: &KeyedOwner, key: u64) -> Result<()> {
        self.observe_loss();
        let mut state = self.state.borrow_mut();
        if !state.can_acquire(owner, key)? || state.first_matching().is_some() {
            return Err(WAIT_TIMEOUT);
        }
        state.claim(owner);
        Ok(())
    }

    pub(crate) fn begin(
        self: &Rc<Self>,
        owner: &KeyedOwner,
        key: u64,
    ) -> Result<Option<KeyedWait>> {
        match self.try_acquire(owner, key) {
            Ok(()) => return Ok(None),
            Err(error) if error != WAIT_TIMEOUT => return Err(error),
            _ => {}
        }
        let waiter = Rc::new(Waiter {
            owner: owner.clone(),
            key,
            waker: RefCell::default(),
        });
        let mut state = self.state.borrow_mut();
        state
            .waiters
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        state.waiters.push_back(Rc::downgrade(&waiter));
        Ok(Some(KeyedWait {
            mutex: self.clone(),
            waiter,
        }))
    }

    pub(crate) fn owns(&self, owner: &KeyedOwner) -> bool {
        self.owned_by(owner.as_ptr())
    }

    pub(crate) fn allows(&self, owner: &dyn Any) -> bool {
        self.owned_by(std::ptr::from_ref(owner))
    }

    fn owned_by(&self, owner: *const dyn Any) -> bool {
        !self.backend.as_ref().is_some_and(DeviceLoss::is_lost)
            && self
                .state
                .borrow()
                .owner
                .as_ref()
                .is_some_and(|current| std::ptr::addr_eq(current.as_ptr(), owner))
    }

    pub(crate) fn release(
        &self,
        owner: &KeyedOwner,
        key: u64,
        seal: impl FnOnce() -> Result<()>,
        unbind: impl FnOnce(),
    ) -> Result<()> {
        self.observe_loss();
        if !self.owns(owner) {
            return Err(FAIL);
        }
        let generation = self.state.borrow().generation;
        seal()?;
        self.observe_loss();
        if !self.owns(owner) {
            return Err(FAIL);
        }
        let wake = {
            let mut state = self.state.borrow_mut();
            if state.generation != generation {
                return Err(FAIL);
            }
            unbind();
            state.key = key;
            state.owner = None;
            state.next_wake()
        };
        if let Some(waker) = wake {
            waker.wake();
        }
        Ok(())
    }
}

impl KeyedWait {
    pub(crate) async fn wait(self, deadline: impl Future<Output = ()>) -> Result<()> {
        let mut deadline = pin!(deadline);
        let acquire = poll_fn(|cx| {
            let expired = deadline.as_mut().poll(cx).is_ready();
            let mut state = self.mutex.state.borrow_mut();
            let allowed = state.can_acquire(&self.waiter.owner, self.waiter.key)?;
            if expired {
                return Poll::Ready(Err(WAIT_TIMEOUT));
            }
            if allowed
                && state
                    .first_matching()
                    .is_some_and(|next| Rc::ptr_eq(&next, &self.waiter))
            {
                state.removal(&self.waiter);
                state.claim(&self.waiter.owner);
                return Poll::Ready(Ok(()));
            }
            let mut waker = self.waiter.waker.borrow_mut();
            if waker.as_ref().is_none_or(|old| !old.will_wake(cx.waker())) {
                *waker = Some(cx.waker().clone());
            }
            Poll::Pending
        });
        if let Some(backend) = &self.mutex.backend {
            match backend.while_live(acquire).await {
                Ok(status) => status,
                Err(_) => {
                    self.mutex.abandon(false);
                    Err(WAIT_ABANDONED)
                }
            }
        } else {
            acquire.await
        }
    }
}

impl Drop for KeyedWait {
    fn drop(&mut self) {
        let wake = {
            let mut state = self.mutex.state.borrow_mut();
            state.removal(&self.waiter);
            state.next_wake()
        };
        if let Some(waker) = wake {
            waker.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future, task::Context};

    fn owner(device: &Rc<u8>) -> KeyedOwner {
        Rc::<u8>::downgrade(device)
    }

    #[test]
    fn acquisition_is_fifo_for_the_released_key_and_canceled_waits_retire() {
        let mutex = Rc::new(KeyedState::new(None));
        let a = Rc::new(0);
        let b = Rc::new(0);
        let c = Rc::new(0);
        let d = Rc::new(0);
        let key = 0x12ab_cdef_9876_5432;
        assert_eq!(mutex.try_acquire(&owner(&a), key), Err(WAIT_TIMEOUT));
        mutex.try_acquire(&owner(&a), 0).unwrap();
        assert_eq!(mutex.try_acquire(&owner(&a), key), Err(FAIL));
        let canceled = mutex.begin(&owner(&d), key).unwrap().unwrap();
        let mut first = pin!(
            mutex
                .begin(&owner(&b), key)
                .unwrap()
                .unwrap()
                .wait(future::pending())
        );
        let mut second = pin!(
            mutex
                .begin(&owner(&c), key)
                .unwrap()
                .unwrap()
                .wait(future::pending())
        );
        let mut cx = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut cx).is_pending());
        assert!(second.as_mut().poll(&mut cx).is_pending());
        assert_eq!(
            mutex.release(
                &owner(&b),
                key,
                || panic!("non-owner flushed"),
                || panic!("non-owner unbound")
            ),
            Err(FAIL)
        );
        let sealed = std::cell::Cell::new(false);
        mutex
            .release(
                &owner(&a),
                key,
                || {
                    sealed.set(true);
                    Ok(())
                },
                || assert!(sealed.get()),
            )
            .unwrap();
        assert_eq!(mutex.try_acquire(&owner(&a), key), Err(WAIT_TIMEOUT));
        drop(canceled);
        assert!(second.as_mut().poll(&mut cx).is_pending());
        assert_eq!(first.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
        mutex.release(&owner(&b), key, || Ok(()), || {}).unwrap();
        assert_eq!(second.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
    }

    #[test]
    fn timeouts_and_owner_retirement_have_distinct_status_and_leave_no_reservations() {
        let mutex = Rc::new(KeyedState::new(None));
        let a = Rc::new(0);
        let b = Rc::new(0);
        mutex.try_acquire(&owner(&a), 0).unwrap();
        let mut timed = pin!(
            mutex
                .begin(&owner(&b), 3)
                .unwrap()
                .unwrap()
                .wait(future::ready(()))
        );
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(timed.as_mut().poll(&mut cx), Poll::Ready(Err(WAIT_TIMEOUT)));
        mutex.release(&owner(&a), 3, || Ok(()), || {}).unwrap();
        mutex.try_acquire(&owner(&b), 3).unwrap();
        let mut orphaned = pin!(
            mutex
                .begin(&owner(&a), 3)
                .unwrap()
                .unwrap()
                .wait(future::pending())
        );
        assert!(orphaned.as_mut().poll(&mut cx).is_pending());
        drop(b);
        mutex.owner_retired();
        assert_eq!(
            orphaned.as_mut().poll(&mut cx),
            Poll::Ready(Err(WAIT_ABANDONED))
        );
        assert_eq!(mutex.try_acquire(&owner(&a), 3), Err(WAIT_ABANDONED));
    }

    #[test]
    fn physical_device_loss_abandons_a_wait_even_when_the_owner_never_releases() {
        let loss = DeviceLoss::default();
        let mutex = Rc::new(KeyedState::new(Some(loss.clone())));
        let a = Rc::new(0);
        let b = Rc::new(0);
        mutex.try_acquire(&owner(&a), 0).unwrap();
        let mut blocked = pin!(
            mutex
                .begin(&owner(&b), 1)
                .unwrap()
                .unwrap()
                .wait(future::pending())
        );
        let mut cx = Context::from_waker(Waker::noop());
        assert!(blocked.as_mut().poll(&mut cx).is_pending());
        loss.report();
        assert_eq!(
            blocked.as_mut().poll(&mut cx),
            Poll::Ready(Err(WAIT_ABANDONED))
        );
        assert!(!mutex.allows(a.as_ref()));
    }
}
