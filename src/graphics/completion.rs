use super::RenderError;
use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Poll, Waker},
};

type Waiter = Mutex<Waker>;
type Callback = Box<dyn FnOnce() + Send>;
type QueueEvent = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Observers {
    waiters: Vec<Weak<Waiter>>,
    callbacks: Vec<Callback>,
    queue_events: Vec<QueueEvent>,
}

#[derive(Debug, Default)]
struct Completion {
    retired: AtomicBool,
    observers: OnceLock<Mutex<Observers>>,
}

impl std::fmt::Debug for Observers {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Observers")
            .field("waiters", &self.waiters.len())
            .field("callbacks", &self.callbacks.len())
            .field("queue_events", &self.queue_events.len())
            .finish()
    }
}

/// Queue retirement or an explicitly named host event. Physical display is independent.
#[derive(Clone, Debug, Default)]
pub struct BlitCompletion(Arc<Completion>);

impl BlitCompletion {
    pub fn complete(&self) {
        if self.0.retired.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(observers) = self.0.observers.get() {
            let observers = std::mem::take(&mut *observers.lock().unwrap());
            for callback in observers.callbacks {
                callback();
            }
            for event in observers.queue_events {
                event();
            }
            for entry in observers.waiters {
                if let Some(task) = entry.upgrade() {
                    let waker = task.lock().unwrap().clone();
                    waker.wake();
                }
            }
        }
    }
    pub fn is_complete(&self) -> bool {
        self.0.retired.load(Ordering::Acquire)
    }
    /// Invoke a retirement observer once, including for an already retired receipt.
    pub(crate) fn on_complete(&self, callback: impl FnOnce() + Send + 'static) {
        if !self.is_complete() {
            let mut observers = self.0.observers.get_or_init(Mutex::default).lock().unwrap();
            if !self.is_complete() {
                observers.callbacks.push(Box::new(callback));
                return;
            }
        }
        callback();
    }

    pub(crate) fn signal_queue_event(&self, event: QueueEvent) -> Result<(), RenderError> {
        if !self.is_complete() {
            let mut observers = self.0.observers.get_or_init(Mutex::default).lock().unwrap();
            if !self.is_complete() {
                if !observers
                    .queue_events
                    .iter()
                    .any(|prior| Arc::ptr_eq(prior, &event))
                {
                    observers
                        .queue_events
                        .try_reserve(1)
                        .map_err(|_| RenderError::OutOfMemory)?;
                    observers.queue_events.push(event);
                }
                return Ok(());
            }
        }
        event();
        Ok(())
    }

    pub async fn wait(&self) {
        let mut registration: Option<Arc<Waiter>> = None;
        poll_fn(|cx| {
            if self.is_complete() {
                return Poll::Ready(());
            }
            let mut observers = self.0.observers.get_or_init(Mutex::default).lock().unwrap();
            if self.is_complete() {
                return Poll::Ready(());
            }
            if let Some(task) = &registration {
                task.lock().unwrap().clone_from(cx.waker());
            } else {
                if observers.waiters.len() == observers.waiters.capacity() {
                    observers.waiters.retain(|e| e.strong_count() != 0);
                }
                let task = Arc::new(Mutex::new(cx.waker().clone()));
                observers.waiters.push(Arc::downgrade(&task));
                registration = Some(task);
            }
            Poll::Pending
        })
        .await
    }
    pub(crate) async fn wait_or(&self, other: &Self) {
        let mut first = pin!(self.wait());
        let mut second = pin!(other.wait());
        poll_fn(|cx| {
            if first.as_mut().poll(cx).is_ready() {
                Poll::Ready(())
            } else {
                second.as_mut().poll(cx)
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::AtomicU32,
        task::{Context, Wake},
    };
    #[derive(Default)]
    struct Guest(AtomicU32);
    impl Wake for Guest {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn completion_observers_run_once_and_can_register_after_retirement() {
        let event = BlitCompletion::default();
        let recorded = Arc::new(AtomicU32::new(0));
        let copy = event.clone();
        let first = recorded.clone();
        event.on_complete(move || {
            assert!(copy.is_complete());
            let second = first.clone();
            first.fetch_add(1, Ordering::Relaxed);
            copy.on_complete(move || {
                second.fetch_add(2, Ordering::Relaxed);
            });
        });
        assert_eq!(recorded.load(Ordering::Relaxed), 0);
        event.complete();
        event.complete();
        assert_eq!(recorded.load(Ordering::Relaxed), 3);
    }
    #[test]
    fn a_visibility_wake_cancels_the_wait_without_retiring_the_gpu_receipt() {
        let (gpu, hidden) = (BlitCompletion::default(), BlitCompletion::default());
        let guest = Arc::new(Guest::default());
        let w = Waker::from(guest.clone());
        let mut cx = Context::from_waker(&w);
        {
            let mut wait = pin!(gpu.wait_or(&hidden));
            assert!(wait.as_mut().poll(&mut cx).is_pending());
            hidden.complete();
            assert!(wait.as_mut().poll(&mut cx).is_ready());
        }
        assert!(!gpu.is_complete());
        gpu.complete();
        assert_eq!(guest.0.load(Ordering::Acquire), 1);
    }

    #[test]
    fn shared_marker_wakes_only_live_waiters_after_repeated_cancellation() {
        let receipt = BlitCompletion::default();
        let guest = Arc::new(Guest::default());
        let waker = Waker::from(guest.clone());
        let mut cx = Context::from_waker(&waker);
        let mut live = Vec::new();
        for i in 0..2048 {
            let mut wait = Box::pin(receipt.wait());
            assert!(wait.as_mut().poll(&mut cx).is_pending());
            if i % 2 == 0 {
                live.push(wait);
            }
        }
        receipt.complete();
        assert_eq!(guest.0.load(Ordering::Relaxed), 1024);
        for mut wait in live {
            assert!(wait.as_mut().poll(&mut cx).is_ready());
        }
    }
}
