use super::{DisplayMode, Error, adapter::Adapter};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputState {
    Available,
    Blocked,
    NeedsReset,
}

struct Client {
    adapter: Rc<Adapter>,
    id: u64,
    group: (usize, u64), // creating factory and focus window
    state: Cell<OutputState>,
}
impl Client {
    fn fullscreen(&self) -> bool {
        self.adapter.exclusive_owner.get() == Some(self.id)
    }
    fn conflicts(&self, owner: &Client) -> bool {
        self.group != owner.group
            || Rc::ptr_eq(&self.adapter, &owner.adapter) && self.id != owner.id
    }
}

#[derive(Clone, Default)]
pub(super) struct Fullscreen(Rc<RefCell<Vec<Weak<Client>>>>);

impl Fullscreen {
    pub(super) fn device(
        &self,
        adapter: Rc<Adapter>,
        factory: usize,
        focus: u64,
    ) -> Result<OutputOwner, Error> {
        let mut clients = self.0.borrow_mut();
        clients.retain(|c| c.strong_count() != 0);
        clients
            .try_reserve(1)
            .map_err(|_| Error::OutOfVideoMemory)?;
        let generation = Cell::new(adapter.mode_generation.get());
        let client = Rc::new(Client {
            adapter,
            id: super::next_id(),
            group: (factory, focus),
            state: Cell::new(OutputState::Available),
        });
        if clients
            .iter()
            .filter_map(Weak::upgrade)
            .any(|c| c.fullscreen() && client.conflicts(&c))
        {
            client.state.set(OutputState::Blocked);
        }
        clients.push(Rc::downgrade(&client));
        Ok(OutputOwner {
            client,
            session: self.clone(),
            generation,
        })
    }
    fn changed(&self) {
        let clients = self.0.borrow();
        let group = clients
            .iter()
            .filter_map(Weak::upgrade)
            .find(|c| c.fullscreen())
            .map(|c| c.group);
        for c in clients.iter().filter_map(Weak::upgrade) {
            if group.is_some_and(|g| {
                g != c.group || c.adapter.exclusive_owner.get().is_some_and(|id| id != c.id)
            }) {
                c.state.set(OutputState::Blocked);
            } else if c.state.get() == OutputState::Blocked {
                c.state.set(OutputState::NeedsReset);
            }
        }
    }
}

/// Direct3D shares the per-adapter mode and exclusive token with DirectDraw.
/// A factory may hold several outputs with the same focus window.
pub(crate) struct OutputOwner {
    client: Rc<Client>,
    session: Fullscreen,
    generation: Cell<u64>,
}
impl OutputOwner {
    pub(crate) fn state(&self) -> OutputState {
        self.client.state.get()
    }
    pub(crate) fn occluded(&self) -> bool {
        self.client
            .adapter
            .exclusive_owner
            .get()
            .is_some_and(|id| id != self.client.id)
    }
    pub(crate) fn mode_changed(&self) -> bool {
        self.generation.get() != self.client.adapter.mode_generation.get()
    }
    pub(crate) fn select(
        &self,
        mode: Option<DisplayMode>,
        allow_windowed_occlusion: bool,
    ) -> Result<(), Error> {
        let c = &self.client;
        if self.state() == OutputState::Blocked && (mode.is_some() || !allow_windowed_occlusion) {
            return Err(Error::ExclusiveAlreadySet);
        }
        if let Some(mode) = mode {
            if c.adapter.exclusive_owner.get().is_some_and(|id| id != c.id) {
                return Err(Error::ExclusiveAlreadySet);
            }
            c.adapter.apply_mode(mode)?;
            if !c.fullscreen() {
                c.adapter.exclusive_owner.set(Some(c.id));
                self.session.changed();
            }
        } else if c.fullscreen() {
            c.adapter.apply_mode(c.adapter.default_mode)?;
            self.release();
        }
        if self.state() != OutputState::Blocked {
            c.state.set(OutputState::Available);
        }
        self.generation.set(c.adapter.mode_generation.get());
        Ok(())
    }
    pub(crate) fn release(&self) {
        let c = &self.client;
        if c.fullscreen() {
            c.adapter.exclusive_owner.set(None);
            c.adapter.publish_mode(c.adapter.default_mode);
            self.session.changed();
        }
    }
}
impl Drop for OutputOwner {
    fn drop(&mut self) {
        self.release();
    }
}
