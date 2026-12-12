use super::{Adapter, AdapterRegistry, Error, Factory, HashMap, Rc, RefCell, Result, Weak};
use std::sync::atomic::{AtomicU32, Ordering};

pub(crate) type Listener = Rc<dyn Fn()>;

#[derive(Default)]
pub(super) struct Changes(RefCell<Vec<Weak<dyn Fn()>>>);

impl Changes {
    pub(super) fn listen(&self, callback: impl Fn() + 'static) -> Result<Listener> {
        let listener: Listener = Rc::new(callback);
        let mut listeners = self.0.borrow_mut();
        if listeners.len() == listeners.capacity() {
            listeners.retain(|token| token.strong_count() != 0);
        }
        listeners.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        listeners.push(Rc::downgrade(&listener));
        Ok(listener)
    }

    pub(super) fn notify(&self) {
        // Snapshot weak tokens so an earlier callback can still cancel a later one.
        let listeners = self.0.borrow().clone();
        for listener in listeners {
            if let Some(callback) = listener.upgrade() {
                callback();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Subscriptions(RefCell<HashMap<u32, (Option<usize>, Listener)>>);

impl Subscriptions {
    fn retain(&self, owner: Option<usize>, token: Listener) -> Result<u32> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let cookie = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut registrations = self.0.borrow_mut();
        registrations
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        registrations.insert(cookie, (owner, token));
        Ok(cookie)
    }
    fn cancel(&self, owner: Option<usize>, cookie: u32) -> Result<()> {
        let mut registrations = self.0.borrow_mut();
        if registrations
            .get(&cookie)
            .is_none_or(|(target, _)| *target != owner)
        {
            return Err(Error::INVALID_CALL);
        }
        let token = registrations.remove(&cookie);
        drop(registrations);
        drop(token);
        Ok(())
    }
}

impl Factory {
    pub fn register_adapters_changed(&self, signal: impl Fn() + 'static) -> Result<u32> {
        let token = if let Some(registry) = &self.0.registry {
            registry.observe_adapters(signal)?
        } else {
            Rc::new(signal)
        };
        self.0.subscriptions.retain(None, token)
    }

    pub fn unregister_adapters_changed(&self, cookie: u32) -> Result<()> {
        self.0.subscriptions.cancel(None, cookie)
    }
}

impl Adapter {
    pub fn register_budget_change(&self, signal: impl Fn() + 'static) -> Result<u32> {
        let token = self.observe_budget(signal)?;
        self.factory.0.subscriptions.retain(Some(self.index), token)
    }
    pub fn unregister_budget_change(&self, cookie: u32) -> Result<()> {
        self.factory
            .0
            .subscriptions
            .cancel(Some(self.index), cookie)
    }

    pub(crate) fn observe_budget(&self, signal: impl Fn() + 'static) -> Result<Listener> {
        self.check_live()?;
        let identity = Rc::downgrade(self.live());
        self.live().budget_changes.listen(move || {
            if identity
                .upgrade()
                .is_some_and(|adapter| !adapter.removed.get())
            {
                signal();
            }
        })
    }
}

impl AdapterRegistry {
    pub(crate) fn observe_adapters(&self, signal: impl Fn() + 'static) -> Result<Listener> {
        self.0.changes.listen(signal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::{AdapterDesc, AdapterSnapshot};
    use std::cell::Cell;

    #[test]
    fn publications_are_visible_before_dispatch_and_unregister_cancels_pending_events() {
        let entry = |luid| AdapterSnapshot::new(AdapterDesc::new(luid), vec![]);
        let registry = AdapterRegistry::new(vec![entry(1)]).unwrap();
        let factory = registry.create_factory();
        let other = registry.create_factory();
        let next = Rc::new(Cell::new(0));
        let first = factory
            .register_adapters_changed({
                let factory = factory.clone();
                let next = next.clone();
                move || {
                    assert!(!factory.is_current());
                    assert_eq!(
                        factory
                            .at_current_snapshot()
                            .enum_adapter(1)
                            .unwrap()
                            .desc()
                            .luid,
                        2
                    );
                    factory.unregister_adapters_changed(next.get()).unwrap();
                }
            })
            .unwrap();
        next.set(
            factory
                .register_adapters_changed(|| panic!("cancelled"))
                .unwrap(),
        );
        assert_eq!(
            other.unregister_adapters_changed(first),
            Err(Error::INVALID_CALL)
        );
        let adapter = factory.enum_adapter(0).unwrap();
        let signals = Rc::new(Cell::new(0));
        let cookie = adapter
            .register_budget_change({
                let signals = signals.clone();
                move || signals.set(signals.get() + 1)
            })
            .unwrap();
        registry.publish(vec![entry(1), entry(2)]).unwrap();
        factory.unregister_adapters_changed(first).unwrap();
        assert_eq!(
            factory.unregister_adapters_changed(first),
            Err(Error::INVALID_CALL)
        );
        let updated = registry.create_factory().enum_adapter(0).unwrap();
        updated.set_video_memory_reservation(1, 0, 0, 10).unwrap();
        updated.set_memory_budget(1024).unwrap();
        updated.set_memory_budget(1024).unwrap();
        assert_eq!(signals.get(), 1);
        adapter.unregister_budget_change(cookie).unwrap();
        updated.set_memory_budget(2048).unwrap();
        assert_eq!(signals.get(), 1);
    }
}
