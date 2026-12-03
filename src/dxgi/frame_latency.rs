use super::{Error, Result};
use crate::graphics::{BlitCompletion, DeviceLoss};
use std::{
    collections::VecDeque,
    future::poll_fn,
    sync::{Arc, Mutex, Weak},
    task::{Poll, Waker},
};

type Waiter = Mutex<Waker>;

struct State {
    slots: usize,
    limit: u32,
    pending: usize,
    generation: u64,
    available: bool,
    closed: bool,
    waiters: VecDeque<Weak<Waiter>>,
}

impl State {
    fn effective_limit(&self) -> usize {
        self.slots.min(self.limit as usize)
    }

    fn first_waiter(&mut self) -> Option<Arc<Waiter>> {
        while let Some(waiter) = self.waiters.front() {
            if let Some(waiter) = waiter.upgrade() {
                return Some(waiter);
            }
            self.waiters.pop_front();
        }
        None
    }

    fn ready_waiter(&mut self) -> Option<Waker> {
        if self.available && !self.closed {
            self.first_waiter()
                .map(|waiter| waiter.lock().unwrap().clone())
        } else {
            None
        }
    }
}

struct Event {
    state: Mutex<State>,
    loss: DeviceLoss,
}

/// Auto-reset readiness of one swap chain. The host may close a handle independently of it.
#[derive(Clone)]
pub struct FrameLatencyEvent(Arc<Event>);

impl FrameLatencyEvent {
    pub(crate) fn new(slots: u32, loss: DeviceLoss) -> Self {
        Self(Arc::new(Event {
            state: Mutex::new(State {
                slots: slots as usize,
                limit: 1,
                pending: 0,
                generation: 1,
                available: true,
                closed: false,
                waiters: VecDeque::new(),
            }),
            loss,
        }))
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Wait on the swap-chain credit. A host closes its copy by dropping its wait.
    pub async fn wait(&self) -> Result<()> {
        let mut registration = Registration {
            event: self,
            waiter: None,
        };
        self.0
            .loss
            .while_live(poll_fn(|context| {
                let mut state = self.0.state.lock().unwrap();
                if state.closed {
                    return Poll::Ready(Err(Error::INVALID_CALL));
                }
                let first = state.first_waiter();
                if state.available
                    && first.as_ref().is_none_or(|first| {
                        registration
                            .waiter
                            .as_ref()
                            .is_some_and(|waiter| Arc::ptr_eq(first, waiter))
                    })
                {
                    state.available = false;
                    if first.is_some() {
                        state.waiters.pop_front();
                    }
                    return Poll::Ready(Ok(()));
                }
                if let Some(waiter) = &registration.waiter {
                    waiter.lock().unwrap().clone_from(context.waker());
                } else {
                    if state.waiters.try_reserve(1).is_err() {
                        return Poll::Ready(Err(Error::OUT_OF_MEMORY));
                    }
                    let waiter = Arc::new(Mutex::new(context.waker().clone()));
                    state.waiters.push_back(Arc::downgrade(&waiter));
                    registration.waiter = Some(waiter);
                }
                Poll::Pending
            }))
            .await?
    }

    pub(crate) fn limit(&self) -> u32 {
        self.0.state.lock().unwrap().limit
    }

    pub(crate) fn effective_limit(&self) -> usize {
        self.0.state.lock().unwrap().effective_limit()
    }

    pub(crate) fn set_limit(&self, limit: u32) -> Result<bool> {
        if !(1..=16).contains(&limit) {
            return Err(Error::INVALID_CALL);
        }
        let mut state = self.0.state.lock().unwrap();
        let previous = state.limit;
        if previous == limit {
            return Ok(false);
        }
        let was_available = state.pending < state.effective_limit();
        state.limit = limit;
        let can_accept = state.pending < state.effective_limit();
        if !can_accept || !was_available {
            state.available = can_accept;
        }
        let waiter = state.ready_waiter();
        drop(state);
        wake(waiter);
        Ok(true)
    }

    pub(crate) fn accepted(&self, completion: Option<&BlitCompletion>) {
        let completion = completion.filter(|completion| !completion.is_complete());
        let mut state = self.0.state.lock().unwrap();
        state.pending += usize::from(completion.is_some());
        state.available = state.pending < state.effective_limit();
        let generation = state.generation;
        let waiter = state.ready_waiter();
        drop(state);
        if let Some(completion) = completion {
            let event = Arc::downgrade(&self.0);
            completion.on_complete(move || {
                if let Some(event) = event.upgrade() {
                    let mut state = event.state.lock().unwrap();
                    if !state.closed && state.generation == generation {
                        state.pending -= 1;
                        state.available = state.pending < state.effective_limit();
                        let waiter = state.ready_waiter();
                        drop(state);
                        wake(waiter);
                    }
                }
            });
        }
        wake(waiter);
    }

    pub(crate) fn resized(&self, slots: u32, generation: u64) {
        let mut state = self.0.state.lock().unwrap();
        state.slots = slots as usize;
        state.generation = generation;
        state.pending = 0;
        state.available = true;
        let waiter = state.ready_waiter();
        drop(state);
        wake(waiter);
    }

    pub(crate) fn close(&self) {
        let waiters = {
            let mut state = self.0.state.lock().unwrap();
            state.closed = true;
            std::mem::take(&mut state.waiters)
        };
        for waiter in waiters.into_iter().filter_map(|waiter| waiter.upgrade()) {
            let waiter = waiter.lock().unwrap().clone();
            waiter.wake();
        }
    }
}

fn wake(waiter: Option<Waker>) {
    if let Some(waiter) = waiter {
        waiter.wake();
    }
}

struct Registration<'a> {
    event: &'a FrameLatencyEvent,
    waiter: Option<Arc<Waiter>>,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let Some(waiter) = self.waiter.take() else {
            return;
        };
        let mut state = self.event.0.state.lock().unwrap();
        let first = state
            .first_waiter()
            .is_some_and(|first| Arc::ptr_eq(&first, &waiter));
        drop(waiter);
        // Only abandoning the front waiter can unblock the next one.
        let next = first.then(|| state.ready_waiter()).flatten();
        drop(state);
        wake(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        pin::pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Wake},
    };

    #[derive(Default)]
    struct Guest(AtomicUsize);

    impl Wake for Guest {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn retirements_grant_one_credit_and_ignore_replaced_generations() {
        let loss = DeviceLoss::default();
        let event = FrameLatencyEvent::new(2, loss.clone());
        let first = BlitCompletion::default();
        let second = BlitCompletion::default();
        let first_guest = Arc::new(Guest::default());
        let got_first = Waker::from(first_guest.clone());
        let second_guest = Arc::new(Guest::default());
        let got_second = Waker::from(second_guest.clone());
        let mut cx_one = Context::from_waker(&got_first);
        let mut cx_two = Context::from_waker(&got_second);

        assert_eq!(pin!(event.wait()).poll(&mut cx_one), Poll::Ready(Ok(())));
        event.accepted(Some(&first));
        let mut one = pin!(event.wait());
        let mut two = pin!(event.wait());
        assert!(one.as_mut().poll(&mut cx_one).is_pending());
        assert!(two.as_mut().poll(&mut cx_two).is_pending());
        first.complete();
        assert_eq!(first_guest.0.load(Ordering::Relaxed), 1);
        assert_eq!(second_guest.0.load(Ordering::Relaxed), 0);
        assert!(two.as_mut().poll(&mut cx_two).is_pending());
        assert_eq!(one.as_mut().poll(&mut cx_one), Poll::Ready(Ok(())));
        event.accepted(Some(&second));
        event.resized(2, 2);
        assert_eq!(two.as_mut().poll(&mut cx_two), Poll::Ready(Ok(())));
        let current = BlitCompletion::default();
        event.accepted(Some(&current));
        let mut next = pin!(event.wait());
        assert!(next.as_mut().poll(&mut cx_one).is_pending());
        second.complete();
        assert!(next.as_mut().poll(&mut cx_one).is_pending());
        loss.report();
        assert_eq!(
            next.as_mut().poll(&mut cx_one),
            Poll::Ready(Err(Error::DEVICE_REMOVED))
        );
        current.complete();
    }

    #[test]
    fn higher_latency_unblocks_and_close_cancels_a_pending_wait() {
        let event = FrameLatencyEvent::new(2, DeviceLoss::default());
        let pending = BlitCompletion::default();
        event.accepted(Some(&pending));
        let mut waiting = pin!(event.wait());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        assert_eq!(event.set_limit(0), Err(Error::INVALID_CALL));
        assert_eq!(event.set_limit(17), Err(Error::INVALID_CALL));
        assert_eq!(event.set_limit(2), Ok(true));
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
        let mut other = pin!(event.wait());
        assert!(other.as_mut().poll(&mut cx).is_pending());
        event.close();
        assert_eq!(
            other.as_mut().poll(&mut cx),
            Poll::Ready(Err(Error::INVALID_CALL))
        );
    }
}
