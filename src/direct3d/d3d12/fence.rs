pub(super) mod barrier;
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
    mode: barrier::Mode,
    pub(super) timeline: Timeline,
}

impl Device {
    pub fn create_fence(&self, initial: u64, flags: u32) -> Result<Fence> {
        self.check_live()?;
        let dxgi = self.dxgi_device();
        let mode = barrier::Mode::new(initial, flags)?;
        let timeline = Timeline::new(
            initial,
            flags & !mode.flags(),
            dxgi.loss().clone(),
            dxgi.adapter().desc().luid,
        )?;
        Ok(Fence {
            device: self.clone(),
            mode,
            timeline,
        })
    }

    fn check_thresholds(&self, thresholds: &[(&Fence, u64)], flags: u32) -> Result<()> {
        self.check_live()?;
        if flags > 1
            || thresholds
                .iter()
                .any(|(f, _)| f.scoped() || !self.same_object(f.device()))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(crate) fn wait_multiple(
        &self,
        thresholds: &[(&Fence, u64)],
        flags: u32,
    ) -> Result<crate::graphics::fence::MultipleWait> {
        self.check_thresholds(thresholds, flags)?;
        Ok(Timeline::wait_many(
            thresholds.iter().map(|(f, v)| (&f.timeline, *v)),
            flags == 1,
        )?)
    }

    pub fn set_event_on_multiple_fence_completion(
        &self,
        thresholds: &[(&Fence, u64)],
        flags: u32,
        event: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<()> {
        self.check_thresholds(thresholds, flags)?;
        Ok(Timeline::subscribe_many(
            thresholds.iter().map(|(f, v)| (&f.timeline, *v)),
            flags == 1,
            event,
        )?)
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
            mode: barrier::Mode::Queue,
            timeline,
        })
    }
}

impl Fence {
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn flags(&self) -> u32 {
        self.timeline.flags() | self.mode.flags()
    }
    pub fn completed_value(&self) -> u64 {
        if self.scoped() {
            u64::MAX
        } else {
            self.timeline.completed_value()
        }
    }
    pub fn signal(&self, value: u64) -> Result<()> {
        if let barrier::Mode::Scoped(local) = &self.mode {
            self.device.check_live()?;
            return local.signal(value);
        }
        Ok(self.timeline.signal(value)?)
    }
    pub fn set_event_on_completion(
        &self,
        value: u64,
        event: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<()> {
        if self.scoped() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(self.timeline.subscribe(value, event)?)
    }
    pub fn wait(&self, value: u64) -> Result<FenceWait> {
        if self.scoped() {
            return Err(Error::INVALID_ARGUMENT);
        }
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

    #[test]
    fn multiple_wait_is_one_shot_across_rewind_and_validates_before_delivery() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let gpu = Gpu::default();
        let adapter = Factory::new(vec![AdapterDesc::new(12)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let devices = Devices::default();
        let device = devices.create(1, adapter.clone(), &gpu).unwrap();
        let a = device.create_fence(0, 0).unwrap();
        let b = device.create_fence(0, 0).unwrap();
        let foreign = devices
            .create(2, adapter, &gpu)
            .unwrap()
            .create_fence(0, 0)
            .unwrap();
        let count = Arc::new(AtomicU32::new(0));
        let seen = count.clone();
        let event = Arc::new(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(
            device.set_event_on_multiple_fence_completion(
                &[(&a, 0), (&foreign, 0)],
                1,
                event.clone()
            ),
            Err(Error::INVALID_ARGUMENT)
        );
        device
            .set_event_on_multiple_fence_completion(&[(&a, 3), (&b, 2)], 0, event.clone())
            .unwrap();
        a.signal(3).unwrap();
        a.signal(0).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 0);
        b.signal(2).unwrap();
        b.signal(3).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 1);
        device
            .set_event_on_multiple_fence_completion(&[(&a, 3), (&b, 2)], 1, event)
            .unwrap();
        a.signal(3).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }
}
