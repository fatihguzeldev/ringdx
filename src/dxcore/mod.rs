//! DXCore uses the live DXGI session. Only a list or an adapter freezes a snapshot.

use crate::dxgi::{self, AdapterClass, Error, Result};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

mod notification;
pub(crate) use notification::Notification;
mod properties;
#[cfg(test)]
mod tests;

/// Windows GUIDs in guest byte order.
pub type Attribute = [u8; 16];
pub const D3D11_GRAPHICS: Attribute =
    *b"\x6b\x86\x47\x8c\x83\x75\x0d\x45\xf0\xf0\x6b\xad\xa8\x95\xaf\x4b";
pub const D3D12_GRAPHICS: Attribute =
    *b"\x4d\xce\x9e\x0c\x6e\x2f\x01\x4f\x8c\x96\xe8\x9e\x33\x1b\x47\xb1";
pub const D3D12_CORE_COMPUTE: Attribute =
    *b"\x00\x28\x8e\x24\x93\xa7\x24\x47\xab\xaa\x23\xa6\xde\x1b\xe0\x90";
pub const GPU: Attribute = *b"\x19\xb2\x9e\xb6\xed\x3d\x64\x44\x97\x9f\xa0\x0b\xd4\x68\x70\x06";

#[derive(Clone)]
pub struct Factory(Source);

#[derive(Clone)]
enum Source {
    Session(dxgi::AdapterRegistry),
    Fixed(dxgi::Factory),
}

impl Factory {
    pub fn new(source: &dxgi::Factory) -> Self {
        Self(match source.registry() {
            Some(registry) => Source::Session(registry.clone()),
            None => Source::Fixed(source.clone()),
        })
    }

    pub(crate) fn weak_native(&self) -> Weak<dyn Any> {
        match &self.0 {
            Source::Session(registry) => registry.weak_native(),
            Source::Fixed(factory) => factory.weak_native(),
        }
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.weak_native().ptr_eq(&other.weak_native())
    }

    fn current(&self) -> dxgi::Factory {
        match &self.0 {
            Source::Session(registry) => registry.current_window_factory(),
            Source::Fixed(factory) => factory.clone(),
        }
    }

    pub fn adapter_by_luid(&self, luid: u64) -> Result<Adapter> {
        let result = match &self.0 {
            Source::Session(registry) => registry.adapter_with_luid(luid),
            Source::Fixed(factory) => factory.adapter_with_luid(luid),
        };
        match result {
            Err(Error::NOT_FOUND) => Err(Error::INVALID_ARGUMENT),
            other => other.map(Adapter),
        }
    }

    pub fn create_adapter_list(&self, attributes: &[Attribute]) -> Result<AdapterList> {
        if attributes.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        // Duplicate requests do not enlarge the filter kept by a frozen list.
        let mask = attributes
            .iter()
            .fold(0, |mask, id| mask | attribute_bit(id));
        self.list(Filter::All(mask))
    }

    pub fn create_adapter_list_by_workload(
        &self,
        workload: u32,
        runtimes: u32,
        hardware: u32,
    ) -> Result<AdapterList> {
        if workload > 3 || runtimes & !3 != 0 || hardware & !15 != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut mask = 0;
        if hardware == 0 || hardware & 1 != 0 {
            if workload == 0 && (runtimes == 0 || runtimes & 1 != 0) {
                mask |= attribute_bit(&D3D11_GRAPHICS);
            }
            if runtimes == 0 || runtimes & 2 != 0 {
                mask |= match workload {
                    0 => attribute_bit(&D3D12_GRAPHICS),
                    1 => attribute_bit(&D3D12_CORE_COMPUTE),
                    _ => 0,
                };
            }
        }
        self.list(Filter::Any(mask))
    }

    fn list(&self, filter: Filter) -> Result<AdapterList> {
        let current = self.current();
        let mut members = Vec::new();
        members
            .try_reserve_exact(current.adapter_count() as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for index in 0..current.adapter_count() {
            let adapter = Adapter(current.enum_adapter(index)?);
            if filter.matches(adapter.0.desc1()) {
                members.push(adapter);
            }
        }
        let state = Rc::new(ListState {
            factory: self.clone(),
            members: RefCell::new(members),
            stale: Cell::new(false),
        });
        let weak = Rc::downgrade(&state);
        let observer = match &self.0 {
            Source::Session(registry) => Some(registry.observe_snapshot(move || {
                if let Some(list) = weak.upgrade()
                    && !list.stale.get()
                {
                    list.stale.set(list.changed(filter));
                }
            })?),
            Source::Fixed(_) => None,
        };
        Ok(AdapterList {
            state,
            _observer: observer,
        })
    }

    pub(crate) fn observe(&self, changed: impl Fn() + 'static) -> Result<Rc<dyn Fn()>> {
        match &self.0 {
            Source::Session(registry) => registry.observe_adapters(changed),
            Source::Fixed(_) => Ok(Rc::new(changed)),
        }
    }
}

const fn attribute_bit(id: &Attribute) -> u8 {
    match *id {
        D3D11_GRAPHICS => 1,
        D3D12_GRAPHICS => 2,
        D3D12_CORE_COMPUTE => 4,
        GPU => 8,
        _ => 128,
    }
}

#[derive(Clone, Copy)]
enum Filter {
    All(u8),
    Any(u8),
}

impl Filter {
    fn matches(self, metadata: &dxgi::AdapterMetadata) -> bool {
        let found = Adapter::attributes(metadata);
        match self {
            Self::All(mask) => found & mask == mask,
            Self::Any(mask) => found & mask != 0,
        }
    }
}

#[derive(Clone)]
pub struct Adapter(dxgi::Adapter);

impl Adapter {
    pub fn dxgi_adapter(&self) -> &dxgi::Adapter {
        &self.0
    }

    pub fn factory(&self) -> Factory {
        Factory::new(self.0.parent())
    }

    pub fn is_valid(&self) -> bool {
        self.0.is_valid()
    }

    fn attributes(meta: &dxgi::AdapterMetadata) -> u8 {
        let mut mask = 0;
        if meta.supports_d3d11_graphics {
            mask |= attribute_bit(&D3D11_GRAPHICS);
        }
        if meta.supports_d3d12_graphics {
            mask |= attribute_bit(&D3D12_GRAPHICS);
        }
        if meta.supports_d3d12_compute {
            mask |= attribute_bit(&D3D12_CORE_COMPUTE);
        }
        if mask != 0 {
            mask |= attribute_bit(&GPU);
        }
        mask
    }

    pub fn is_attribute_supported(&self, id: &Attribute) -> bool {
        Self::attributes(self.0.desc1()) & attribute_bit(id) != 0
    }

    fn preferred(&self, preference: u32) -> bool {
        match preference {
            0 => self.0.desc1().class == AdapterClass::Hardware,
            _ => self.0.preferred(preference),
        }
    }
}

#[derive(Clone)]
pub struct AdapterList {
    state: Rc<ListState>,
    _observer: Option<Rc<dyn Fn()>>,
}

struct ListState {
    factory: Factory,
    members: RefCell<Vec<Adapter>>,
    stale: Cell<bool>,
}

impl ListState {
    fn changed(&self, filter: Filter) -> bool {
        let members = self.members.borrow();
        if members.iter().any(|a| !a.is_valid()) {
            return true;
        }
        // No member was removed. Only a new matching member can change the count.
        matches!(&self.factory.0, Source::Session(registry)
            if registry.count_matching(|metadata| filter.matches(metadata)) > members.len())
    }
}

impl AdapterList {
    pub(crate) fn weak_native(&self) -> Weak<dyn Any> {
        Rc::<ListState>::downgrade(&self.state)
    }

    pub fn factory(&self) -> &Factory {
        &self.state.factory
    }

    pub fn adapter_count(&self) -> u32 {
        self.state.members.borrow().len() as u32
    }

    pub fn adapter(&self, index: u32) -> Result<Adapter> {
        let members = self.state.members.borrow();
        let adapter = members.get(index as usize).ok_or(Error::INVALID_ARGUMENT)?;
        adapter.0.check_live()?;
        Ok(adapter.clone())
    }

    pub fn is_stale(&self) -> bool {
        self.state.stale.get()
    }

    pub fn is_preference_supported(preference: u32) -> bool {
        preference <= 2
    }

    pub fn sort(&self, preferences: &[u32]) -> Result<()> {
        if preferences.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.state.members.borrow_mut().sort_by(|a, b| {
            preferences
                .iter()
                .map(|&p| b.preferred(p).cmp(&a.preferred(p)))
                .find(|ordering| !ordering.is_eq())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(())
    }
}
