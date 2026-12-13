use super::{Adapter, Cell, Device, Error, Rc, Result};
use crate::graphics::{AdapterBudget, AllocationCharge, VideoMemoryInfo};

#[derive(Default)]
pub(super) struct LiveAdapter {
    pub(super) removed: Cell<bool>,
    pub(super) losses: std::cell::RefCell<Vec<crate::graphics::WeakDeviceLoss>>,
    budget: AdapterBudget,
    pub(super) budget_changes: super::events::Changes,
}

impl super::Factory {
    pub(crate) fn release_reservations(&self, process: u64) {
        let snapshot = if let Some(registry) = self.registry() {
            registry.0.current.borrow().clone()
        } else {
            self.0.snapshot.clone()
        };
        for adapter in &snapshot.live {
            adapter.budget.release_reservation(process);
        }
    }
}

impl Adapter {
    pub(super) fn live(&self) -> &Rc<LiveAdapter> {
        &self.factory.0.snapshot.live[self.index]
    }

    pub fn is_valid(&self) -> bool {
        !self.live().removed.get()
    }

    pub fn same_identity(&self, other: &Self) -> bool {
        Rc::ptr_eq(self.live(), other.live())
    }

    pub(crate) fn check_live(&self) -> Result<()> {
        self.is_valid().then_some(()).ok_or(Error::DEVICE_REMOVED)
    }

    pub fn charge(&self, process: u64, bytes: u64) -> Result<AllocationCharge> {
        self.check_live()?;
        self.live()
            .budget
            .charge(process, bytes)
            .ok_or(Error::OUT_OF_MEMORY)
    }

    pub(crate) fn unpinned(&self, process: u64, bytes: u64) -> Result<AllocationCharge> {
        self.check_live()?;
        Ok(self.live().budget.unpinned(process, bytes))
    }

    pub fn set_memory_budget(&self, bytes: u64) -> Result<bool> {
        self.check_live()?;
        let changed = self.live().budget.change_limit(bytes);
        if changed {
            self.live().budget_changes.notify();
        }
        Ok(changed)
    }

    pub fn query_video_memory_info(
        &self,
        process: u64,
        node: u32,
        segment: u32,
    ) -> Result<VideoMemoryInfo> {
        self.check_live()?;
        match (node, segment) {
            (0, 0) => Ok(self.live().budget.info(process)),
            (0, 1) => Ok(VideoMemoryInfo::default()),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub fn set_video_memory_reservation(
        &self,
        process: u64,
        node: u32,
        segment: u32,
        bytes: u64,
    ) -> Result<()> {
        self.check_live()?;
        match (node, segment) {
            (0, 0) => match self.live().budget.reserve(process, bytes) {
                Some(true) => Ok(()),
                Some(false) => Err(Error::INVALID_ARGUMENT),
                None => Err(Error::OUT_OF_MEMORY),
            },
            (0, 1) if bytes == 0 => Ok(()),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

impl Device {
    pub(crate) fn charge_images(&self, images: &[crate::graphics::Image]) -> Result<()> {
        for image in images {
            let bytes = u64::from(image.pitch()) * u64::from(image.format().rows(image.height()));
            let bytes = bytes
                .checked_mul(u64::from(image.sample_count()))
                .ok_or(Error::OUT_OF_MEMORY)?;
            image.set_charge(Some(self.adapter().charge(self.process(), bytes)?));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::{AdapterDesc, AdapterRegistry, AdapterSnapshot};

    #[test]
    fn charges_belong_to_live_allocations_and_reservations_to_the_caller() {
        let entry = |luid| AdapterSnapshot::new(AdapterDesc::new(luid), vec![]);
        let registry = AdapterRegistry::new(vec![entry(1)]).unwrap();
        let a = registry.create_factory().adapter_with_luid(1).unwrap();
        assert_eq!(
            a.query_video_memory_info(4, 0, 0).unwrap().budget,
            512 << 20
        );
        a.set_memory_budget(100).unwrap();
        let storage = Rc::new(a.charge(4, 60).unwrap());
        let alias = storage.clone();
        let _other = a.charge(9, 30).unwrap();
        registry.publish(vec![entry(2), entry(1)]).unwrap();
        let b = registry.create_factory().adapter_with_luid(1).unwrap();
        assert!(a.same_identity(&b));
        assert_eq!(
            b.query_video_memory_info(4, 0, 0).unwrap().current_usage,
            60
        );
        assert_eq!(
            b.query_video_memory_info(4, 0, 1).unwrap(),
            VideoMemoryInfo::default()
        );
        assert_eq!(
            b.query_video_memory_info(4, 1, 0),
            Err(Error::INVALID_ARGUMENT)
        );
        b.set_video_memory_reservation(4, 0, 0, 70).unwrap();
        assert_eq!(
            a.set_video_memory_reservation(4, 0, 0, 71),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            a.query_video_memory_info(9, 0, 0)
                .unwrap()
                .available_for_reservation,
            30
        );
        drop(storage);
        assert_eq!(
            b.query_video_memory_info(4, 0, 0).unwrap().current_usage,
            60
        );
        drop(alias);
        assert_eq!(a.query_video_memory_info(4, 0, 0).unwrap().current_usage, 0);
        let _over_budget = b.charge(9, 101).unwrap();
        assert_eq!(
            a.query_video_memory_info(4, 0, 0)
                .unwrap()
                .available_for_reservation,
            0
        );
        registry.publish(vec![entry(2)]).unwrap();
        registry.publish(vec![entry(1)]).unwrap();
        assert!(!a.is_valid());
        assert_eq!(
            a.query_video_memory_info(4, 0, 0),
            Err(Error::DEVICE_REMOVED)
        );
        let replacement = registry.create_factory().adapter_with_luid(1).unwrap();
        assert!(!replacement.same_identity(&a));
        assert_eq!(
            replacement
                .query_video_memory_info(4, 0, 0)
                .unwrap()
                .current_reservation,
            0
        );
    }
}
