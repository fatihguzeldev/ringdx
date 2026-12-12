//! Logical COM references for a single guest process; Ring3 owns the ABI pointers and vtables.
use super::*;
use crate::{graphics::PointerWidth, shaders::ShaderStage};
use std::collections::HashMap;
mod description;
mod interface;
pub use interface::Interface;
mod resources;
mod state;

pub const NO_INTERFACE: Error = Error(0x8000_4002);

/// Stable across repeated getters, including while a device binding keeps the underlying object alive.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ObjectId {
    device: u64,
    instance: u64,
    subresource: u64,
    interface: Interface,
}
impl ObjectId {
    pub fn interface(self) -> Interface {
        self.interface
    }
}

enum Object {
    Factory(Factory),
    Device(Box<Device>),
    Device9On12,
    ImplicitChain { _back_buffer: Surface },
    Chain(SwapChain),
    Volume(usize),
    Mono(mono::MonoSurface),
    Surface(Surface),
    Texture(Texture),
    Buffer(Buffer),
    Shader(Shader),
    Declaration(Declaration),
    Block(StateBlock),
    Event(EventQuery),
    Timer(TimerQuery),
}
struct Entry {
    object: Object,
    parent: Option<ObjectId>,
    count: u32,
}
pub struct Objects {
    process: u64,
    entries: HashMap<ObjectId, Entry>,
}
impl Objects {
    pub fn new(process: u64) -> Self {
        Self {
            process,
            entries: HashMap::new(),
        }
    }
    fn entry(&self, id: ObjectId) -> Result<&Entry> {
        self.entries.get(&id).ok_or(Error::INVALID_CALL)
    }
    fn add(&mut self, id: ObjectId, parent: Option<ObjectId>, object: Object) -> Result<ObjectId> {
        if self.entries.contains_key(&id) {
            self.add_ref(id)?;
        } else {
            self.entries
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            if let Some(owner) = parent {
                self.add_ref(owner)?;
            }
            self.entries.insert(
                id,
                Entry {
                    object,
                    parent,
                    count: 1,
                },
            );
        }
        Ok(id)
    }
    pub fn add_ref(&mut self, id: ObjectId) -> Result<u32> {
        let e = self.entries.get_mut(&id).ok_or(Error::INVALID_CALL)?;
        e.count = e.count.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        Ok(e.count)
    }
    pub fn release(&mut self, id: ObjectId) -> Result<u32> {
        let entry = self.entries.get_mut(&id).ok_or(Error::INVALID_CALL)?;
        entry.count -= 1;
        if entry.count != 0 {
            return Ok(entry.count);
        }
        // Parents only point towards the factory, so a device never owns its guest references.
        let parent = entry.parent;
        self.entries.remove(&id);
        if let Some(parent) = parent {
            self.release(parent)?;
        }
        Ok(0)
    }
    pub fn query_interface(&mut self, id: ObjectId, iid: &[u8; 16]) -> Result<ObjectId> {
        let entry = self.entry(id)?;
        if id.interface == Interface::Device9On12 && *iid != Interface::Device9On12.iid() {
            let owner = entry.parent.ok_or(NO_INTERFACE)?;
            return self.query_interface(owner, iid);
        }
        if *iid == Interface::Device9On12.iid() {
            let owner = self.owning_device(id).map_err(|_| NO_INTERFACE)?;
            if !matches!(
                id.interface,
                Interface::Device9 | Interface::Device9Ex | Interface::Device9On12
            ) || self.device(owner)?.on12_queue().is_err()
            {
                return Err(NO_INTERFACE);
            }
            return self.add(
                ObjectId {
                    interface: Interface::Device9On12,
                    ..owner
                },
                Some(owner),
                Object::Device9On12,
            );
        }
        if !id.interface.recognizes(iid) {
            return Err(NO_INTERFACE);
        }
        self.add_ref(id)?;
        Ok(id)
    }
    pub fn export_factory(&mut self, factory: Factory) -> Result<ObjectId> {
        if let Some(id) = self.entries.iter().find_map(|(id, e)| match &e.object {
            Object::Factory(f) if f.same_object(&factory) => Some(*id),
            _ => None,
        }) {
            self.add_ref(id)?;
            return Ok(id);
        }
        let interface = match factory.version() {
            Version::D3d8 => Interface::Factory8,
            Version::D3d9 => Interface::Factory9,
            Version::D3d9Ex => Interface::Factory9Ex,
        };
        self.add(
            ObjectId {
                device: 0,
                instance: new_id()?,
                subresource: 0,
                interface,
            },
            None,
            Object::Factory(factory),
        )
    }
    pub fn factory(&self, id: ObjectId) -> Result<&Factory> {
        match &self.entry(id)?.object {
            Object::Factory(f) => Ok(f),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub(crate) fn process_id(&self) -> u64 {
        self.process
    }
    pub(crate) fn resource9(&self, id: ObjectId) -> Result<ResourceRef<'_>> {
        match &self.entry(id)?.object {
            Object::Surface(s) => Ok(ResourceRef::Surface(s)),
            Object::Buffer(b) => Ok(ResourceRef::Buffer(b)),
            Object::Texture(t) => Ok(ResourceRef::Texture(t)),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn device9_on12(&self, id: ObjectId) -> Result<&Device> {
        if id.interface != Interface::Device9On12 {
            return Err(NO_INTERFACE);
        }
        self.device(self.owning_device(id)?)
    }
    pub fn device(&self, id: ObjectId) -> Result<&Device> {
        match &self.entry(id)?.object {
            Object::Device(d) => Ok(d),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn device_mut(&mut self, id: ObjectId) -> Result<&mut Device> {
        match &mut self.entries.get_mut(&id).ok_or(Error::INVALID_CALL)?.object {
            Object::Device(d) => Ok(d),
            _ => Err(Error::INVALID_CALL),
        }
    }
    fn owning_device(&self, mut id: ObjectId) -> Result<ObjectId> {
        loop {
            let e = self.entry(id)?;
            if matches!(e.object, Object::Device(_)) {
                return Ok(id);
            }
            id = e.parent.ok_or(Error::INVALID_CALL)?;
        }
    }
    pub fn get_device(&mut self, child: ObjectId) -> Result<ObjectId> {
        let parent = self.entry(child)?.parent.ok_or(Error::INVALID_CALL)?;
        let device = self.owning_device(parent)?;
        self.add_ref(device)?;
        Ok(device)
    }
    pub fn get_direct3d(&mut self, device: ObjectId) -> Result<ObjectId> {
        self.device(device)?;
        let factory = self.entry(device)?.parent.ok_or(Error::INVALID_CALL)?;
        self.add_ref(factory)?;
        Ok(factory)
    }
    /// Consumes the native presentation structure synchronously and publishes its normalized fields on success.
    #[allow(clippy::too_many_arguments)]
    pub fn create_device(
        &mut self,
        factory: ObjectId,
        thread: u64,
        creation: DeviceCreation,
        pointers: PointerWidth,
        params: &mut [u8],
        client_size: [u32; 2],
        fullscreen: Option<&[u8]>,
    ) -> Result<ObjectId> {
        let f = self.factory(factory)?;
        let len = abi::PresentLayout::new(f.version(), pointers).size();
        let out = params.get_mut(..len).ok_or(Error::INVALID_CALL)?;
        let mut staged = [0u8; 64];
        staged[..len].copy_from_slice(out);
        let device = f.create_device_from_parameters(
            thread,
            self.process,
            creation,
            pointers,
            &mut staged[..len],
            client_size,
            fullscreen,
        )?;
        let interface = match device.version() {
            Version::D3d8 => Interface::Device8,
            Version::D3d9 => Interface::Device9,
            Version::D3d9Ex => Interface::Device9Ex,
        };
        let id = ObjectId {
            device: device.id(),
            instance: device.id(),
            subresource: 0,
            interface,
        };
        self.add(id, Some(factory), Object::Device(Box::new(device)))?;
        out.copy_from_slice(&staged[..len]);
        Ok(id)
    }
    fn child(
        &mut self,
        parent: ObjectId,
        instance: u64,
        interface: Interface,
        object: Object,
    ) -> Result<ObjectId> {
        self.add(
            ObjectId {
                device: parent.device,
                instance,
                interface,
                subresource: 0,
            },
            Some(parent),
            object,
        )
    }
}

#[cfg(test)]
mod tests;
