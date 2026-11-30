use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

static NEXT_BUFFER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
struct Identity {
    id: u64,
    size: u32,
    allocated_size: u32,
}

/// One immutable allocation identity. Renaming creates another buffer.
#[derive(Clone, Debug)]
pub struct Buffer(Arc<Identity>);

impl Buffer {
    pub(super) fn new(size: u32, allocated_size: u32) -> Self {
        Self(Arc::new(Identity {
            id: NEXT_BUFFER.fetch_add(1, Ordering::Relaxed),
            size,
            allocated_size,
        }))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn size(&self) -> u32 {
        self.0.size
    }

    pub fn allocated_size(&self) -> u32 {
        self.0.allocated_size
    }

    pub fn weak(&self) -> WeakBuffer {
        WeakBuffer(Arc::downgrade(&self.0))
    }
}

impl PartialEq for Buffer {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Buffer {}

#[derive(Clone, Debug)]
pub struct WeakBuffer(Weak<Identity>);

impl WeakBuffer {
    pub fn is_live(&self) -> bool {
        self.0.strong_count() != 0
    }
}
