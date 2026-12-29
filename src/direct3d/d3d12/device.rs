use super::{Error, Result, features::Capabilities, queue::Scheduler, resources::AddressSpace};
use crate::{
    dxgi,
    graphics::{
        DeviceLimits, PixelFormat, Renderer,
        modern::{RasterCapabilities, TextureSupport},
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

type Key = (u64, u64);
struct Entry {
    state: Weak<State>,
    queues: Rc<Scheduler>,
}
type Registry = RefCell<HashMap<Key, Entry>>;

/// One host graphics worker serializes creation for all its guest processes.
#[derive(Clone)]
pub struct Devices(Rc<Registry>, u32);

impl Default for Devices {
    fn default() -> Self {
        Self(Default::default(), Self::CURRENT_SDK)
    }
}

struct State {
    registry: Weak<Registry>,
    next_address: Cell<u64>,
    addresses: AddressSpace,
    static_samplers: super::root::StaticSamplers,
    device: dxgi::Device,
    caps: Capabilities,
    sdk: u32,
}

#[derive(Clone)]
pub struct Device(Rc<State>, Rc<Scheduler>);

// The worker owns pending queues. Lanes and children retain the identity and
// address space, but never point back to the scheduler or worker by a strong edge.
#[derive(Clone)]
pub(super) struct Owner(Rc<State>);

impl Owner {
    pub(super) fn sampled_layer_limits(&self) -> (u32, u32, bool) {
        (
            self.0.caps.limits.texture_array_layers,
            self.0.caps.sampled_atlas_extent,
            self.0.caps.folded_atlas_planes,
        )
    }

    pub(super) fn buffer_limit(&self) -> u64 {
        self.0.caps.limits.buffer_bytes
    }

    pub(super) fn addresses(&self) -> &AddressSpace {
        &self.0.addresses
    }
}

impl std::ops::Deref for Owner {
    type Target = dxgi::Device;

    fn deref(&self) -> &Self::Target {
        &self.0.device
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let key = (self.device.process(), self.device.adapter().desc().luid);
            let entry = registry.borrow_mut().remove(&key);
            drop(entry);
        }
    }
}

impl Devices {
    pub(crate) const CURRENT_SDK: u32 = 620;

    // Factories share a registry. Only a newly created generation takes the
    // requested runtime, so a live object's interface set never changes.
    pub(crate) fn with_sdk(&self, sdk: u32) -> Self {
        Self(self.0.clone(), sdk)
    }

    pub(crate) fn bound(&self, native: &dxgi::Device) -> Result<Device> {
        let entries = self.0.borrow();
        let entry = entries
            .get(&(native.process(), native.adapter().desc().luid))
            .ok_or(Error::INVALID_ARGUMENT)?;
        let state = entry.state.upgrade().ok_or(Error::DEVICE_REMOVED)?;
        if !state.device.same_device(native) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Device(state, entry.queues.clone()))
    }

    /// Bind an initialized renderer. This does not advertise any unqualified feature level.
    pub fn create(
        &self,
        process: u64,
        adapter: dxgi::Adapter,
        renderer: &impl Renderer,
    ) -> Result<Device> {
        self.bind(process, adapter, renderer, None)
    }

    pub(crate) fn create_qualified(
        &self,
        process: u64,
        adapter: dxgi::Adapter,
        renderer: &impl Renderer,
        minimum: u32,
    ) -> Result<Device> {
        self.bind(process, adapter, renderer, Some(minimum))
    }

    // A capability probe must see the same accepted profile or removal
    // generation as creation, without installing a registry entry.
    pub(crate) fn probe_qualified(
        &self,
        process: u64,
        adapter: &dxgi::Adapter,
        renderer: &impl Renderer,
        minimum: u32,
    ) -> Result<u32> {
        if process == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let level = Device::qualified_feature_level(renderer);
        let backend = renderer.device_loss();
        adapter.check_live()?;
        if backend
            .as_ref()
            .is_some_and(crate::graphics::DeviceLoss::is_lost)
        {
            return Err(Error::DEVICE_REMOVED);
        }
        let existing = self.current(process, adapter, backend.as_ref())?;
        let level = existing.as_ref().map_or(level, Device::feature_level);
        if level.is_some_and(|max| minimum <= max) {
            Ok(existing.as_ref().map_or(self.1, Device::sdk))
        } else {
            Err(Error::UNSUPPORTED)
        }
    }

    fn current(
        &self,
        process: u64,
        candidate: &dxgi::Adapter,
        backend: Option<&crate::graphics::DeviceLoss>,
    ) -> Result<Option<Device>> {
        let existing = {
            let entries = self.0.borrow();
            entries
                .get(&(process, candidate.desc().luid))
                .and_then(|entry| {
                    entry
                        .state
                        .upgrade()
                        .map(|state| Device(state, entry.queues.clone()))
                })
        };
        let Some(existing) = existing else {
            return Ok(None);
        };
        existing.check_live()?;
        existing.dxgi_device().check_backend(backend)?;
        // Live registries own separate removal generations and budget ledgers.
        // A fixed factory has only the process-local LUID as its adapter key.
        let original = existing.dxgi_device().adapter();
        if (original.parent().registry().is_some() || candidate.parent().registry().is_some())
            && !original.same_identity(candidate)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(Some(existing))
    }

    fn bind(
        &self,
        process: u64,
        adapter: dxgi::Adapter,
        renderer: &impl Renderer,
        minimum: Option<u32>,
    ) -> Result<Device> {
        if process == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let check = |q: &super::Qualification| {
            if minimum.is_some_and(|m| q.feature_level().is_none_or(|level| level < m)) {
                Err(Error::UNSUPPORTED)
            } else {
                Ok(())
            }
        };
        let key = (process, adapter.desc().luid);
        // Renderer methods can reenter the host. Finish them before singleton publication.
        let caps = Capabilities::query(renderer);
        let device = dxgi::Device::new(adapter, renderer);
        device.check_live()?;
        if let Some(existing) = self.current(process, device.adapter(), device.backend())? {
            check(existing.qualification())?;
            return Ok(existing);
        }
        let mut entries = self.0.borrow_mut();
        check(&caps.qualification)?;
        device.set_process(process);
        entries.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let state = Rc::new(State {
            registry: Rc::downgrade(&self.0),
            next_address: Cell::new(65536),
            addresses: AddressSpace::default(),
            static_samplers: Default::default(),
            device,
            caps,
            sdk: self.1,
        });
        let queues = Rc::new(Scheduler::default());
        entries.insert(
            key,
            Entry {
                state: Rc::downgrade(&state),
                queues: queues.clone(),
            },
        );
        Ok(Device(state, queues))
    }
}

impl Device {
    pub(crate) fn sdk(&self) -> u32 {
        self.0.sdk
    }

    pub fn qualified_feature_level(renderer: &impl Renderer) -> Option<u32> {
        Capabilities::query(renderer).qualification.feature_level()
    }
    pub fn qualification(&self) -> &super::Qualification {
        &self.0.caps.qualification
    }
    pub(super) fn static_samplers(&self) -> &super::root::StaticSamplers {
        &self.0.static_samplers
    }

    pub(super) fn capabilities(&self) -> &Capabilities {
        &self.0.caps
    }

    pub(crate) fn weak_native(&self) -> Weak<dyn std::any::Any> {
        Rc::<State>::downgrade(&self.0)
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn process(&self) -> u64 {
        self.0.device.process()
    }
    pub fn dxgi_device(&self) -> &dxgi::Device {
        &self.0.device
    }
    pub fn check_live(&self) -> Result<()> {
        if let Err(e) = self.0.device.check_live() {
            self.1.cancel();
            return Err(e.into());
        }
        Ok(())
    }
    pub(super) fn queues(&self) -> &Scheduler {
        &self.1
    }
    pub(super) fn owner(&self) -> Owner {
        Owner(self.0.clone())
    }
    pub(crate) fn remove(&self) {
        self.0.device.loss().report();
        self.1.cancel();
    }

    pub fn removal_reason(&self) -> Result<()> {
        self.0.device.removal_reason().map_err(Into::into)
    }
    pub fn feature_level(&self) -> Option<u32> {
        self.qualification().feature_level()
    }
    pub fn supports_video_processing(&self) -> bool {
        self.capabilities().video_processing
    }

    pub fn supports_mesh_statistics(&self) -> bool {
        self.capabilities().mesh_statistics
    }

    /// Native fragment subgroups are independent of full shader model qualification.
    pub fn supports_pixel_waves(&self) -> bool {
        self.capabilities().pixel_waves
    }

    pub fn shader_model(&self) -> u32 {
        self.qualification().shader_model
    }
    pub fn limits(&self) -> DeviceLimits {
        self.0.caps.limits
    }
    pub fn raster_capabilities(&self) -> RasterCapabilities {
        self.0.caps.raster
    }
    pub fn modern_vertex_streams(&self) -> u32 {
        self.0.caps.vertex_streams
    }
    pub fn texture_support(&self, format: PixelFormat) -> TextureSupport {
        self.0.caps.support(format)
    }
    pub fn buffer_limit(&self) -> u64 {
        self.0.caps.limits.buffer_bytes
    }
    pub fn texture_limit(&self) -> u32 {
        self.0.caps.limits.texture_2d
    }
    pub(super) fn reserve_gpu_address(&self, bytes: u64) -> Result<u64> {
        if bytes == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let base = self.0.next_address.get();
        let next = base
            .checked_add(bytes)
            .and_then(|n| n.checked_next_multiple_of(65536))
            .ok_or(Error::OUT_OF_MEMORY)?;
        self.0.next_address.set(next);
        Ok(base)
    }
    pub fn node_count(&self) -> u32 {
        1
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::graphics::{Clear, DeviceLoss, Draw, RenderError};
    #[derive(Default)]
    pub(in crate::direct3d::d3d12) struct Gpu(pub(in crate::direct3d::d3d12) DeviceLoss);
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
        assert_eq!(first.process(), 11);
        assert_eq!(first.reserve_gpu_address(65537), Ok(65536));
        assert_eq!(
            first.reserve_gpu_address(u64::MAX),
            Err(Error::OUT_OF_MEMORY)
        );
        assert_eq!(alias.reserve_gpu_address(1), Ok(3 * 65536));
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

    #[test]
    fn surviving_children_keep_the_device_and_accepted_work_until_submission() {
        use super::super::{HeapType, QueueType, ResourceState, Transition};
        let devices = Devices::default();
        let gpu = &mut Gpu::default();
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(8)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let create = |gpu: &Gpu| devices.create(1, adapter.clone(), gpu).unwrap();
        let first = create(gpu);
        let buffer = first
            .create_buffer(HeapType::Default, 4, ResourceState::COMMON)
            .unwrap();
        let queues = Rc::downgrade(&first.1);
        let queue = first.create_command_queue(QueueType::Direct, 0, 0).unwrap();
        let allocator = first.create_command_allocator(QueueType::Direct).unwrap();
        let mut list = first.create_command_list(0, &allocator).unwrap();
        list.transition_buffer(
            &buffer,
            ResourceState::COMMON,
            ResourceState::COPY_DEST,
            Transition::Full,
        );
        list.close().unwrap();
        queue.execute_command_lists(&[&list]).unwrap();
        drop((allocator, list, queue, first));

        let second = create(gpu);
        assert!(second.dxgi_device().same_device(buffer.device()));
        assert!(second.reserve_gpu_address(4).unwrap() > buffer.gpu_virtual_address());
        assert!(second.has_pending_work());
        second.submit(gpu).unwrap();
        assert!(!second.has_pending_work());
        drop(second);
        assert!(create(gpu).dxgi_device().same_device(buffer.device()));
        drop(buffer);
        assert!(devices.0.borrow().is_empty());
        assert!(queues.upgrade().is_none());
    }

    #[test]
    fn dropping_the_worker_releases_an_unresolved_queue() {
        use super::super::QueueType;
        let devices = Devices::default();
        let gpu = Gpu::default();
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(8)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let device = devices.create(1, adapter, &gpu).unwrap();
        let queues = Rc::downgrade(&device.1);
        let queue = device
            .create_command_queue(QueueType::Direct, 0, 0)
            .unwrap();
        let fence = device.create_fence(0, 0).unwrap();
        queue.wait(&fence, 1).unwrap();
        drop((queue, fence, device));
        assert!(queues.upgrade().is_some());
        drop(devices);
        assert!(queues.upgrade().is_none());
    }

    #[test]
    fn a_stale_adapter_cannot_recover_a_live_singleton_by_number() {
        let devices = Devices::default();
        let gpu = Gpu::default();
        let snapshot = dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(8), vec![]);
        let registry = dxgi::AdapterRegistry::new(vec![snapshot.clone()]).unwrap();
        let adapter = registry.create_factory().enum_adapter(0).unwrap();
        assert!(matches!(
            devices.create(0, adapter.clone(), &gpu),
            Err(Error::INVALID_ARGUMENT)
        ));
        let first = devices.create(1, adapter, &gpu).unwrap();
        let other = dxgi::AdapterRegistry::new(vec![snapshot]).unwrap();
        let stale = other.create_factory().enum_adapter(0).unwrap();
        assert!(matches!(
            devices.create(1, stale.clone(), &gpu),
            Err(Error::INVALID_CALL)
        ));
        let sibling = registry.create_factory().enum_adapter(0).unwrap();
        assert!(
            devices
                .create(1, sibling, &gpu)
                .unwrap()
                .same_object(&first)
        );
        other.publish(vec![]).unwrap();
        assert!(matches!(
            devices.create(1, stale, &gpu),
            Err(Error::DEVICE_REMOVED)
        ));
        assert!(first.check_live().is_ok());
    }
}
