use super::{DeviceLoss, FenceError, Result, Timeline};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct FenceToken(pub u64);

const ACCESS_DENIED: FenceError = FenceError(0x8007_0005);
const INVALID_HANDLE: FenceError = FenceError(0x8007_0006);
pub const GENERIC_ALL: u32 = 0x1000_0000;

struct Entry {
    process: u64,
    fence: Timeline,
}

/// One emulated device group. Host handles from another broker never resolve here.
#[derive(Clone, Default)]
pub struct FenceBroker(Rc<RefCell<HashMap<FenceToken, Entry>>>);

pub struct FenceHandle {
    broker: FenceBroker,
    token: FenceToken,
}

impl FenceHandle {
    pub fn token(&self) -> FenceToken {
        self.token
    }
}

impl Drop for FenceHandle {
    fn drop(&mut self) {
        let closed = self.broker.0.borrow_mut().remove(&self.token);
        drop(closed);
    }
}

impl FenceBroker {
    pub fn export(&self, fence: &Timeline, process: u64, access: u32) -> Result<FenceHandle> {
        fence.check()?;
        if fence.flags() & 1 == 0 || access != GENERIC_ALL {
            return Err(FenceError::INVALID);
        }
        let mut entries = self.0.borrow_mut();
        entries
            .try_reserve(1)
            .map_err(|_| FenceError::OUT_OF_MEMORY)?;
        let id = crate::graphics::next_object_id()
            .filter(|id| *id <= u32::MAX.into())
            .ok_or(FenceError::OUT_OF_MEMORY)?;
        let token = FenceToken(id);
        entries.insert(
            token,
            Entry {
                process,
                fence: fence.clone(),
            },
        );
        Ok(FenceHandle {
            broker: self.clone(),
            token,
        })
    }

    pub fn open(
        &self,
        token: FenceToken,
        process: u64,
        access: u32,
        loss: DeviceLoss,
        luid: u64,
    ) -> Result<Timeline> {
        let entries = self.0.borrow();
        let entry = entries.get(&token).ok_or(INVALID_HANDLE)?;
        if entry.process != process
            || access != GENERIC_ALL
            || entry.fence.0.luid != luid
            || !entry.fence.0.loss.same_device(&loss)
        {
            return Err(ACCESS_DENIED);
        }
        entry.fence.check()?;
        Ok(entry.fence.clone())
    }
}

#[test]
fn capabilities_keep_values_alive_but_do_not_cross_process_adapter_or_generation() {
    let broker = FenceBroker::default();
    let loss = DeviceLoss::default();
    let private = Timeline::new(0, 0, loss.clone(), 7).unwrap();
    assert!(broker.export(&private, 2, GENERIC_ALL).is_err());
    let shared = Timeline::new(13, 1, loss.clone(), 7).unwrap();
    assert!(broker.export(&shared, 2, 0).is_err());
    let handle = broker.export(&shared, 2, GENERIC_ALL).unwrap();
    let token = handle.token();
    drop(shared);
    let open = |p, rights, generation, adapter| broker.open(token, p, rights, generation, adapter);
    for result in [
        open(3, GENERIC_ALL, loss.clone(), 7),
        open(2, 0, loss.clone(), 7),
        open(2, GENERIC_ALL, DeviceLoss::default(), 7),
        open(2, GENERIC_ALL, loss.clone(), 8),
    ] {
        assert!(matches!(result, Err(ACCESS_DENIED)));
    }
    let imported = open(2, GENERIC_ALL, loss.clone(), 7).unwrap();
    drop(handle);
    assert!(matches!(open(2, GENERIC_ALL, loss, 7), Err(INVALID_HANDLE)));
    assert_eq!(imported.completed_value(), 13);
    imported.signal(42).unwrap();
}
