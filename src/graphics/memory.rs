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

#[derive(Debug)]
pub(super) struct Charge {
    pool: VideoMemory,
    bytes: u64,
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.pool.0.used.fetch_sub(self.bytes, Ordering::Relaxed);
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
        self.0
            .used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|v| *v <= self.0.total)
            })
            .map_err(|_| ImageError::OutOfMemory)?;
        Ok(VideoReservation(Arc::new(Charge {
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
    },
}
impl ImageBudget {
    pub(super) fn new(pool: &VideoMemory, bytes: u64, managed: bool) -> Result<Self, ImageError> {
        if managed {
            Ok(Self::Managed {
                pool: pool.clone(),
                bytes,
                resident: RefCell::default(),
            })
        } else {
            Ok(Self::Video(pool.reserve(bytes)?))
        }
    }
    pub(super) fn reserve(&self) -> Result<VideoReservation, ImageError> {
        match self {
            Self::Video(r) => Ok(r.clone()),
            Self::Managed {
                pool,
                bytes,
                resident,
            } => {
                if let Some(charge) = resident.borrow().upgrade() {
                    return Ok(VideoReservation(charge));
                }
                let r = pool.reserve(*bytes)?;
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
