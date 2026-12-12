use super::{Arc, Core, Event, FenceError, Key, Mutex, Result, Timeline, Watch};
use crate::graphics::BlitCompletion;
use std::sync::Weak;

type Pending = Arc<Mutex<Option<Selection>>>;

/// Unlike an event subscription, abandoning a parked call unregisters every
/// outstanding threshold. The original timelines survive public handle release.
pub(crate) struct MultipleWait {
    pending: Pending,
    done: BlitCompletion,
    sources: Vec<Timeline>,
}

impl MultipleWait {
    pub(crate) async fn wait(&self) -> Result<()> {
        self.sources[0]
            .0
            .loss
            .while_live(self.done.wait())
            .await
            .map_err(|_| FenceError::REMOVED)
    }
}

impl Drop for MultipleWait {
    fn drop(&mut self) {
        let pending = self.pending.lock().unwrap().take();
        if let Some(selection) = pending {
            selection.release(false);
        }
    }
}

struct Selection {
    remaining: usize,
    subscriptions: Vec<(Weak<Core>, Key)>,
    event: Event,
}

impl Selection {
    fn release(self, fire: bool) {
        for (owner, key) in self.subscriptions {
            if let Some(fence) = owner.upgrade() {
                let retired = fence.state.lock().unwrap().watchers.remove(&key);
                drop(retired);
            }
        }
        if fire {
            (self.event)();
        }
    }
}

impl Timeline {
    pub(crate) fn subscribe_many<'a>(
        thresholds: impl ExactSizeIterator<Item = (&'a Self, u64)>,
        any: bool,
        event: Event,
    ) -> Result<()> {
        Self::register_many(thresholds, any, event).map(drop)
    }

    pub(crate) fn wait_many<'a>(
        thresholds: impl ExactSizeIterator<Item = (&'a Self, u64)>,
        any: bool,
    ) -> Result<MultipleWait> {
        let done = BlitCompletion::default();
        let event = done.clone();
        let mut sources = Vec::new();
        sources
            .try_reserve_exact(thresholds.len())
            .map_err(|_| FenceError::OUT_OF_MEMORY)?;
        let pending = Self::register_many(
            thresholds.inspect(|(timeline, _)| sources.push((*timeline).clone())),
            any,
            Arc::new(move || event.complete()),
        )?;
        Ok(MultipleWait {
            pending,
            done,
            sources,
        })
    }

    fn register_many<'a>(
        thresholds: impl ExactSizeIterator<Item = (&'a Self, u64)>,
        any: bool,
        event: Event,
    ) -> Result<Pending> {
        if thresholds.len() == 0 {
            return Err(FenceError::INVALID);
        }
        let mut subscriptions = Vec::new();
        subscriptions
            .try_reserve_exact(thresholds.len())
            .map_err(|_| FenceError::OUT_OF_MEMORY)?;
        let pending = Arc::new(Mutex::new(None::<Selection>));
        let gate = pending.clone();
        let notify: Event = Arc::new(move || {
            let mut slot = gate.lock().unwrap();
            let Some(selection) = slot.as_mut() else {
                return;
            };
            selection.remaining -= 1;
            if selection.remaining == 0 {
                let complete = slot.take().unwrap();
                drop(slot);
                complete.release(true);
            }
        });

        // Hold publication across registration. Completion detaches watches under
        // the fence lock and only then calls notify, so there is no inverted lock.
        let mut slot = pending.lock().unwrap();
        let mut selection = Selection {
            remaining: if any { 1 } else { thresholds.len() },
            subscriptions,
            event,
        };
        let result = (|| {
            for (fence, value) in thresholds {
                let mut state = fence.0.state.lock().unwrap();
                fence.check()?;
                if state.value >= value {
                    selection.remaining -= 1;
                    if selection.remaining == 0 {
                        break;
                    }
                } else {
                    let key = state.register(value, Watch::Guest(notify.clone()))?;
                    selection
                        .subscriptions
                        .push((Arc::downgrade(&fence.0), key));
                }
            }
            Ok(())
        })();
        if result.is_err() || selection.remaining == 0 {
            drop(slot);
            selection.release(result.is_ok());
        } else {
            *slot = Some(selection);
            drop(slot);
        }
        result.map(|_| pending)
    }
}

#[test]
fn first_completion_unsubscribes_other_thresholds_before_delivery() {
    let loss = super::DeviceLoss::default();
    let first = Timeline::new(0, 0, loss.clone(), 1).unwrap();
    let second = Timeline::new(0, 0, loss, 1).unwrap();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = count.clone();
    let other = second.clone();
    Timeline::subscribe_many(
        [(&first, 1), (&second, 2)].into_iter(),
        true,
        Arc::new(move || {
            assert!(other.0.state.lock().unwrap().watchers.is_empty());
            observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }),
    )
    .unwrap();
    first.signal(1).unwrap();
    second.signal(2).unwrap();
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn abandoning_a_multi_wait_unlinks_all_watches() {
    let fence = Timeline::new(0, 0, super::DeviceLoss::default(), 1).unwrap();
    let wait = Timeline::wait_many([(&fence, 3), (&fence, 8)].into_iter(), false).unwrap();
    assert_eq!(fence.0.state.lock().unwrap().watchers.len(), 2);
    fence.signal(3).unwrap();
    drop(wait);
    assert!(fence.0.state.lock().unwrap().watchers.is_empty());
}
