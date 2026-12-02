use super::swap_chain::present::PendingPresents;
use super::{Error, Monitor, Result};
use crate::graphics::{DeviceLoss, DeviceLossReason, Renderer};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterDesc {
    pub luid: u64,
    legacy_id: Option<[u8; 16]>,
}

impl AdapterDesc {
    pub fn new(luid: u64) -> Self {
        Self {
            luid,
            legacy_id: None,
        }
    }

    pub fn with_legacy_id(mut self, guid: [u8; 16]) -> Self {
        self.legacy_id = Some(guid);
        self
    }

    pub fn legacy_id(&self) -> Option<[u8; 16]> {
        self.legacy_id
    }
}

struct FactoryState {
    adapters: Vec<AdapterDesc>,
    associated_window: Cell<(u64, bool)>,
    monitors: RefCell<HashMap<(usize, u64), Weak<Monitor>>>,
}

#[derive(Clone)]
pub struct Factory(Rc<FactoryState>);

impl Factory {
    pub fn new(adapters: Vec<AdapterDesc>) -> Result<Self> {
        for (i, adapter) in adapters.iter().enumerate() {
            if adapters[..i].iter().any(|earlier| {
                earlier.luid == adapter.luid
                    || adapter.legacy_id.is_some() && earlier.legacy_id == adapter.legacy_id
            }) {
                return Err(Error::INVALID_CALL);
            }
        }
        Ok(Self(Rc::new(FactoryState {
            adapters,
            associated_window: Cell::new((0, false)),
            monitors: RefCell::default(),
        })))
    }

    pub fn enum_adapter(&self, index: u32) -> Result<Adapter> {
        let index = index as usize;
        if self.0.adapters.get(index).is_none() {
            return Err(Error::NOT_FOUND);
        }
        Ok(Adapter {
            factory: self.clone(),
            index,
        })
    }

    pub(crate) fn adapter_with_luid(&self, luid: u64) -> Result<Adapter> {
        let index = self
            .0
            .adapters
            .iter()
            .position(|adapter| adapter.luid == luid)
            .ok_or(Error::NOT_FOUND)?;
        Ok(Adapter {
            factory: self.clone(),
            index,
        })
    }

    pub(crate) fn associate_window(&self, window: u64, monitored: bool) {
        self.0.associated_window.set((window, monitored));
    }

    pub(crate) fn associated_window(&self) -> (u64, bool) {
        self.0.associated_window.get()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::<FactoryState>::downgrade(&self.0)
    }
}

#[derive(Clone)]
pub struct Adapter {
    factory: Factory,
    index: usize,
}

impl Adapter {
    pub fn desc(&self) -> &AdapterDesc {
        &self.factory.0.adapters[self.index]
    }

    pub fn parent(&self) -> &Factory {
        &self.factory
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.index == other.index && self.factory.same_object(&other.factory)
    }

    pub(crate) fn monitor(&self, handle: u64) -> Rc<Monitor> {
        let mut known = self.factory.0.monitors.borrow_mut();
        let key = (self.index, handle);
        if let Some(monitor) = known.get(&key).and_then(Weak::upgrade) {
            return monitor;
        }
        known.retain(|_, owner| owner.strong_count() != 0);
        let monitor = Rc::new(Monitor {
            adapter: self.clone(),
            handle,
        });
        known.insert(key, Rc::downgrade(&monitor));
        monitor
    }

    pub(crate) fn native_owner(&self) -> (usize, std::rc::Weak<dyn std::any::Any>) {
        (self.index, self.factory.weak_native())
    }
}

struct DeviceState {
    adapter: Adapter,
    has_backend: bool,
    loss: DeviceLoss,
    presents: RefCell<PendingPresents>,
}

#[derive(Clone)]
pub struct Device(Rc<DeviceState>);

impl Device {
    pub fn new(adapter: Adapter, renderer: &impl Renderer) -> Self {
        let backend = renderer.device_loss();
        Self(Rc::new(DeviceState {
            adapter,
            has_backend: backend.is_some(),
            loss: backend.unwrap_or_default(),
            presents: RefCell::default(),
        }))
    }

    pub fn adapter(&self) -> &Adapter {
        &self.0.adapter
    }

    pub fn same_device(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn check_live(&self) -> Result<()> {
        if self.0.loss.is_lost() {
            self.presents().clear();
            Err(Error::DEVICE_REMOVED)
        } else {
            Ok(())
        }
    }

    pub fn removal_reason(&self) -> Result<()> {
        self.check_live().map_err(|error| {
            if self.0.loss.reason() == Some(DeviceLossReason::DriverInternal) {
                Error::DRIVER_INTERNAL_ERROR
            } else {
                error
            }
        })
    }

    pub(crate) fn check_renderer(&self, renderer: &impl Renderer) -> Result<()> {
        self.check_backend(renderer.device_loss().as_ref())
    }

    pub(crate) fn backend(&self) -> Option<&DeviceLoss> {
        self.0.has_backend.then_some(&self.0.loss)
    }

    pub(crate) fn check_backend(&self, backend: Option<&DeviceLoss>) -> Result<()> {
        self.check_live()?;
        match (self.0.has_backend, backend) {
            (true, Some(other)) if self.0.loss.same_device(other) => Ok(()),
            (false, None) => Ok(()),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn presents(&self) -> std::cell::RefMut<'_, PendingPresents> {
        self.0.presents.borrow_mut()
    }

    pub(super) fn loss(&self) -> &DeviceLoss {
        &self.0.loss
    }

    pub(crate) fn render_error(&self, error: crate::graphics::RenderError) -> Error {
        let error = Error::from(error);
        if error == Error::DEVICE_REMOVED {
            self.0.loss.report();
            self.presents().clear();
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        dxgi::{AdapterDesc, Device, Error, Factory},
        graphics::{Clear, DeviceLoss, Draw, RenderError, Renderer},
    };

    #[derive(Default)]
    struct Cpu(Option<DeviceLoss>);
    impl Renderer for Cpu {
        fn device_loss(&self) -> Option<DeviceLoss> {
            self.0.clone()
        }
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            panic!("unexpected draw")
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            panic!("unexpected clear")
        }
    }

    #[test]
    fn adapters_keep_factory_and_device_identity() {
        let guid = [0x17; 16];
        let desc = AdapterDesc::new(14).with_legacy_id(guid);
        let factory = Factory::new(vec![desc, AdapterDesc::new(20)]).unwrap();
        let first = factory.enum_adapter(0).unwrap();
        assert!(first.parent().same_object(&factory));
        assert!(first.same_object(&factory.enum_adapter(0).unwrap()));
        assert!(!first.same_object(&factory.enum_adapter(1).unwrap()));
        assert_eq!(first.desc().luid, 14);
        assert_eq!(first.desc().legacy_id(), Some(guid));
        assert!(matches!(factory.enum_adapter(2), Err(Error::NOT_FOUND)));

        let device = Device::new(first.clone(), &Cpu::default());
        assert!(device.same_device(&device.clone()));
        assert!(device.adapter().same_object(&first));
        assert!(!device.same_device(&Device::new(first, &Cpu::default())));
        let second_factory = Factory::new(vec![desc]).unwrap();
        assert_eq!(second_factory.enum_adapter(0).unwrap().desc(), &desc);
        assert!(!second_factory.same_object(&factory));
    }

    #[test]
    fn device_has_one_backend_identity_and_observes_its_loss() {
        let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
        let backend = DeviceLoss::default();
        let renderer = Cpu(Some(backend.clone()));
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        assert_eq!(device.check_renderer(&renderer), Ok(()));
        assert_eq!(
            device.check_renderer(&Cpu(Some(DeviceLoss::default()))),
            Err(Error::INVALID_CALL)
        );
        backend.report();
        assert_eq!(device.check_live(), Err(Error::DEVICE_REMOVED));
    }

    #[test]
    fn factory_rejects_ambiguous_adapter_inventory() {
        let guid = [8; 16];
        let desc = AdapterDesc::new(1).with_legacy_id(guid);
        assert!(matches!(
            Factory::new(vec![desc, desc]),
            Err(Error::INVALID_CALL)
        ));
        assert!(matches!(
            Factory::new(vec![desc, AdapterDesc::new(2).with_legacy_id(guid)]),
            Err(Error::INVALID_CALL)
        ));
    }
}
