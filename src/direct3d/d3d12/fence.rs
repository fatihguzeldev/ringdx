use super::{Device, Error, Result};
use crate::graphics::fence::{
    FenceBroker, FenceError, FenceHandle, FenceToken, FenceWait, GENERIC_ALL, Timeline,
};
use std::sync::Arc;

impl From<FenceError> for Error {
    fn from(e: FenceError) -> Self {
        Self(e.0)
    }
}

#[derive(Clone)]
pub struct Fence {
    device: Device,
    pub(super) timeline: Timeline,
}

impl Device {
    pub fn create_fence(&self, initial: u64, flags: u32) -> Result<Fence> {
        self.check_live()?;
        let dxgi = self.dxgi_device();
        let timeline = Timeline::new(
            initial,
            flags,
            dxgi.loss().clone(),
            dxgi.adapter().desc().luid,
        )?;
        Ok(Fence {
            device: self.clone(),
            timeline,
        })
    }

    pub fn open_shared_fence(&self, broker: &FenceBroker, token: FenceToken) -> Result<Fence> {
        self.check_live()?;
        let dxgi = self.dxgi_device();
        let timeline = broker.open(
            token,
            self.process(),
            GENERIC_ALL,
            dxgi.loss().clone(),
            dxgi.adapter().desc().luid,
        )?;
        Ok(Fence {
            device: self.clone(),
            timeline,
        })
    }
}

impl Fence {
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn flags(&self) -> u32 {
        self.timeline.flags()
    }
    pub fn completed_value(&self) -> u64 {
        self.timeline.completed_value()
    }
    pub fn signal(&self, value: u64) -> Result<()> {
        Ok(self.timeline.signal(value)?)
    }
    pub fn set_event_on_completion(
        &self,
        value: u64,
        event: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<()> {
        Ok(self.timeline.subscribe(value, event)?)
    }
    pub fn wait(&self, value: u64) -> Result<FenceWait> {
        Ok(self.timeline.wait(value)?)
    }
    pub fn create_shared_handle(&self, broker: &FenceBroker, access: u32) -> Result<FenceHandle> {
        Ok(broker.export(&self.timeline, self.device.process(), access)?)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Devices, device::tests::Gpu};
    use super::*;
    use crate::dxgi::{AdapterDesc, Factory};

    #[test]
    fn open_creates_a_local_wrapper_and_rejects_another_process() {
        let gpu = Gpu::default();
        let adapter = Factory::new(vec![AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let devices = Devices::default();
        let a = devices.create(1, adapter.clone(), &gpu).unwrap();
        let b = devices.create(2, adapter, &gpu).unwrap();
        let broker = FenceBroker::default();
        let fence = a.create_fence(12, 1).unwrap();
        let handle = fence.create_shared_handle(&broker, GENERIC_ALL).unwrap();
        assert!(matches!(
            b.open_shared_fence(&broker, handle.token()),
            Err(Error(0x80070005))
        ));
        let view = a.open_shared_fence(&broker, handle.token()).unwrap();
        drop(handle);
        let wake = view.wait(1 << 53).unwrap();
        fence.signal((1 << 53) + 1).unwrap();
        assert!(wake.is_ready());
        assert_eq!(view.completed_value(), (1 << 53) + 1);
        view.signal(3).unwrap();
        assert_eq!(fence.completed_value(), 3);
        assert!(a.create_fence(1, 2).is_err());
    }
}
