use super::{Device, Error, Result};
use crate::graphics::{LossListener, RenderError};
use std::{
    cell::{Cell, OnceCell},
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Event = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(super) struct RemovalEvents {
    next: Cell<u32>,
    registrations: OnceCell<Arc<Registrations>>,
}

#[derive(Default)]
struct Registrations(Mutex<HashMap<u32, Event>>);

impl LossListener for Registrations {
    fn lost(&self) {
        let pending = std::mem::take(&mut *self.0.lock().unwrap());
        for event in pending.into_values() {
            event();
        }
    }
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
        if events.registrations.get().is_none() {
            let registrations = Arc::new(Registrations::default());
            match loss.listen(Arc::downgrade(&registrations) as _) {
                Ok(()) | Err(RenderError::DeviceLost) => {}
                Err(error) => return Err(self.render_error(error)),
            }
            let _ = events.registrations.set(registrations);
        }
        let registrations = &events.registrations.get().unwrap().0;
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
            let removed = events.0.lock().unwrap().remove(&cookie);
            drop(removed);
        }
    }
}
