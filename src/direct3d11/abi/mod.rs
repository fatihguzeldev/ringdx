use super::{
    Buffer, CommandList, DeferredContext, Device, Error, ImmediateContext, Result, Texture2D,
};
use crate::{
    dxgi,
    graphics::{PointerWidth, Renderer},
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use super::creation::CreatedSwapChain;

mod bindings;
mod creation;
mod interfaces;
mod invoke;
mod mapping;
mod memory;
mod queries;
mod shaders;
mod textures;
mod uav;

pub use interfaces::{ContextMethod, DeviceMethod, Interface, SwapChainMethod};

const POINTER: Error = Error(0x8000_4003);
const NO_INTERFACE: Error = Error(0x8000_4002);
const NOT_IMPLEMENTED: Error = Error(0x8000_4001);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct InterfaceRef {
    id: u64,
    interface: Interface,
}

impl InterfaceRef {
    pub fn interface(self) -> Interface {
        self.interface
    }
}

pub enum Value<'a> {
    Interface(Option<InterfaceRef>),
    Bytes(&'a [u8]),
}

pub struct Write<'a> {
    pub address: u64,
    pub value: Value<'a>,
}

pub trait Host {
    fn pointer_width(&self) -> PointerWidth;
    fn validate_read(&self, address: u64, len: usize) -> Result<()>;
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()>;
    fn interface(&self, address: u64) -> Result<InterfaceRef>;

    /// Validate all destinations and materialize interface pointers before writing any bytes.
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()>;

    fn allocate_mapping(&mut self, _bytes: &[u8], _writable: bool) -> Result<u64> {
        Err(NOT_IMPLEMENTED)
    }

    fn release_mapping(&mut self, _address: u64) {}

    fn window_extent(&self, _handle: u64) -> Result<[u32; 2]> {
        Err(Error::INVALID_CALL)
    }
}

#[derive(Clone)]
enum Object {
    Factory(dxgi::Factory),
    Adapter(dxgi::Adapter),
    Device(Device),
    Immediate(ImmediateContext),
    Deferred(Rc<RefCell<DeferredContext>>),
    SwapChain(Rc<RefCell<CreatedSwapChain>>),
    Buffer(Buffer),
    Texture2D(Texture2D),
    Texture3D(super::Texture3D),
    RenderTarget(super::RenderTargetView),
    DepthStencil(super::DepthStencilView),
    TextureSrv(super::ShaderResourceView),
    BufferSrv(super::BufferShaderResourceView),
    BufferUav(super::BufferUnorderedAccessView),
    CommandList(CommandList),
    Query(queries::Query),
    Shader(shaders::Shader),
    InputLayout(super::InputLayout),
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Identity {
    Device(usize),
    Immediate(usize),
    Buffer(usize),
}

impl Object {
    fn primary(&self) -> Interface {
        match self {
            Self::Factory(_) => Interface::DxgiFactory1,
            Self::Adapter(_) => Interface::DxgiAdapter1,
            Self::Device(_) => Interface::Device,
            Self::Immediate(_) | Self::Deferred(_) => Interface::DeviceContext,
            Self::SwapChain(_) => Interface::DxgiSwapChain,
            Self::Buffer(_) => Interface::Buffer,
            Self::Texture2D(texture)
                if matches!(
                    texture.dimension(),
                    crate::graphics::modern::TextureDimension::D1
                        | crate::graphics::modern::TextureDimension::D1Array
                ) =>
            {
                Interface::Texture1D
            }
            Self::Texture2D(_) => Interface::Texture2D,
            Self::Texture3D(_) => Interface::Texture3D,
            Self::RenderTarget(_) => Interface::RenderTargetView,
            Self::DepthStencil(_) => Interface::DepthStencilView,
            Self::TextureSrv(_) | Self::BufferSrv(_) => Interface::ShaderResourceView,
            Self::BufferUav(_) => Interface::UnorderedAccessView,
            Self::CommandList(_) => Interface::CommandList,
            Self::Query(query) => query.interface(),
            Self::Shader(shader) => shader.interface(),
            Self::InputLayout(_) => Interface::InputLayout,
        }
    }

    fn vtable(&self, requested: Interface) -> Option<Interface> {
        let primary = self.primary();
        if primary.derives(requested) {
            Some(primary)
        } else if matches!(self, Self::Device(_)) && Interface::DxgiDevice.derives(requested) {
            Some(Interface::DxgiDevice)
        } else {
            None
        }
    }

    fn identity(&self) -> Option<Identity> {
        match self {
            Self::Device(device) => Some(Identity::Device(Rc::as_ptr(&device.1) as usize)),
            Self::Immediate(context) => Some(Identity::Immediate(Rc::as_ptr(&context.1) as usize)),
            Self::Buffer(buffer) => Some(Identity::Buffer(Rc::as_ptr(&buffer.1) as usize)),
            _ => None,
        }
    }

    fn same_object(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Factory(a), Self::Factory(b)) => a.same_object(b),
            (Self::Adapter(a), Self::Adapter(b)) => a.same_object(b),
            (Self::Deferred(a), Self::Deferred(b)) => Rc::ptr_eq(a, b),
            (Self::SwapChain(a), Self::SwapChain(b)) => Rc::ptr_eq(a, b),
            (Self::Texture2D(a), Self::Texture2D(b)) => a.same_object(b),
            (Self::Texture3D(a), Self::Texture3D(b)) => a.same_object(b),
            (Self::RenderTarget(a), Self::RenderTarget(b)) => a.same_object(b),
            (Self::DepthStencil(a), Self::DepthStencil(b)) => a.same_object(b),
            (Self::TextureSrv(a), Self::TextureSrv(b)) => a.same_object(b),
            (Self::BufferSrv(a), Self::BufferSrv(b)) => a.same_object(b),
            (Self::BufferUav(a), Self::BufferUav(b)) => a.same_object(b),
            (Self::CommandList(a), Self::CommandList(b)) => a.same_object(b),
            (Self::Query(a), Self::Query(b)) => a.same_object(b),
            (Self::Shader(a), Self::Shader(b)) => a.same_object(b),
            (Self::InputLayout(a), Self::InputLayout(b)) => a.same_object(b),
            _ => false,
        }
    }
}

struct Entry {
    object: Object,
    refs: u32,
}

pub struct Process {
    factory: dxgi::Factory,
    entries: HashMap<u64, Entry>,
    identities: HashMap<Identity, u64>,
    unindexed: Vec<u64>,
    mappings: HashMap<mapping::Key, mapping::Mapping>,
}

impl Process {
    pub fn new(factory: dxgi::Factory) -> Self {
        Self {
            factory,
            entries: HashMap::new(),
            identities: HashMap::new(),
            unindexed: Vec::new(),
            mappings: HashMap::new(),
        }
    }

    fn export(&mut self, object: Object, interface: Interface) -> Result<InterfaceRef> {
        let vtable = object.vtable(interface).ok_or(NO_INTERFACE)?;
        let identity = object.identity();
        let existing = match identity {
            Some(key) => self.identities.get(&key).copied(),
            None => self
                .unindexed
                .iter()
                .copied()
                .find(|id| object.same_object(&self.entries[id].object)),
        };
        let id = match existing {
            Some(id) => {
                let entry = self.entries.get_mut(&id).ok_or(NO_INTERFACE)?;
                entry.refs = entry.refs.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
                id
            }
            None => {
                use std::sync::atomic::{AtomicU64, Ordering};
                static LAST_ID: AtomicU64 = AtomicU64::new(0);
                let id = LAST_ID
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                    .map_err(|_| Error::OUT_OF_MEMORY)?
                    + 1;
                self.entries
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                if let Some(key) = identity {
                    self.identities
                        .try_reserve(1)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    self.identities.insert(key, id);
                } else {
                    self.unindexed
                        .try_reserve(1)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    self.unindexed.push(id);
                }
                self.entries.insert(id, Entry { object, refs: 1 });
                id
            }
        };
        Ok(InterfaceRef {
            id,
            interface: vtable,
        })
    }

    fn object(&self, reference: InterfaceRef) -> Result<&Object> {
        let entry = self.entries.get(&reference.id).ok_or(POINTER)?;
        if entry.object.vtable(reference.interface) == Some(reference.interface) {
            Ok(&entry.object)
        } else {
            Err(NO_INTERFACE)
        }
    }

    fn release(&mut self, reference: InterfaceRef) -> Result<u32> {
        self.object(reference)?;
        let entry = self.entries.get_mut(&reference.id).ok_or(POINTER)?;
        entry.refs -= 1;
        if entry.refs != 0 {
            return Ok(entry.refs);
        }
        if let Some(identity) = entry.object.identity() {
            self.identities.remove(&identity);
        } else if let Some(index) = self.unindexed.iter().position(|id| *id == reference.id) {
            self.unindexed.swap_remove(index);
        }
        self.entries.remove(&reference.id);
        Ok(0)
    }

    fn publish(&mut self, host: &mut impl Host, writes: &[Write<'_>]) -> Result<()> {
        if let Err(error) = host.publish(writes) {
            for write in writes {
                if let Value::Interface(Some(reference)) = write.value {
                    self.release(reference)?;
                }
            }
            return Err(error);
        }
        Ok(())
    }

    fn output(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Object,
        interface: Interface,
    ) -> Result<()> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = self.export(object, interface)?;
        self.publish(
            host,
            &[Write {
                address,
                value: Value::Interface(Some(reference)),
            }],
        )
    }

    fn output_optional(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Option<Object>,
        interface: Interface,
    ) -> Result<u64> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = object
            .map(|object| self.export(object, interface))
            .transpose()?;
        self.publish(
            host,
            &[Write {
                address,
                value: Value::Interface(reference),
            }],
        )?;
        Ok(0)
    }

    fn get(&self, host: &impl Host, address: u64, interface: Interface) -> Result<Object> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        if !reference.interface.derives(interface) {
            return Err(NO_INTERFACE);
        }
        Ok(self.object(reference)?.clone())
    }

    pub fn create_dxgi_factory(
        &mut self,
        host: &mut impl Host,
        iid: u64,
        output: u64,
    ) -> Result<()> {
        let requested = memory::iid(host, iid)?;
        self.output(
            host,
            output,
            Object::Factory(self.factory.clone()),
            requested,
        )
    }

    pub async fn invoke(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        address: u64,
        slot: u32,
        arguments: &[u64],
    ) -> Result<u64> {
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        let object = self.object(reference)?.clone();
        if slot >= reference.interface.slots() {
            return Err(NO_INTERFACE);
        }
        let args = memory::Arguments::new(arguments);
        match slot {
            0 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                self.output(host, args[1], object, iid)?;
                Ok(0)
            }
            1 => {
                args.count(0)?;
                self.export(object, reference.interface)?;
                Ok(u64::from(self.entries[&reference.id].refs))
            }
            2 => {
                args.count(0)?;
                let remaining = self.release(reference)?;
                if remaining == 0 && !self.mappings.is_empty() {
                    self.release_mappings(host, reference.id);
                }
                Ok(u64::from(remaining))
            }
            _ => {
                self.invoke_method(host, renderer, reference, object, slot, args)
                    .await
            }
        }
    }
}

#[cfg(test)]
mod tests;
