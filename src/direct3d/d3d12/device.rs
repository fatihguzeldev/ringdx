use super::{Error, Result};
use crate::{dxgi, graphics::Renderer};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

type Key = (u64, u64);
type Registry = RefCell<HashMap<Key, Weak<State>>>;

/// One host graphics worker serializes creation for all its guest processes.
#[derive(Clone, Default)]
pub struct Devices(Rc<Registry>);

struct State {
    registry: Weak<Registry>,
    process: u64,
    device: dxgi::Device,
    buffer_limit: u64,
}

#[derive(Clone)]
pub struct Device(Rc<State>);

impl Drop for State {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            registry
                .borrow_mut()
                .remove(&(self.process, self.device.adapter().desc().luid));
        }
    }
}

impl Devices {
    /// Bind an initialized renderer. This does not advertise any unqualified feature level.
    pub fn create(
        &self,
        process: u64,
        adapter: dxgi::Adapter,
        renderer: &impl Renderer,
    ) -> Result<Device> {
        let key = (process, adapter.desc().luid);
        // Renderer methods can reenter the host. Finish them before singleton publication.
        let buffer_limit = renderer.device_limits().buffer_bytes;
        let device = dxgi::Device::new(adapter, renderer);
        let mut entries = self.0.borrow_mut();
        if let Some(existing) = entries.get(&key).and_then(Weak::upgrade) {
            drop(entries);
            existing.device.check_backend(device.backend())?;
            return Ok(Device(existing));
        }
        device.check_live()?;
        entries.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let state = Rc::new(State {
            registry: Rc::downgrade(&self.0),
            process,
            device,
            buffer_limit,
        });
        entries.insert(key, Rc::downgrade(&state));
        Ok(Device(state))
    }
}

impl Device {
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn process(&self) -> u64 {
        self.0.process
    }
    pub fn dxgi_device(&self) -> &dxgi::Device {
        &self.0.device
    }
    pub fn check_live(&self) -> Result<()> {
        self.0.device.check_live().map_err(Into::into)
    }
    pub fn removal_reason(&self) -> Result<()> {
        self.0.device.removal_reason().map_err(Into::into)
    }
    pub fn buffer_limit(&self) -> u64 {
        self.0.buffer_limit
    }
    pub fn node_count(&self) -> u32 {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{Clear, DeviceLoss, Draw, RenderError};
    #[derive(Default)]
    struct Gpu(DeviceLoss);
    impl Renderer for Gpu {
        fn device_loss(&self) -> Option<DeviceLoss> {
            Some(self.0.clone())
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    #[test]
    fn device_identity_outlives_factories_but_not_last_release() {
        let devices = Devices::default();
        let adapter = || {
            dxgi::Factory::new(vec![dxgi::AdapterDesc::new(7)])
                .unwrap()
                .enum_adapter(0)
                .unwrap()
        };
        let gpu = Gpu::default();
        let first = devices.create(11, adapter(), &gpu).unwrap();
        let alias = devices.create(11, adapter(), &gpu).unwrap();
        assert!(alias.same_object(&first));
        assert!(
            !devices
                .create(12, adapter(), &gpu)
                .unwrap()
                .same_object(&first)
        );
        let next = Gpu::default();
        assert!(matches!(
            devices.create(11, adapter(), &next),
            Err(Error::INVALID_CALL)
        ));
        gpu.0.report();
        drop(first);
        assert!(matches!(
            devices.create(11, adapter(), &next),
            Err(Error::DEVICE_REMOVED)
        ));
        drop(alias);
        assert!(devices.0.borrow().is_empty());
        devices.create(11, adapter(), &next).unwrap();
    }
}
