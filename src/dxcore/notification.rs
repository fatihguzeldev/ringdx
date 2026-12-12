use super::{Adapter, AdapterList, Cell, Rc, Result};

/// Retaining this token keeps a weak registry subscription alive. Installation
/// and activation are separate so the first callback sees its published cookie.
pub(crate) struct Notification {
    dispatch: Rc<Dispatch>,
    listener: Rc<dyn Fn()>,
}

#[derive(Default)]
struct Dispatch {
    active: Cell<bool>,
    busy: Cell<bool>,
    pending: Cell<usize>,
}

impl Dispatch {
    fn send(&self, once: bool, callback: &dyn Fn()) {
        if !self.active.get() {
            return;
        }
        if once {
            self.active.set(false);
            callback();
        } else if self.busy.replace(true) {
            self.pending.set(self.pending.get().saturating_add(1));
        } else {
            loop {
                callback();
                if !self.active.get() || self.pending.get() == 0 {
                    break;
                }
                self.pending.set(self.pending.get() - 1);
            }
            self.busy.set(false);
        }
    }
}

impl Notification {
    pub(crate) fn stale(list: AdapterList, callback: Rc<dyn Fn()>) -> Result<Self> {
        let dispatch = Rc::<Dispatch>::default();
        let send = dispatch.clone();
        let listener = list.factory().clone().observe(move || {
            if list.is_stale() {
                send.send(true, &*callback);
            }
        })?;
        Ok(Self { dispatch, listener })
    }

    pub(crate) fn removed(adapter: Adapter, callback: Rc<dyn Fn()>) -> Result<Self> {
        let dispatch = Rc::<Dispatch>::default();
        let send = dispatch.clone();
        let listener = adapter.factory().observe(move || {
            if !adapter.is_valid() {
                send.send(true, &*callback);
            }
        })?;
        Ok(Self { dispatch, listener })
    }

    pub(crate) fn budget(adapter: &Adapter, callback: Rc<dyn Fn()>) -> Result<Self> {
        let dispatch = Rc::<Dispatch>::default();
        let send = dispatch.clone();
        let observed = adapter.clone();
        let listener = adapter.dxgi_adapter().observe_budget(move || {
            send.send(false, &|| {
                // A callback can invalidate the adapter after another change queued.
                if observed.is_valid() {
                    callback();
                }
            })
        })?;
        Ok(Self { dispatch, listener })
    }

    pub(crate) fn activate(&self) {
        self.dispatch.active.set(true);
        (self.listener)();
    }
}

impl Drop for Notification {
    fn drop(&mut self) {
        self.dispatch.active.set(false);
    }
}
