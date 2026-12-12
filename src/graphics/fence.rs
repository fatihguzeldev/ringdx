//! Shared Direct3D fence values. A physical queue receipt is never a guest fence value.
mod broker;
mod multiple;
use super::{BlitCompletion, DeviceLoss, LossListener, RenderError};
pub use broker::{FenceBroker, FenceHandle, FenceToken, GENERIC_ALL};
pub(crate) use multiple::MultipleWait;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FenceError(pub u32);
type Result<T> = std::result::Result<T, FenceError>;

impl FenceError {
    const INVALID: Self = Self(0x8007_0057);
    const REMOVED: Self = Self(0x887a_0005);
    const OUT_OF_MEMORY: Self = Self(0x8007_000e);
}

type Key = (u64, u64);
type Event = Arc<dyn Fn() + Send + Sync>;

enum Watch {
    Guest(Event),
    Wait(Arc<Receipt>),
}

impl Watch {
    fn finish(self, failed: bool) {
        match self {
            Self::Guest(event) => event(),
            Self::Wait(receipt) => {
                receipt.failed.store(failed, Ordering::Release);
                receipt.ready.complete();
            }
        }
    }
}

struct State {
    value: u64,
    sequence: u64,
    watchers: BTreeMap<Key, Watch>,
}

struct Core {
    state: Mutex<State>,
    loss: DeviceLoss,
    flags: u32,
    luid: u64,
}

impl LossListener for Core {
    fn lost(&self) {
        let pending = std::mem::take(&mut self.state.lock().unwrap().watchers);
        for watch in pending.into_values() {
            watch.finish(true);
        }
    }
}

#[derive(Clone)]
pub struct Timeline(Arc<Core>);

impl Timeline {
    pub fn new(initial: u64, flags: u32, loss: DeviceLoss, luid: u64) -> Result<Self> {
        // SHARED and NON_MONITORED. Cross-adapter and protected fences are unavailable.
        if flags & !5 != 0 {
            return Err(FenceError::INVALID);
        }
        let core = Arc::new(Core {
            state: Mutex::new(State {
                value: initial,
                sequence: 0,
                watchers: BTreeMap::new(),
            }),
            flags,
            loss,
            luid,
        });
        core.loss
            .listen(Arc::downgrade(&core) as _)
            .map_err(|e| match e {
                RenderError::DeviceLost => FenceError::REMOVED,
                _ => FenceError::OUT_OF_MEMORY,
            })?;
        Ok(Self(core))
    }

    pub fn flags(&self) -> u32 {
        self.0.flags
    }

    fn check(&self) -> Result<()> {
        if self.0.loss.is_lost() {
            Err(FenceError::REMOVED)
        } else {
            Ok(())
        }
    }

    pub fn completed_value(&self) -> u64 {
        let state = self.0.state.lock().unwrap();
        if self.0.loss.is_lost() {
            u64::MAX
        } else {
            state.value
        }
    }

    pub fn signal(&self, value: u64) -> Result<()> {
        let mut state = self.0.state.lock().unwrap();
        self.check()?;
        state.value = value;
        if state
            .watchers
            .first_key_value()
            .is_none_or(|(&(threshold, _), _)| threshold > value)
        {
            return Ok(());
        }
        // Detach all eligible waits before callbacks can rewind the fence.
        let mut ready = std::mem::take(&mut state.watchers);
        if let Some(next) = value.checked_add(1) {
            state.watchers = ready.split_off(&(next, 0));
        }
        drop(state);
        for watch in ready.into_values() {
            watch.finish(false);
        }
        Ok(())
    }

    pub fn signal_after(&self, value: u64, marker: Option<BlitCompletion>) -> Result<()> {
        let Some(marker) = marker else {
            return self.signal(value);
        };
        self.check()?;
        let timeline = self.clone();
        marker.on_complete(move || {
            let _ = timeline.signal(value);
        });
        Ok(())
    }

    pub fn subscribe(&self, threshold: u64, event: Event) -> Result<()> {
        let mut state = self.0.state.lock().unwrap();
        self.check()?;
        if state.value >= threshold {
            drop(state);
            event();
        } else {
            state.register(threshold, Watch::Guest(event))?;
        }
        Ok(())
    }

    pub fn wait(&self, threshold: u64) -> Result<FenceWait> {
        let mut state = self.0.state.lock().unwrap();
        self.check()?;
        if state.value >= threshold {
            return Ok(FenceWait(None));
        }
        let receipt = Arc::new(Receipt::default());
        let key = state.register(threshold, Watch::Wait(receipt.clone()))?;
        Ok(FenceWait(Some(Pending {
            timeline: Some(self.clone()),
            key,
            receipt,
        })))
    }
}

impl State {
    fn register(&mut self, threshold: u64, watch: Watch) -> Result<Key> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(FenceError::OUT_OF_MEMORY)?;
        let key = (threshold, self.sequence);
        self.watchers.insert(key, watch);
        Ok(key)
    }
}

#[derive(Default)]
struct Receipt {
    ready: BlitCompletion,
    failed: AtomicBool,
}

/// One-shot queue dependency or parked guest call. Dropping it cancels registration.
pub struct FenceWait(Option<Pending>);
struct Pending {
    timeline: Option<Timeline>,
    key: Key,
    receipt: Arc<Receipt>,
}

impl FenceWait {
    /// Wait without borrowing the queue record. The record keeps the
    /// subscription and owns cancellation and the terminal result.
    pub(crate) fn completion(&self) -> Option<BlitCompletion> {
        self.0.as_ref().map(|p| p.receipt.ready.clone())
    }

    pub fn is_ready(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|p| p.receipt.ready.is_complete())
    }
    pub fn result(&self) -> Option<Result<()>> {
        self.is_ready().then(|| {
            if self
                .0
                .as_ref()
                .is_some_and(|p| p.receipt.failed.load(Ordering::Acquire))
            {
                Err(FenceError::REMOVED)
            } else {
                Ok(())
            }
        })
    }

    pub(crate) fn on_ready(&self, callback: impl FnOnce() + Send + 'static) {
        match &self.0 {
            Some(p) => p.receipt.ready.on_complete(callback),
            None => callback(),
        }
    }

    /// Transfer an accepted queue dependency to the fence. The callback may
    /// retain the queue, so it must not retain the receipt or its source.
    pub(crate) fn continue_with(self, resume: impl FnOnce(Result<()>) + Send + 'static) {
        let Some(mut pending) = self.0 else {
            resume(Ok(()));
            return;
        };
        let weak = Arc::downgrade(&pending.receipt);
        pending.receipt.ready.on_complete(move || {
            if let Some(receipt) = weak.upgrade() {
                resume(if receipt.failed.load(Ordering::Acquire) {
                    Err(FenceError::REMOVED)
                } else {
                    Ok(())
                });
            }
        });
        pending.timeline.take();
    }

    pub async fn wait(&self) -> Result<()> {
        if let Some(p) = &self.0 {
            p.receipt.ready.wait().await;
        }
        self.result().unwrap()
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.receipt.ready.is_complete()
            && let Some(timeline) = &self.timeline
        {
            timeline.0.state.lock().unwrap().watchers.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests;
