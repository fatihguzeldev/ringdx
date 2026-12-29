mod budget;
use super::ImageError;
pub(crate) use budget::{AdapterBudget, ResidencyBatch};
pub use budget::{AllocationCharge, VideoMemoryInfo};
use std::{
    cell::RefCell,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

/// Logical video memory on a single adapter. Aliases and queued uses share a reservation.
#[derive(Clone, Debug)]
pub struct VideoMemory(Arc<Pool>);

#[derive(Debug)]
struct Pool {
    total: u64,
    used: AtomicU64,
}

#[derive(Clone, Debug)]
pub struct VideoReservation(Arc<Charge>);

/// Optional instrumentation on managed video memory. One shared charge
/// accounts for all queued uses of the same physical image.
pub(crate) trait ManagedObserver: Send + Sync + std::fmt::Debug {
    fn reserve(&self, bytes: u64);
    fn release(&self, bytes: u64);
    #[cfg(any(test, target_arch = "wasm32"))]
    fn uploaded(&self, bytes: u64);
}

#[derive(Debug)]
pub(super) struct Charge {
    observer: Option<Weak<dyn ManagedObserver>>,
    pool: VideoMemory,
    bytes: u64,
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.pool.0.used.fetch_sub(self.bytes, Ordering::Relaxed);
        if let Some(observer) = self.observer.as_ref().and_then(Weak::upgrade) {
            observer.release(self.bytes);
        }
    }
}
impl VideoMemory {
    pub fn new(total: u64) -> Self {
        Self(Arc::new(Pool {
            total,
            used: AtomicU64::new(0),
        }))
    }
    pub fn available(&self) -> (u64, u64) {
        (
            self.0.total,
            self.0.total - self.0.used.load(Ordering::Relaxed),
        )
    }
    pub(crate) fn reserve(&self, bytes: u64) -> Result<VideoReservation, ImageError> {
        self.reserve_tracked(bytes, None)
    }
    fn reserve_tracked(
        &self,
        bytes: u64,
        observer: Option<&Weak<dyn ManagedObserver>>,
    ) -> Result<VideoReservation, ImageError> {
        self.0
            .used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|v| *v <= self.0.total)
            })
            .map_err(|_| ImageError::OutOfMemory)?;
        if let Some(listener) = observer.and_then(Weak::upgrade) {
            listener.reserve(bytes);
        }
        Ok(VideoReservation(Arc::new(Charge {
            observer: observer.cloned(),
            pool: self.clone(),
            bytes,
        })))
    }
}

pub(super) enum ImageBudget {
    Video(VideoReservation),
    Managed {
        pool: VideoMemory,
        bytes: u64,
        resident: RefCell<Weak<Charge>>,
        observer: std::cell::OnceCell<Weak<dyn ManagedObserver>>,
        priority: std::cell::OnceCell<std::rc::Rc<std::cell::Cell<u32>>>,
    },
}
impl ImageBudget {
    pub(super) fn new(pool: &VideoMemory, bytes: u64, managed: bool) -> Result<Self, ImageError> {
        if managed {
            Ok(Self::Managed {
                pool: pool.clone(),
                bytes,
                resident: RefCell::default(),
                observer: Default::default(),
                priority: Default::default(),
            })
        } else {
            Ok(Self::Video(pool.reserve(bytes)?))
        }
    }
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(super) fn deficit(&self) -> Option<u64> {
        let Self::Managed { pool, bytes, .. } = self else {
            return None;
        };
        bytes
            .checked_sub(pool.available().1)
            .filter(|needed| *needed != 0)
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(super) fn reclaimable(&self, candidate: &Self) -> Option<(u32, u64)> {
        let Self::Managed { pool, .. } = self else {
            return None;
        };
        let Self::Managed {
            pool: other,
            bytes,
            resident,
            priority,
            ..
        } = candidate
        else {
            return None;
        };
        // One cache entry must own the entire charge. A submitted generation
        // or a second view retaining it cannot free this memory yet.
        (Arc::ptr_eq(&pool.0, &other.0) && resident.borrow().strong_count() == 1)
            .then(|| (priority.get().map_or(0, |value| value.get()), *bytes))
    }

    pub(super) fn reserve(&self) -> Result<VideoReservation, ImageError> {
        match self {
            Self::Video(r) => Ok(r.clone()),
            Self::Managed {
                pool,
                bytes,
                resident,
                observer,
                ..
            } => {
                if let Some(charge) = resident.borrow().upgrade() {
                    return Ok(VideoReservation(charge));
                }
                let r = pool.reserve_tracked(*bytes, observer.get())?;
                *resident.borrow_mut() = Arc::downgrade(&r.0);
                Ok(r)
            }
        }
    }
}

/// Some explicit resources and all of their physical views retain the same
/// charge. Ordinary single-owner allocations need no extra indirection.
#[derive(Debug)]
pub(crate) enum BackingCharge {
    Dedicated {
        _charge: AllocationCharge,
    },
    Shared {
        _lease: std::rc::Rc<AllocationCharge>,
    },
}
