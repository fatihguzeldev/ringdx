use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_BUFFER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct BufferMemory(Rc<Contents>);

#[derive(Debug)]
struct Contents {
    id: u64,
    size: u32,
    zero_on_create: bool,
    revision: Cell<u64>,
    cpu: RefCell<Option<Rc<[u8]>>>,
}

#[derive(Clone)]
pub struct WeakBufferMemory(Weak<Contents>);

impl WeakBufferMemory {
    pub fn is_live(&self) -> bool {
        self.0.strong_count() != 0
    }
}

impl BufferMemory {
    pub(crate) fn new(bytes: Rc<[u8]>) -> Self {
        Self::allocate(bytes.len() as u32, Some(bytes), false)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn device_allocation(size: u32) -> Self {
        Self::allocate(size, None, false)
    }

    pub(crate) fn zeroed(size: u32) -> Self {
        Self::allocate(size, None, true)
    }

    pub fn is_initial_zero(&self) -> bool {
        self.0.zero_on_create && self.revision() == 0
    }

    fn allocate(size: u32, cpu: Option<Rc<[u8]>>, zero_on_create: bool) -> Self {
        Self(Rc::new(Contents {
            id: NEXT_BUFFER.fetch_add(1, Ordering::Relaxed),
            size,
            zero_on_create,
            revision: Cell::new(0),
            cpu: RefCell::new(cpu),
        }))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn size(&self) -> u32 {
        self.0.size
    }

    pub fn revision(&self) -> u64 {
        self.0.revision.get()
    }

    pub fn cpu_contents(&self) -> Option<Rc<[u8]>> {
        self.0.cpu.borrow().clone()
    }

    pub fn downgrade(&self) -> WeakBufferMemory {
        WeakBufferMemory(Rc::downgrade(&self.0))
    }

    fn advance_revision(&self) -> u64 {
        let revision = self.revision().wrapping_add(1);
        self.0.revision.set(revision);
        revision
    }

    pub(crate) fn replace_cpu_contents(&self, bytes: Rc<[u8]>) {
        debug_assert_eq!(bytes.len(), self.size() as usize);
        *self.0.cpu.borrow_mut() = Some(bytes);
        self.advance_revision();
    }

    pub fn mark_gpu_write(&self) -> u64 {
        *self.0.cpu.borrow_mut() = None;
        self.advance_revision()
    }

    pub fn accept_readback(&self, revision: u64, bytes: Rc<[u8]>) -> bool {
        if revision != self.revision() || bytes.len() != self.size() as usize {
            return false;
        }
        *self.0.cpu.borrow_mut() = Some(bytes);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readback_cannot_replace_a_newer_buffer_version() {
        let memory = BufferMemory::new(Rc::from([1, 2, 3, 4]));
        let captured = memory.cpu_contents().unwrap();
        let written = memory.mark_gpu_write();
        assert!(memory.cpu_contents().is_none());
        assert!(memory.accept_readback(written, Rc::from([4, 3, 2, 1])));
        memory.replace_cpu_contents(Rc::from([5, 6, 7, 8]));
        assert!(!memory.accept_readback(written, Rc::from([4, 3, 2, 1])));
        assert_eq!(&*captured, &[1, 2, 3, 4]);
        assert_eq!(&*memory.cpu_contents().unwrap(), &[5, 6, 7, 8]);
    }
}
