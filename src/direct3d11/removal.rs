use super::{Device, Error, Result};
use std::{
    cell::{Cell, OnceCell},
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Event = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(super) struct RemovalEvents {
    next: Cell<u32>,
    registrations: OnceCell<Arc<Mutex<HashMap<u32, Event>>>>,
}

impl Device {
    pub fn register_device_removed_event(&self, event: Event) -> Result<u32> {
        self.publish_removal_event(event, |_| Ok(()))
    }

    pub(super) fn publish_removal_event(
        &self,
        event: Event,
        publish: impl FnOnce(u32) -> Result<()>,
    ) -> Result<u32> {
        let events = &self.2.removal;
        let loss = self.dxgi_device().loss();
        let registrations = events.registrations.get_or_init(|| {
            let registrations = Arc::new(Mutex::new(HashMap::<u32, Event>::new()));
            let owner = Arc::downgrade(&registrations);
            loss.on_loss(move || {
                if let Some(owner) = owner.upgrade() {
                    let pending = std::mem::take(&mut *owner.lock().unwrap());
                    for event in pending.into_values() {
                        event();
                    }
                }
            });
            registrations
        });
        let cookie = events
            .next
            .get()
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        registrations
            .lock()
            .unwrap()
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        events.next.set(cookie);
        publish(cookie)?;

        // Loss may have raced publication. Either the drain owns this event or we signal it now.
        let mut pending = registrations.lock().unwrap();
        if loss.is_lost() {
            drop(pending);
            event();
        } else {
            pending.insert(cookie, event);
        }
        Ok(cookie)
    }

    pub fn unregister_device_removed(&self, cookie: u32) {
        if let Some(events) = self.2.removal.registrations.get() {
            let removed = events.lock().unwrap().remove(&cookie);
            drop(removed);
        }
    }
}
