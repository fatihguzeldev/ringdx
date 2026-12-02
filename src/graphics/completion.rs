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
#[derive(Debug, Default)]
struct Completion {
    retired: AtomicBool,
    waiters: OnceLock<Mutex<Vec<Weak<Waiter>>>>,
}

/// Queue retirement or an explicitly named host event. Physical display is independent.
#[derive(Clone, Debug, Default)]
pub struct BlitCompletion(Arc<Completion>);

impl BlitCompletion {
    pub(super) fn same_event(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn complete(&self) {
        if self.0.retired.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(waiters) = self.0.waiters.get() {
            let list = std::mem::take(&mut *waiters.lock().unwrap());
            for entry in list {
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
    pub async fn wait(&self) {
        let mut registration: Option<Arc<Waiter>> = None;
        poll_fn(|cx| {
            if self.is_complete() {
                return Poll::Ready(());
            }
            let mut waiters = self.0.waiters.get_or_init(Default::default).lock().unwrap();
            if self.is_complete() {
                return Poll::Ready(());
            }
            if let Some(task) = &registration {
                task.lock().unwrap().clone_from(cx.waker());
            } else {
                waiters.retain(|e| e.strong_count() != 0);
                let task = Arc::new(Mutex::new(cx.waker().clone()));
                waiters.push(Arc::downgrade(&task));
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
}
