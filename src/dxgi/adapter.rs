mod budget;
mod events;
use super::swap_chain::present::PendingPresents;
use super::{Error, Monitor, MonitorDesc, Result, monitor::OutputState};
use crate::graphics::{BlitCompletion, DeviceLoss, DeviceLossReason, Renderer};
use budget::LiveAdapter;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AdapterClass {
    #[default]
    Unknown,
    Hardware,
    Software,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterMetadata {
    description: [u16; 128],
    description_utf8: String,
    pub class: AdapterClass,
    pub hardware_ids: [u32; 4],
    pub memory_bytes: [u64; 3],
    pub driver_version: u64,
    pub integrated: Option<bool>,
    pub supports_d3d11_graphics: bool,
    pub supports_d3d12_graphics: bool,
    pub supports_d3d12_compute: bool,
    pub supports_d3d10: bool,
    pub supports_d3d10_1: bool,
}

impl Default for AdapterMetadata {
    fn default() -> Self {
        Self {
            description: [0; 128],
            description_utf8: String::new(),
            class: AdapterClass::Unknown,
            hardware_ids: [0; 4],
            memory_bytes: [0; 3],
            driver_version: 0,
            integrated: None,
            supports_d3d11_graphics: false,
            supports_d3d12_graphics: false,
            supports_d3d12_compute: false,
            supports_d3d10: false,
            supports_d3d10_1: false,
        }
        .with_description("ringdx graphics adapter")
    }
}

impl AdapterMetadata {
    pub fn with_description(mut self, description: &str) -> Self {
        self.description.fill(0);
        self.description_utf8.clear();
        let mut offset = 0;
        for character in description.chars().take_while(|&value| value != '\0') {
            let end = offset + character.len_utf16();
            if end >= self.description.len() {
                break;
            }
            character.encode_utf16(&mut self.description[offset..end]);
            self.description_utf8.push(character);
            offset = end;
        }
        if self.description_utf8.is_empty() {
            self.description_utf8.push_str("ringdx graphics adapter");
        }
        self.description_utf8.push('\0');
        self
    }

    pub(crate) fn description_utf8(&self) -> &[u8] {
        self.description_utf8.as_bytes()
    }

    pub fn description(&self) -> &[u16; 128] {
        &self.description
    }

    pub fn flags(&self) -> u32 {
        if self.class == AdapterClass::Software {
            2
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverInterface {
    DxgiDevice,
    D3d10Device,
    D3d10Device1,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterSnapshot {
    desc: AdapterDesc,
    metadata: AdapterMetadata,
    outputs: Option<Vec<MonitorDesc>>,
    primary: bool,
    preferences: [bool; 2],
}

impl AdapterSnapshot {
    pub fn new(desc: AdapterDesc, outputs: Vec<MonitorDesc>) -> Self {
        Self {
            desc,
            metadata: AdapterMetadata::default(),
            outputs: Some(outputs),
            primary: false,
            preferences: [false; 2],
        }
    }

    pub fn for_renderer(
        desc: AdapterDesc,
        outputs: Vec<MonitorDesc>,
        renderer: &impl Renderer,
    ) -> Self {
        let mut entry = Self::new(desc, outputs);
        // Freeze the device admission predicates once. Adapter enumeration and
        // immutable DXCore properties must not query the renderer again.
        entry.metadata.supports_d3d11_graphics =
            crate::direct3d11::qualify_feature_level(renderer, None).is_ok();
        let d3d12 = crate::direct3d::d3d12::Device::qualified_feature_level(renderer).is_some();
        entry.metadata.supports_d3d12_graphics = d3d12;
        entry.metadata.supports_d3d12_compute = d3d12;
        if let Some(description) = renderer.adapter_description() {
            entry.metadata = entry.metadata.with_description(description);
        }
        if renderer.is_fallback_adapter() == Some(true) {
            entry.metadata.class = AdapterClass::Software;
        }
        entry
    }

    pub fn with_preferences(mut self, low_power: bool, high_performance: bool) -> Self {
        self.preferences = [low_power, high_performance];
        self
    }

    pub fn with_metadata(mut self, metadata: AdapterMetadata) -> Self {
        self.metadata = metadata;
        self
    }

    pub fn with_primary_output(mut self) -> Self {
        self.primary = true;
        self
    }
}

struct Snapshot {
    generation: u64,
    adapters: Vec<AdapterSnapshot>,
    by_luid: HashMap<u64, usize>,
    preferences: [Vec<usize>; 2],
    live: Vec<Rc<LiveAdapter>>,
    live_outputs: HashMap<(u64, u64), Rc<RefCell<OutputState>>>,
}

impl Snapshot {
    fn checked(mut adapters: Vec<AdapterSnapshot>, generation: u64) -> Result<Self> {
        let mut primary = None;
        for (i, adapter) in adapters.iter().enumerate() {
            let AdapterDesc { luid, legacy_id } = adapter.desc;
            if adapters[..i].iter().any(|earlier| {
                earlier.desc.luid == luid
                    || legacy_id.is_some() && earlier.desc.legacy_id == legacy_id
            }) {
                return Err(Error::INVALID_CALL);
            }
            let outputs = adapter.outputs.as_deref().unwrap_or_default();
            if adapter.primary
                && (primary.replace(i).is_some()
                    || !outputs.iter().any(|output| output.attached_to_desktop))
            {
                return Err(Error::INVALID_CALL);
            }
            for (index, output) in outputs.iter().enumerate() {
                if output.handle == 0
                    || output.adapter_luid != luid
                    || outputs[..index]
                        .iter()
                        .any(|prior| prior.handle == output.handle)
                {
                    return Err(Error::INVALID_CALL);
                }
            }
        }
        if let Some(index) = primary {
            adapters[..=index].rotate_right(1);
        }
        let mut by_luid = HashMap::new();
        by_luid
            .try_reserve(adapters.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        by_luid.extend(adapters.iter().enumerate().map(|(i, a)| (a.desc.luid, i)));
        let mut live = Vec::new();
        live.try_reserve_exact(adapters.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut preferences = [Vec::new(), Vec::new()];
        for (criterion, order) in preferences.iter_mut().enumerate() {
            order
                .try_reserve_exact(adapters.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for preferred in [true, false] {
                order.extend(
                    (0..adapters.len())
                        .filter(|&i| adapters[i].preferences[criterion] == preferred),
                );
            }
        }
        Ok(Self {
            preferences,
            by_luid,
            live,
            generation,
            adapters,
            live_outputs: HashMap::new(),
        })
    }

    fn prepare_output_states(&mut self, previous: Option<&Self>) -> Result<()> {
        for adapter in &self.adapters {
            let existing = previous.and_then(|old| {
                let &index = old.by_luid.get(&adapter.desc.luid)?;
                let prev = &old.adapters[index];
                (prev.desc == adapter.desc && prev.metadata == adapter.metadata)
                    .then(|| old.live[index].clone())
            });
            self.live.push(existing.unwrap_or_default());
            let outputs = adapter.outputs.as_deref().unwrap_or_default();
            self.live_outputs
                .try_reserve(outputs.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for output in outputs.iter().filter(|output| output.attached_to_desktop) {
                let key = (adapter.desc.luid, output.handle);
                let state = previous.and_then(|snapshot| snapshot.live_outputs.get(&key));
                self.live_outputs
                    .insert(key, state.cloned().unwrap_or_default());
            }
        }
        Ok(())
    }

    fn retire_outputs_except(&self, replacement: &Self) -> Result<Vec<BlitCompletion>> {
        let mut wakes = Vec::new();
        wakes
            .try_reserve_exact(self.live_outputs.len().saturating_mul(2))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for (key, output) in &self.live_outputs {
            if !replacement.live_outputs.contains_key(key) {
                wakes.extend(output.borrow_mut().retire().into_iter().flatten());
            } else if self.capture_mode(*key) != replacement.capture_mode(*key) {
                wakes.extend(output.borrow_mut().end_capture_generation());
            }
        }
        Ok(wakes)
    }

    fn capture_mode(&self, (adapter, handle): (u64, u64)) -> Option<([u32; 2], u32)> {
        let output = self
            .adapters
            .iter()
            .find(|snapshot| snapshot.desc.luid == adapter)?
            .outputs
            .as_deref()?
            .iter()
            .find(|output| output.handle == handle)?;
        let [left, top, right, bottom] = output.desktop_rect;
        Some((
            [left.abs_diff(right), top.abs_diff(bottom)],
            output.rotation,
        ))
    }

    fn last_luid(&self) -> u64 {
        self.adapters
            .iter()
            .map(|adapter| adapter.desc.luid)
            .max()
            .unwrap_or(0)
    }
}

struct FlipReservation {
    window: Weak<()>,
    device: WeakDevice,
}

struct RegistryState {
    current: RefCell<Rc<Snapshot>>,
    snapshot_observers: events::Changes,
    changes: events::Changes,
    removed: RefCell<std::collections::HashSet<u64>>,
    window_factory: RefCell<Weak<FactoryState>>,
    flip_windows: RefCell<HashMap<u64, FlipReservation>>,
    last_luid: Cell<u64>,
    capture_sessions: Rc<super::capture::CaptureSessions>,
}

#[derive(Clone)]
pub struct AdapterRegistry(Rc<RegistryState>);

impl AdapterRegistry {
    pub fn new(adapters: Vec<AdapterSnapshot>) -> Result<Self> {
        let mut snapshot = Snapshot::checked(adapters, 1)?;
        snapshot.prepare_output_states(None)?;
        Ok(Self(Rc::new(RegistryState {
            last_luid: Cell::new(snapshot.last_luid()),
            current: RefCell::new(Rc::new(snapshot)),
            snapshot_observers: events::Changes::default(),
            changes: events::Changes::default(),
            removed: RefCell::default(),
            window_factory: RefCell::default(),
            capture_sessions: Rc::default(),
            flip_windows: RefCell::default(),
        })))
    }

    pub fn allocate_luid(&self) -> Result<u64> {
        let next = self
            .0
            .last_luid
            .get()
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        self.0.last_luid.set(next);
        Ok(next)
    }

    pub fn publish(&self, adapters: Vec<AdapterSnapshot>) -> Result<()> {
        let mut current = self.0.current.borrow_mut();
        let generation = current
            .generation
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let mut next = Snapshot::checked(adapters, generation)?;
        if next.adapters == current.adapters {
            return Ok(());
        }
        next.prepare_output_states(Some(&current))?;
        let mut removed = self.0.removed.borrow_mut();
        removed
            .try_reserve(current.live.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let wakes = current.retire_outputs_except(&next)?;
        for (&luid, &i) in &current.by_luid {
            if !next
                .by_luid
                .get(&luid)
                .is_some_and(|&j| Rc::ptr_eq(&current.live[i], &next.live[j]))
            {
                current.live[i].removed.set(true);
                removed.insert(luid);
            }
        }
        self.0
            .last_luid
            .set(self.0.last_luid.get().max(next.last_luid()));
        let previous = std::mem::replace(&mut *current, Rc::new(next));
        drop(current);
        drop(removed);
        // Derived snapshots must observe this generation before any guest event
        // or device-loss callback can publish a subsequent generation.
        self.0.snapshot_observers.notify();
        for live in &previous.live {
            if live.removed.get() {
                for weak in live.losses.take() {
                    if let Some(loss) = weak.upgrade() {
                        loss.report();
                    }
                }
            }
        }
        self.0.changes.notify();
        for wake in wakes {
            wake.complete();
        }
        Ok(())
    }

    pub(crate) fn observe_snapshot(&self, refresh: impl Fn() + 'static) -> Result<Rc<dyn Fn()>> {
        self.0.snapshot_observers.listen(refresh)
    }

    pub(crate) fn count_matching(&self, matches: impl Fn(&AdapterMetadata) -> bool) -> usize {
        self.0
            .current
            .borrow()
            .adapters
            .iter()
            .filter(|entry| matches(&entry.metadata))
            .count()
    }

    pub fn same_session(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn adapter_with_luid(&self, luid: u64) -> Result<Adapter> {
        let result = self.current_window_factory().adapter_with_luid(luid);
        match result {
            Err(Error::NOT_FOUND) if self.0.removed.borrow().contains(&luid) => {
                Err(Error::DEVICE_REMOVED)
            }
            _ => result,
        }
    }

    pub fn create_factory(&self) -> Factory {
        Factory::from_snapshot(self.0.current.borrow().clone(), Some(self.clone()))
    }

    pub(crate) fn weak_native(&self) -> Weak<dyn std::any::Any> {
        Rc::<RegistryState>::downgrade(&self.0)
    }

    pub(crate) fn current_window_factory(&self) -> Factory {
        let snapshot = self.0.current.borrow();
        if let Some(factory) = self.0.window_factory.borrow().upgrade()
            && Rc::ptr_eq(&factory.snapshot, &snapshot)
        {
            return Factory(factory);
        }
        let factory = Factory::from_snapshot(snapshot.clone(), Some(self.clone()));
        *self.0.window_factory.borrow_mut() = Rc::downgrade(&factory.0);
        factory
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationTarget {
    Window { handle: u64, message: u32 },
    Event(u64),
}

struct Notification {
    stereo: bool,
    _lease: Box<dyn std::any::Any>,
}

struct FactoryState {
    snapshot: Rc<Snapshot>,
    registry: Option<AdapterRegistry>,
    associated_window: Cell<Option<(u64, u32)>>,
    notifications: RefCell<HashMap<u32, Notification>>,
    subscriptions: events::Subscriptions,
    notification_cookie: Cell<u32>,
    monitors: RefCell<HashMap<(usize, u64), Weak<Monitor>>>,
    local_capture_sessions: Rc<super::capture::CaptureSessions>,
    stereo_request: Cell<bool>,
    flip_windows: RefCell<HashMap<u64, FlipReservation>>,
    creation_flags: u32,
    diagnostics: RefCell<std::collections::VecDeque<Diagnostic>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub operation: &'static str,
    pub status: u32,
}

#[derive(Clone)]
pub struct Factory(Rc<FactoryState>);

impl Factory {
    pub fn new(adapters: Vec<AdapterDesc>) -> Result<Self> {
        let adapters = adapters
            .into_iter()
            .map(|desc| AdapterSnapshot {
                desc,
                metadata: AdapterMetadata::default(),
                outputs: None,
                primary: false,
                preferences: [false; 2],
            })
            .collect();
        let mut snapshot = Snapshot::checked(adapters, 0)?;
        snapshot.prepare_output_states(None)?;
        Ok(Self::from_snapshot(Rc::new(snapshot), None))
    }

    fn from_snapshot(snapshot: Rc<Snapshot>, registry: Option<AdapterRegistry>) -> Self {
        Self::from_snapshot_with_flags(snapshot, registry, 0)
    }

    fn from_snapshot_with_flags(
        snapshot: Rc<Snapshot>,
        registry: Option<AdapterRegistry>,
        creation_flags: u32,
    ) -> Self {
        Self(Rc::new(FactoryState {
            snapshot,
            registry,
            associated_window: Cell::default(),
            notifications: RefCell::default(),
            subscriptions: events::Subscriptions::default(),
            notification_cookie: Cell::default(),
            monitors: RefCell::default(),
            local_capture_sessions: Rc::default(),
            stereo_request: Cell::default(),
            flip_windows: RefCell::default(),
            creation_flags,
            diagnostics: RefCell::default(),
        }))
    }

    pub fn creation_flags(&self) -> u32 {
        self.0.creation_flags
    }

    pub fn next_diagnostic(&self) -> Option<Diagnostic> {
        self.0.diagnostics.borrow_mut().pop_front()
    }

    pub(crate) fn diagnose(&self, operation: &'static str, status: u32) {
        if self.creation_flags() & 1 == 0 {
            return;
        }
        let mut records = self.0.diagnostics.borrow_mut();
        if records.len() == 64 {
            records.pop_front();
        }
        if records.try_reserve(1).is_ok() {
            records.push_back(Diagnostic { operation, status });
        }
    }

    pub(super) fn reserve_flip_window(&self, handle: u64, device: &Device) -> Result<Rc<()>> {
        let windows = self
            .0
            .registry
            .as_ref()
            .map_or(&self.0.flip_windows, |registry| &registry.0.flip_windows);
        let owner = windows
            .borrow()
            .get(&handle)
            .and_then(|lease| lease.device.upgrade());
        if let Some(owner) = owner {
            owner.presents().retire_completed();
        }
        let mut windows = windows.borrow_mut();
        if windows
            .get(&handle)
            .is_some_and(|lease| lease.window.strong_count() != 0)
        {
            return Err(Error::INVALID_CALL);
        }
        if windows.len() == windows.capacity() {
            windows.retain(|_, lease| lease.window.strong_count() != 0);
            windows.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let lease = Rc::new(());
        windows.insert(
            handle,
            FlipReservation {
                window: Rc::downgrade(&lease),
                device: device.downgrade(),
            },
        );
        Ok(lease)
    }

    pub(crate) fn register_notification(
        &self,
        stereo: bool,
        lease: Box<dyn std::any::Any>,
    ) -> Result<u32> {
        let cookie = self
            .0
            .notification_cookie
            .get()
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let mut notifications = self.0.notifications.borrow_mut();
        notifications
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        notifications.insert(
            cookie,
            Notification {
                stereo,
                _lease: lease,
            },
        );
        self.0.notification_cookie.set(cookie);
        Ok(cookie)
    }

    pub(crate) fn unregister_notification(&self, cookie: u32, stereo: bool) -> Result<()> {
        let registration = {
            let mut notifications = self.0.notifications.borrow_mut();
            if notifications
                .get(&cookie)
                .is_none_or(|item| item.stereo != stereo)
            {
                return Err(Error::INVALID_CALL);
            }
            notifications.remove(&cookie)
        };
        drop(registration);
        Ok(())
    }

    pub(crate) fn registry(&self) -> Option<&AdapterRegistry> {
        self.0.registry.as_ref()
    }

    pub(crate) fn adapter_count(&self) -> u32 {
        self.0.snapshot.adapters.len() as u32
    }

    pub fn snapshot_generation(&self) -> u64 {
        self.0.snapshot.generation
    }

    pub(crate) fn claim_capture(
        &self,
        process: u64,
        monitor: Rc<Monitor>,
        device: Device,
        source: Box<dyn super::CaptureSource>,
    ) -> Result<super::CaptureSession> {
        let sessions = self
            .0
            .registry
            .as_ref()
            .map_or(&self.0.local_capture_sessions, |registry| {
                &registry.0.capture_sessions
            });
        sessions.claim(process, monitor, device, source)
    }

    pub fn stereo_requested(&self) -> bool {
        self.0.stereo_request.get()
    }

    pub(crate) fn set_stereo_request(&self, enabled: bool) {
        self.0.stereo_request.set(enabled);
    }

    pub fn is_current(&self) -> bool {
        self.0.registry.as_ref().is_none_or(|registry| {
            self.snapshot_generation() == registry.0.current.borrow().generation
        })
    }

    pub(crate) fn at_current_snapshot(&self) -> Self {
        self.at_current_snapshot_with_flags(0)
    }

    pub(crate) fn at_current_snapshot_with_flags(&self, flags: u32) -> Self {
        if let Some(registry) = &self.0.registry {
            return Self::from_snapshot_with_flags(
                registry.0.current.borrow().clone(),
                Some(registry.clone()),
                flags,
            );
        }
        if flags == 0 && self.creation_flags() == 0 {
            self.clone()
        } else {
            Self::from_snapshot_with_flags(self.0.snapshot.clone(), None, flags)
        }
    }

    pub(crate) fn has_output_snapshot(&self) -> bool {
        self.0.registry.is_some()
    }

    pub fn enum_adapter(&self, index: u32) -> Result<Adapter> {
        let index = index as usize;
        if self.0.snapshot.adapters.get(index).is_none() {
            return Err(Error::NOT_FOUND);
        }
        Ok(Adapter {
            factory: self.clone(),
            index,
        })
    }

    pub fn adapter_with_luid(&self, luid: u64) -> Result<Adapter> {
        let index = self
            .0
            .snapshot
            .by_luid
            .get(&luid)
            .copied()
            .ok_or(Error::NOT_FOUND)?;
        Ok(Adapter {
            factory: self.clone(),
            index,
        })
    }

    pub(crate) fn live_output(&self, luid: u64, handle: u64) -> Result<Rc<Monitor>> {
        let Some(registry) = &self.0.registry else {
            return Ok(self.adapter_with_luid(luid)?.monitor(handle));
        };
        let key = (luid, handle);
        let current = registry.0.current.borrow();
        let state = current.live_outputs.get(&key).ok_or(Error::NOT_FOUND)?;
        if self
            .0
            .snapshot
            .live_outputs
            .get(&key)
            .is_some_and(|old| Rc::ptr_eq(old, state))
        {
            return Ok(self.adapter_with_luid(luid)?.monitor(handle));
        }
        Ok(registry
            .current_window_factory()
            .adapter_with_luid(luid)?
            .monitor(handle))
    }

    pub fn enum_adapter_by_gpu_preference(&self, index: u32, preference: u32) -> Result<Adapter> {
        let index = match preference {
            0 => index,
            1 | 2 => *self.0.snapshot.preferences[preference as usize - 1]
                .get(index as usize)
                .ok_or(Error::NOT_FOUND)? as u32,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        self.enum_adapter(index)
    }

    pub fn enum_adapter1(&self, index: u32) -> Result<Adapter> {
        self.enum_adapter(index)
    }

    pub fn window_association(&self) -> Option<(u64, u32)> {
        self.0.associated_window.get()
    }

    pub fn make_window_association<E: From<Error>>(
        &self,
        window: Option<u64>,
        flags: u32,
        apply: impl FnOnce(Option<u64>, Option<(u64, u32)>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        const NO_WINDOW_CHANGES: u32 = 1;
        if flags & !7 != 0 || window == Some(0) || window.is_none() && flags != 0 {
            return Err(Error::INVALID_CALL.into());
        }
        let proposed = window.map(|window| (window, flags));
        let monitored = |&(_, flags): &(u64, u32)| flags & NO_WINDOW_CHANGES == 0;
        let previous = self
            .window_association()
            .filter(monitored)
            .map(|(window, _)| window);
        apply(previous, proposed.filter(monitored))?;
        self.0.associated_window.set(proposed);
        Ok(())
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
        &self.snapshot().desc
    }

    fn loss_for_backend(&self, backend: Option<&DeviceLoss>) -> DeviceLoss {
        // Shared fences need one lifetime per adapter generation and renderer.
        let mut losses = self.live().losses.borrow_mut();
        if let Some(parent) = backend {
            for weak in losses.iter() {
                if let Some(loss) = weak.upgrade()
                    && loss.backend().is_some_and(|own| own.same_device(parent))
                {
                    return loss;
                }
            }
        }
        let loss = DeviceLoss::scoped(backend);
        if !self.is_valid() {
            loss.report();
        } else {
            if losses.len() == losses.capacity() {
                losses.retain(|weak| weak.upgrade().is_some());
            }
            losses.push(loss.downgrade());
        }
        loss
    }

    pub(crate) fn weak_identity(&self) -> Weak<dyn std::any::Any> {
        Rc::<budget::LiveAdapter>::downgrade(self.live())
    }

    pub fn preferred(&self, preference: u32) -> bool {
        match preference {
            1 | 2 => self.snapshot().preferences[preference as usize - 1],
            _ => false,
        }
    }

    pub fn set_single_adapter_hybrid_mode(&self, mode: u32) -> Result<()> {
        self.check_live()?;
        match mode {
            0 => Ok(()),
            1 | 2 => Err(Error::UNSUPPORTED),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub fn desc1(&self) -> &AdapterMetadata {
        &self.snapshot().metadata
    }

    fn snapshot(&self) -> &AdapterSnapshot {
        &self.factory.0.snapshot.adapters[self.index]
    }

    pub fn check_interface_support(&self, interface: DriverInterface) -> Result<u64> {
        let metadata = self.desc1();
        let supported = match interface {
            DriverInterface::DxgiDevice => true,
            DriverInterface::D3d10Device => metadata.supports_d3d10 || metadata.supports_d3d10_1,
            DriverInterface::D3d10Device1 => metadata.supports_d3d10_1,
        };
        supported
            .then_some(metadata.driver_version)
            .ok_or(Error::UNSUPPORTED)
    }

    pub(crate) fn enum_output(&self, index: u32) -> Result<Rc<Monitor>> {
        let desc = self
            .snapshot()
            .outputs
            .as_deref()
            .unwrap_or_default()
            .get(index as usize)
            .ok_or(Error::NOT_FOUND)?;
        Ok(self.monitor(desc.handle))
    }

    // Enumeration belongs to the factory snapshot. A connected output can
    // change mode without changing identity. Never follow a recycled handle.
    pub(crate) fn monitor_description(&self, handle: u64) -> Option<MonitorDesc> {
        let captured = &self.factory.0.snapshot;
        if let Some(registry) = &self.factory.0.registry {
            let current = registry.0.current.borrow();
            let key = (self.desc().luid, handle);
            if !Rc::ptr_eq(captured, &current)
                && let Some(original) = captured.live_outputs.get(&key)
                && current
                    .live_outputs
                    .get(&key)
                    .is_some_and(|state| Rc::ptr_eq(original, state))
            {
                return current.adapters[current.by_luid[&key.0]]
                    .outputs
                    .as_ref()?
                    .iter()
                    .copied()
                    .find(|desc| desc.handle == handle);
            }
        }
        self.snapshot_monitor(handle)
    }

    pub(crate) fn snapshot_monitor(&self, handle: u64) -> Option<MonitorDesc> {
        self.snapshot()
            .outputs
            .as_ref()?
            .iter()
            .copied()
            .find(|desc| desc.handle == handle)
    }

    pub fn parent(&self) -> &Factory {
        &self.factory
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.index == other.index && self.factory.same_object(&other.factory)
    }

    pub(crate) fn same_session(&self, other: &Self) -> bool {
        self.factory.same_object(&other.factory)
            || matches!(
                (&self.factory.0.registry, &other.factory.0.registry),
                (Some(a), Some(b)) if Rc::ptr_eq(&a.0, &b.0)
            )
    }

    pub(crate) fn monitor(&self, handle: u64) -> Rc<Monitor> {
        let mut known = self.factory.0.monitors.borrow_mut();
        let key = (self.index, handle);
        if let Some(monitor) = known.get(&key).and_then(Weak::upgrade) {
            return monitor;
        }
        known.retain(|_, owner| owner.strong_count() != 0);
        let state = self
            .factory
            .0
            .snapshot
            .live_outputs
            .get(&(self.desc().luid, handle))
            .cloned()
            .unwrap_or_else(|| {
                let mut state = OutputState::default();
                if self.factory.has_output_snapshot() {
                    let _ = state.retire();
                }
                Rc::new(RefCell::new(state))
            });
        let monitor = Rc::new(Monitor::with_state(self.clone(), handle, state));
        known.insert(key, Rc::downgrade(&monitor));
        monitor
    }

    pub(crate) fn native_owner(&self) -> (usize, std::rc::Weak<dyn std::any::Any>) {
        (self.index, self.factory.weak_native())
    }
}

struct DeviceState {
    adapter: Adapter,
    process: Cell<u64>,
    loss: DeviceLoss,
    presents: RefCell<PendingPresents>,
    gpu_thread_priority: Cell<i32>,
    frame_latency: Cell<u32>,
    trim_pending: RefCell<Option<BlitCompletion>>,
}

#[derive(Clone)]
pub struct Device(Rc<DeviceState>);

pub(crate) struct WeakDevice(Weak<DeviceState>);

impl WeakDevice {
    pub(crate) fn upgrade(&self) -> Option<Device> {
        self.0.upgrade().map(Device)
    }
}

impl Device {
    pub fn new(adapter: Adapter, renderer: &impl Renderer) -> Self {
        let backend = renderer.device_loss();
        let loss = adapter.loss_for_backend(backend.as_ref());
        Self(Rc::new(DeviceState {
            adapter,
            process: Cell::default(),
            loss,
            presents: RefCell::default(),
            gpu_thread_priority: Cell::default(),
            frame_latency: Cell::new(3),
            trim_pending: RefCell::default(),
        }))
    }

    pub(crate) fn set_process(&self, process: u64) {
        self.0.process.set(process);
    }

    pub(crate) fn process(&self) -> u64 {
        self.0.process.get()
    }

    pub fn adapter(&self) -> &Adapter {
        &self.0.adapter
    }

    pub(crate) fn downgrade(&self) -> WeakDevice {
        WeakDevice(Rc::downgrade(&self.0))
    }

    pub fn gpu_thread_priority(&self) -> i32 {
        self.0.gpu_thread_priority.get()
    }

    pub fn set_gpu_thread_priority(&self, priority: i32) -> Result<()> {
        if !(-7..=7).contains(&priority) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.gpu_thread_priority.set(priority);
        Ok(())
    }

    pub fn maximum_frame_latency(&self) -> u32 {
        self.0.frame_latency.get()
    }

    pub fn trim(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.check_renderer(renderer)?;
        renderer
            .submit_pending()
            .map_err(|error| self.render_error(error))?;
        if self
            .0
            .trim_pending
            .borrow()
            .as_ref()
            .is_some_and(|receipt| !receipt.is_complete())
        {
            return Ok(());
        }
        renderer
            .trim_resources()
            .map_err(|error| self.render_error(error))?;
        let completion = renderer
            .blit_completion()
            .map_err(|error| self.render_error(error))?;
        self.check_live()?;
        self.0.trim_pending.replace(completion);
        Ok(())
    }

    pub fn set_maximum_frame_latency(&self, latency: u32) -> Result<()> {
        if latency > 16 {
            return Err(Error::INVALID_CALL);
        }
        self.check_live()?;
        let latency = if latency == 0 { 3 } else { latency };
        if self.0.frame_latency.replace(latency) != latency {
            let change = self.presents().take_admission_change();
            if let Some(change) = change {
                change.complete();
            }
        }
        Ok(())
    }

    pub fn same_device(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn check_live(&self) -> Result<()> {
        if self.0.loss.is_lost() || !self.adapter().is_valid() {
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
        self.0.loss.backend()
    }

    pub(crate) fn check_backend(&self, backend: Option<&DeviceLoss>) -> Result<()> {
        self.check_live()?;
        match (self.backend(), backend) {
            (Some(own), Some(other)) if own.same_device(other) => Ok(()),
            (None, None) => Ok(()),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn presents(&self) -> std::cell::RefMut<'_, PendingPresents> {
        self.0.presents.borrow_mut()
    }

    pub(crate) fn loss(&self) -> &DeviceLoss {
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
    use super::*;
    use crate::graphics::{Clear, Draw, RenderError};

    #[derive(Default)]
    struct Cpu(Option<DeviceLoss>);
    impl Renderer for Cpu {
        fn device_loss(&self) -> Option<DeviceLoss> {
            self.0.clone()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            panic!("unexpected draw")
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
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
    fn withdrawing_an_adapter_wakes_its_waiters_without_losing_the_backend() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let entry = |luid| AdapterSnapshot::new(AdapterDesc::new(luid), vec![]);
        let registry = AdapterRegistry::new(vec![entry(1), entry(2)]).unwrap();
        let factory = registry.create_factory();
        let backend = DeviceLoss::default();
        let renderer = Cpu(Some(backend.clone()));
        let first = factory.enum_adapter(0).unwrap();
        let a = Device::new(first.clone(), &renderer);
        let b = Device::new(first.clone(), &renderer);
        let c = Device::new(factory.enum_adapter(1).unwrap(), &renderer);
        assert!(a.loss().same_device(b.loss()));
        assert!(!a.loss().same_device(c.loss()));
        let notified = Arc::new(AtomicBool::new(false));
        a.loss().on_loss({
            let notified = notified.clone();
            move || notified.store(true, Ordering::Relaxed)
        });
        registry.publish(vec![entry(2)]).unwrap();
        assert!(notified.load(Ordering::Relaxed));
        assert!(b.loss().is_lost());
        assert!(Device::new(first, &renderer).loss().is_lost());
        assert!(!backend.is_lost());
        assert!(c.check_renderer(&renderer).is_ok());
        backend.report_reason(DeviceLossReason::DriverInternal);
        assert_eq!(c.removal_reason(), Err(Error::DRIVER_INTERNAL_ERROR));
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

    fn output(luid: u64, handle: u64) -> MonitorDesc {
        MonitorDesc {
            adapter_luid: luid,
            handle,
            device_name: [0; 32],
            desktop_rect: [0, 0, 640, 480],
            attached_to_desktop: true,
            rotation: 1,
        }
    }

    #[test]
    fn registry_freezes_generations_and_keeps_the_default_adapter_first() {
        let render_only = AdapterSnapshot::new(AdapterDesc::new(2), vec![]);
        let primary =
            AdapterSnapshot::new(AdapterDesc::new(4), vec![output(4, 31)]).with_primary_output();
        let secondary = AdapterSnapshot::new(AdapterDesc::new(6), vec![output(6, 44)]);
        let registry = AdapterRegistry::new(vec![
            render_only.clone(),
            primary.clone(),
            secondary.clone(),
        ])
        .unwrap();
        let factory = registry.create_factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let monitor = adapter.enum_output(0).unwrap();
        assert!(Rc::ptr_eq(&monitor, &adapter.enum_output(0).unwrap()));
        assert!(adapter.same_object(&factory.enum_adapter1(0).unwrap()));
        assert_eq!(adapter.desc().luid, 4);
        assert!(matches!(
            factory.enum_adapter(1).unwrap().enum_output(0),
            Err(Error::NOT_FOUND)
        ));
        assert_eq!(factory.enum_adapter(2).unwrap().desc().luid, 6);
        registry
            .publish(vec![primary.clone(), render_only.clone(), secondary])
            .unwrap();
        assert!(factory.is_current());
        let allocated = registry.allocate_luid().unwrap();
        assert_eq!(allocated, 7);
        let mut changed = output(4, 31);
        changed.desktop_rect[2] = 800;
        let replaced =
            AdapterSnapshot::new(AdapterDesc::new(4), vec![changed]).with_primary_output();
        registry
            .publish(vec![replaced, render_only.clone()])
            .unwrap();
        assert!(!factory.is_current());
        assert_eq!(adapter.snapshot_monitor(31), Some(output(4, 31)));
        let current = factory.at_current_snapshot();
        assert!(current.is_current());
        assert_eq!(current.snapshot_generation(), 2);
        assert_eq!(
            current.enum_adapter(0).unwrap().snapshot_monitor(31),
            Some(changed)
        );
        registry.publish(vec![primary]).unwrap();
        assert_eq!(registry.create_factory().snapshot_generation(), 3);
        assert!(!factory.is_current());
        registry.publish(vec![render_only]).unwrap();
        assert_eq!(registry.create_factory().snapshot_generation(), 4);
        assert_eq!(registry.allocate_luid(), Ok(8));
    }

    #[test]
    fn invalid_snapshot_publication_preserves_the_previous_generation() {
        let entry = AdapterSnapshot::new(AdapterDesc::new(1), vec![output(1, 7)]);
        let registry = AdapterRegistry::new(vec![entry.clone()]).unwrap();
        let factory = registry.create_factory();
        let wrong_owner = AdapterSnapshot::new(AdapterDesc::new(1), vec![output(2, 7)]);
        let duplicated = AdapterSnapshot::new(AdapterDesc::new(1), vec![output(1, 7); 2]);
        let no_primary_output =
            AdapterSnapshot::new(AdapterDesc::new(1), vec![]).with_primary_output();
        for entries in [
            vec![wrong_owner],
            vec![duplicated],
            vec![entry.clone(), entry],
            vec![no_primary_output],
        ] {
            assert_eq!(registry.publish(entries), Err(Error::INVALID_CALL));
            assert!(factory.is_current());
        }
    }

    #[test]
    fn window_association_updates_only_after_the_host_applies_it() {
        let factory = Factory::new(Vec::new()).unwrap();
        assert_eq!(
            factory.make_window_association(Some(23), 8, |_, _| -> Result<()> {
                panic!("invalid flag")
            }),
            Err(Error::INVALID_CALL)
        );
        factory
            .make_window_association(Some(23), 2, |previous, next| {
                assert_eq!((previous, next), (None, Some((23, 2))));
                Ok::<(), Error>(())
            })
            .unwrap();
        assert_eq!(
            factory.make_window_association(Some(24), 0, |previous, next| {
                assert_eq!((previous, next), (Some(23), Some((24, 0))));
                Err(Error::NOT_CURRENTLY_AVAILABLE)
            }),
            Err(Error::NOT_CURRENTLY_AVAILABLE)
        );
        assert_eq!(factory.window_association(), Some((23, 2)));
        factory
            .make_window_association(Some(24), 1, |previous, next| {
                assert_eq!((previous, next), (Some(23), None));
                Ok::<(), Error>(())
            })
            .unwrap();
        assert_eq!(factory.window_association(), Some((24, 1)));
    }

    #[test]
    fn device_priority_and_latency_commit_only_legal_values() {
        let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
        let adapter = factory.enum_adapter(0).unwrap();
        let loss = DeviceLoss::default();
        let device = Device::new(adapter.clone(), &Cpu(Some(loss.clone())));
        let other = Device::new(adapter, &Cpu::default());
        assert_eq!(device.gpu_thread_priority(), 0);
        assert_eq!(device.maximum_frame_latency(), 3);
        for priority in [-7, 7] {
            assert_eq!(device.set_gpu_thread_priority(priority), Ok(()));
            assert_eq!(device.gpu_thread_priority(), priority);
        }
        assert_eq!(
            device.set_gpu_thread_priority(-8),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(device.gpu_thread_priority(), 7);
        for latency in 1..=16 {
            assert_eq!(device.set_maximum_frame_latency(latency), Ok(()));
            assert_eq!(device.clone().maximum_frame_latency(), latency);
        }
        assert_eq!(
            device.set_maximum_frame_latency(17),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(device.maximum_frame_latency(), 16);
        assert_eq!(other.maximum_frame_latency(), 3);
        assert_eq!(other.gpu_thread_priority(), 0);
        assert_eq!(device.set_maximum_frame_latency(0), Ok(()));
        assert_eq!(device.maximum_frame_latency(), 3);
        loss.report();
        assert_eq!(
            device.set_maximum_frame_latency(1),
            Err(Error::DEVICE_REMOVED)
        );
        assert_eq!(device.maximum_frame_latency(), 3);
    }

    #[test]
    fn output_claims_share_registry_state_and_survive_only_its_live_generation() {
        let desc = AdapterDesc::new(51);
        let first = AdapterSnapshot::new(desc, vec![output(51, 10)]);
        let registry = AdapterRegistry::new(vec![first.clone()]).unwrap();
        let a = registry.create_factory().enum_adapter(0).unwrap();
        let b = registry.create_factory().enum_adapter(0).unwrap();
        let ma = a.enum_output(0).unwrap();
        let mb = b.enum_output(0).unwrap();
        assert!(!Rc::ptr_eq(&ma, &mb));
        let g1 = Device::new(a, &Cpu::default());
        let g2 = Device::new(b, &Cpu::default());
        let foreign = AdapterRegistry::new(vec![first.clone()]).unwrap();
        let gd = Device::new(
            foreign.create_factory().enum_adapter(0).unwrap(),
            &Cpu::default(),
        );
        assert_eq!(ma.take_ownership(&gd, 1), Err(Error::INVALID_CALL));
        ma.take_ownership(&g1, 1).unwrap();
        assert_eq!(
            mb.take_ownership(&g2, 2),
            Err(Error::NOT_CURRENTLY_AVAILABLE)
        );
        let original_capture = mb.capture_generation().unwrap();
        let original_restriction = mb.presentation_restriction().unwrap();
        assert!(original_restriction.allows(10));

        let mut changed = output(51, 10);
        changed.desktop_rect[2] = 800;
        registry
            .publish(vec![AdapterSnapshot::new(desc, vec![changed])])
            .unwrap();
        let mc = registry
            .create_factory()
            .enum_adapter(0)
            .unwrap()
            .enum_output(0)
            .unwrap();
        assert_eq!(
            mc.take_ownership(&g2, 2),
            Err(Error::NOT_CURRENTLY_AVAILABLE)
        );
        assert_eq!(mb.adapter.snapshot_monitor(10), Some(output(51, 10)));
        assert!(original_capture.is_complete());
        assert!(original_restriction.allows(10));
        let current_capture = mc.capture_generation().unwrap();
        assert!(!current_capture.is_complete());

        registry
            .publish(vec![AdapterSnapshot::new(desc, vec![])])
            .unwrap();
        assert!(current_capture.is_complete());
        assert!(!original_restriction.allows(10));
        assert_eq!(
            mb.take_ownership(&g2, 2),
            Err(Error::NOT_CURRENTLY_AVAILABLE)
        );
        registry.publish(vec![first]).unwrap();
        let md = registry
            .create_factory()
            .enum_adapter(0)
            .unwrap()
            .enum_output(0)
            .unwrap();
        assert!(md.presentation_restriction().unwrap().allows(10));
        assert!(!original_restriction.allows(10));
        md.take_ownership(&g2, 2).unwrap();
        assert_eq!(
            mb.take_ownership(&g2, 2),
            Err(Error::NOT_CURRENTLY_AVAILABLE)
        );
        let weak = g2.downgrade();
        drop(g2);
        assert!(weak.upgrade().is_none());
        md.take_ownership(&g1, 1).unwrap();
    }
}
