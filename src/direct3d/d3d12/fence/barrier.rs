//! Command-list scoped fences are logical dependencies. Values may be
//! observed only by later commands on the same lane. External signals use
//! the queue's GPU and mapped-readback completion marker.
use super::{Error, Result, Timeline};
use crate::graphics::BlitCompletion;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

const COMMAND_LIST: u32 = 8;
const EXTERNAL: u32 = 24;

#[derive(Clone)]
pub(super) enum Mode {
    Queue,
    Scoped(Local),
    External,
}

impl Mode {
    pub(super) fn new(initial: u64, flags: u32) -> Result<Self> {
        match flags & EXTERNAL {
            0 => Ok(Self::Queue),
            COMMAND_LIST if flags & 1 == 0 => Ok(Self::Scoped(Local::new(initial))),
            EXTERNAL if flags & 1 == 0 => Ok(Self::External),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn flags(&self) -> u32 {
        match self {
            Self::Queue => 0,
            Self::Scoped(_) => COMMAND_LIST,
            Self::External => EXTERNAL,
        }
    }
}

#[derive(Clone)]
pub(in crate::direct3d::d3d12) struct Local(Rc<RefCell<State>>);

struct State {
    value: u64,
    lane: Option<u64>,
    pending: Option<BlitCompletion>,
}

impl State {
    fn busy(&self) -> bool {
        self.pending.as_ref().is_some_and(|m| !m.is_complete())
    }
}

impl Local {
    fn new(value: u64) -> Self {
        Self(Rc::new(RefCell::new(State {
            value,
            lane: None,
            pending: None,
        })))
    }

    pub(super) fn signal(&self, value: u64) -> Result<()> {
        let mut state = self.0.borrow_mut();
        if state.busy() {
            return Err(Error::INVALID_ARGUMENT);
        }
        state.value = value;
        state.lane = None;
        state.pending = None;
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::direct3d::d3d12) struct Pending {
    scoped: BTreeMap<*const RefCell<State>, (Local, u64)>,
    external: Vec<(Timeline, u64)>,
}

impl Pending {
    pub(in crate::direct3d::d3d12) fn empty(&self) -> bool {
        self.scoped.is_empty() && self.external.is_empty()
    }

    pub(in crate::direct3d::d3d12) fn publish(
        self,
        lane: u64,
        marker: Option<BlitCompletion>,
    ) -> Result<()> {
        for (local, value) in self.scoped.into_values() {
            let mut state = local.0.borrow_mut();
            state.value = value;
            state.lane = Some(lane);
            state.pending = marker.clone();
        }
        for (timeline, value) in self.external {
            timeline.signal_after(value, marker.clone())?;
        }
        Ok(())
    }

    fn local(&mut self, local: &Local, lane: u64, wait: bool) -> Result<&mut u64> {
        let entry = self.scoped.entry(Rc::as_ptr(&local.0));
        if let std::collections::btree_map::Entry::Occupied(e) = entry {
            return Ok(&mut e.into_mut().1);
        }
        let state = local.0.borrow();
        if state.lane.is_some_and(|l| l != lane) && (wait || state.busy()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(&mut entry.or_insert_with(|| (local.clone(), state.value)).1)
    }
}

pub(in crate::direct3d::d3d12) enum Operation {
    Signal(Local, u64),
    External(Timeline, u64),
    Wait(Vec<(Local, u64)>),
}

impl Operation {
    // A scoped fence can separate cache work from its dependent sync.
    // The ordered backend completes this work at the initiating barrier.
    pub(in crate::direct3d::d3d12) fn prepare(&self, b: &mut super::super::enhanced::Barrier) {
        const GLOBAL: u32 = 0x4000_0000;
        match self {
            Self::External(..) => b.after.access &= !GLOBAL,
            Self::Signal(..) if b.after.sync == 0 => b.after.sync = 1,
            Self::Wait(..) if b.before.sync == 0 => {
                b.before.sync = 1;
            }
            _ => {}
        }
    }
    pub(in crate::direct3d::d3d12) fn validate(
        &self,
        pending: &mut Pending,
        lane: u64,
    ) -> Result<()> {
        match self {
            Self::Signal(local, value) => *pending.local(local, lane, false)? = *value,
            Self::External(timeline, value) => {
                pending
                    .external
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                pending.external.push((timeline.clone(), *value));
            }
            Self::Wait(waits) => {
                for (local, value) in waits {
                    if *pending.local(local, lane, true)? < *value {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                }
            }
        }
        Ok(())
    }
}

impl super::Fence {
    pub(in crate::direct3d::d3d12) fn scoped(&self) -> bool {
        matches!(self.mode, Mode::Scoped(_))
    }
    pub(in crate::direct3d::d3d12) fn barrier_signal(&self, value: u64) -> Result<Operation> {
        match &self.mode {
            Mode::Scoped(local) => Ok(Operation::Signal(local.clone(), value)),
            Mode::External => Ok(Operation::External(self.timeline.clone(), value)),
            Mode::Queue => Err(Error::INVALID_ARGUMENT),
        }
    }
    pub(in crate::direct3d::d3d12) fn barrier_wait(&self) -> Result<Local> {
        match &self.mode {
            Mode::Scoped(local) => Ok(local.clone()),
            Mode::External => Err(Error::UNSUPPORTED),
            Mode::Queue => Err(Error::INVALID_ARGUMENT),
        }
    }
}
