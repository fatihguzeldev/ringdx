use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Debug, Default)]
struct Counts {
    samples: AtomicU64,
    pending: AtomicU64,
    failed: AtomicBool,
}

/// One issue generation. Stale engine completions keep their own token.
#[derive(Clone, Debug, Default)]
pub struct Occlusion(Arc<Counts>);

impl Occlusion {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn samples(&self) -> Option<u64> {
        if self.0.pending.load(Ordering::Acquire) == 0 && !self.failed() {
            Some(self.0.samples.load(Ordering::Acquire))
        } else {
            None
        }
    }

    pub fn failed(&self) -> bool {
        self.0.failed.load(Ordering::Acquire)
    }

    pub(super) fn record_sample(&self) {
        self.0.pending.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn complete_sample(&self, samples: Option<u64>) {
        match samples {
            Some(samples) => {
                let _ =
                    self.0
                        .samples
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |previous| {
                            Some(previous.saturating_add(samples))
                        });
            }
            None => self.0.failed.store(true, Ordering::Relaxed),
        }
        self.0.pending.fetch_sub(1, Ordering::AcqRel);
    }
}
