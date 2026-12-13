use super::{
    Error, Host, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        BufferMapping, DeferredContext, MapMode, TextureMapping, VolumeMapping,
        texture::DeferredVolumeMapping,
    },
    graphics::Renderer,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub(super) context: u64,
    pub(super) resource: u64,
    pub(super) subresource: u32,
}

pub(super) struct Mapping {
    pub(super) address: u64,
    pub(super) native: Native,
}

pub(super) enum Native {
    Buffer(BufferMapping, u32),
    Texture(TextureMapping, u32),
    Volume(VolumeMapping),
    DeferredVolume(Rc<RefCell<DeferredContext>>, DeferredVolumeMapping),
}

impl Native {
    fn bytes(&mut self) -> &[u8] {
        match self {
            Self::Buffer(mapping, _) => {
                if mapping.bytes().is_some() {
                    mapping.bytes().unwrap()
                } else {
                    mapping.bytes_mut().unwrap()
                }
            }
            Self::Texture(mapping, _) => {
                if mapping.bytes().is_some() {
                    mapping.bytes().unwrap()
                } else {
                    mapping.bytes_mut().unwrap()
                }
            }
            Self::Volume(mapping) => {
                if mapping.bytes().is_some() {
                    mapping.bytes().unwrap()
                } else {
                    mapping.bytes_mut().unwrap()
                }
            }
            Self::DeferredVolume(_, mapping) => &mapping.bytes,
        }
    }

    pub(super) fn pitches(&self) -> [u32; 2] {
        match self {
            Self::Buffer(_, pitch) => [*pitch; 2],
            Self::Texture(mapping, depth_pitch) => [mapping.row_pitch(), *depth_pitch],
            Self::Volume(mapping) => [mapping.row_pitch(), mapping.slice_pitch()],
            Self::DeferredVolume(_, mapping) => mapping.pitches,
        }
    }

    fn unmap(self, host: &impl Host, address: u64) -> Result<()> {
        match self {
            Self::Buffer(mut mapping, _) => {
                if address != 0
                    && let Some(bytes) = mapping.bytes_mut()
                {
                    host.read(address, bytes)?;
                }
                mapping.unmap()
            }
            Self::Texture(mut mapping, _) => {
                if address != 0
                    && let Some(bytes) = mapping.bytes_mut()
                {
                    host.read(address, bytes)?;
                }
                mapping.unmap()
            }
            Self::Volume(mut mapping) => {
                if address != 0
                    && let Some(bytes) = mapping.bytes_mut()
                {
                    host.read(address, bytes)?;
                }
                mapping.unmap()
            }
            Self::DeferredVolume(context, mut mapping) => {
                host.read(address, &mut mapping.bytes)?;
                context.borrow_mut().record_volume_discard(mapping)
            }
        }
    }
}

impl Process {
    pub(super) async fn dxgi_map_surface(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        resource: u64,
        (texture, [mip, layer]): (&super::Texture2D, [u32; 2]),
        output: u64,
        flags: u32,
    ) -> Result<u64> {
        let mode = match flags {
            1 => MapMode::Read,
            2 => MapMode::Write,
            3 => MapMode::ReadWrite,
            6 => MapMode::WriteDiscard,
            _ => return Err(Error::INVALID_CALL),
        };
        let pointer = memory::pointer_bytes(host);
        memory::validate_output(host, output, 2 * pointer)?;
        let key = Key {
            context: resource,
            resource,
            subresource: 0,
        };
        if self.mappings.contains_key(&key) {
            return Err(Error::INVALID_CALL);
        }
        self.mappings
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut mapping = texture
            .device()
            .immediate_context()
            .map_texture_2d(renderer, texture, mip, layer, mode)
            .await
            .map_err(|err| {
                if err == Error::INVALID_ARGUMENT {
                    Error::INVALID_CALL
                } else {
                    err
                }
            })?;
        let pitch = i32::try_from(mapping.row_pitch()).map_err(|_| Error::INVALID_CALL)?;
        let writable = mode != MapMode::Read;
        let bytes = if writable {
            &*mapping.bytes_mut().unwrap()
        } else {
            mapping.bytes().unwrap()
        };
        let length = bytes.len();
        let address = host.allocate_mapping(bytes, writable)?;
        let result = (|| {
            memory::span(host, address, length)?;
            let mut data = [0; 16];
            data[..4].copy_from_slice(&pitch.to_le_bytes());
            data[pointer..2 * pointer].copy_from_slice(&address.to_le_bytes()[..pointer]);
            memory::bytes(host, output, &data[..2 * pointer])
        })();
        if let Err(error) = result {
            host.release_mapping(address);
            return Err(error);
        }
        self.mappings.insert(
            key,
            Mapping {
                address,
                native: Native::Texture(mapping, 0),
            },
        );
        Ok(0)
    }

    pub(super) fn dxgi_unmap_surface(
        &mut self,
        host: &mut impl Host,
        resource: u64,
    ) -> Result<u64> {
        self.unmap_key(
            host,
            Key {
                context: resource,
                resource,
                subresource: 0,
            },
        )
    }

    pub(super) async fn map(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        context_id: u64,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(5)?;
        let resource = host.interface(args[0])?;
        if !resource.interface.derives(super::Interface::Resource) {
            return Err(Error::INVALID_CALL);
        }
        self.map_native(
            host,
            renderer,
            context,
            Key {
                resource: resource.id,
                context: context_id,
                subresource: args.u32(1),
            },
            resource,
            (args.u32(2), args.u32(3), args[4], 2),
        )
        .await
    }

    pub(super) async fn d3d10_map(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: super::InterfaceRef,
        object: Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let (device, pitch_count, texture) = match object {
            Object::Buffer(buffer) => (buffer.device(), 0, false),
            Object::Texture2D(texture) => (
                texture.device(),
                usize::from(!texture.is_one_dimensional()),
                true,
            ),
            Object::Texture3D(texture) => (texture.device(), 2, true),
            _ => return Err(Error::INVALID_CALL),
        };
        args.count(if texture { 4 } else { 3 })?;
        let first = usize::from(texture);
        self.map_native(
            host,
            renderer,
            Object::Immediate(device.immediate_context()),
            Key {
                resource: reference.id,
                context: reference.id,
                subresource: if texture { args.u32(0) } else { 0 },
            },
            reference,
            (
                args.u32(first),
                args.u32(first + 1),
                args[first + 2],
                pitch_count,
            ),
        )
        .await
    }

    pub(super) fn d3d10_unmap(
        &mut self,
        host: &mut impl Host,
        reference: super::InterfaceRef,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let texture = reference.interface != super::Interface::D3d10Buffer;
        args.count(usize::from(texture))?;
        self.unmap_key(
            host,
            Key {
                resource: reference.id,
                context: reference.id,
                subresource: if texture { args.u32(0) } else { 0 },
            },
        )
    }

    async fn map_native(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        key: Key,
        resource: super::InterfaceRef,
        (map_mode, flags, output, pitch_count): (u32, u32, u64, usize),
    ) -> Result<u64> {
        let pointer = memory::pointer_bytes(host);
        let structure_size = pointer + pitch_count * 4;
        let opaque = output == 0 && resource.interface.derives(super::Interface::Resource);
        if !opaque {
            memory::validate_output(host, output, structure_size)?;
        }
        if self.mappings.contains_key(&key) {
            return Err(Error::INVALID_CALL);
        }
        let mode = match map_mode {
            1 => MapMode::Read,
            2 => MapMode::Write,
            3 => MapMode::ReadWrite,
            4 => MapMode::WriteDiscard,
            5 => MapMode::WriteNoOverwrite,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let nonblock = flags & 0x100000 != 0;
        if flags & !0x100000 != 0
            || nonblock && matches!(mode, MapMode::WriteDiscard | MapMode::WriteNoOverwrite)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.mappings
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut native = match (context, self.object(resource)?) {
            (Object::Immediate(context), Object::Buffer(buffer)) => {
                if key.subresource != 0 || opaque {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mapping = if nonblock {
                    context.try_map_buffer_with_renderer(renderer, buffer, mode)?
                } else {
                    context
                        .map_buffer_with_renderer(renderer, buffer, mode)
                        .await?
                };
                Native::Buffer(mapping, buffer.desc().byte_width)
            }
            (Object::Immediate(context), Object::Texture2D(texture)) => {
                let desc = texture.desc();
                if (desc.usage == crate::direct3d11::TextureUsage::Default) != opaque
                    || opaque && resource.interface == super::Interface::Texture1D
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mip = key.subresource % desc.mip_levels;
                let layer = key.subresource / desc.mip_levels;
                let mut mapping = context
                    .map_texture_2d_with_flags(renderer, texture, mip, layer, mode, nonblock)
                    .await?;
                let len = if let Some(bytes) = mapping.bytes() {
                    bytes.len()
                } else {
                    mapping.bytes_mut().unwrap().len()
                };
                Native::Texture(
                    mapping,
                    u32::try_from(len).map_err(|_| Error::OUT_OF_MEMORY)?,
                )
            }
            (Object::Immediate(context), Object::Texture3D(texture)) => {
                if (texture.desc().usage == crate::direct3d11::TextureUsage::Default) != opaque {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Native::Volume(
                    context
                        .map_texture_3d_with_flags(
                            renderer,
                            texture,
                            key.subresource,
                            mode,
                            nonblock,
                        )
                        .await?,
                )
            }
            (Object::Deferred(context), Object::Texture3D(texture)) => {
                if opaque {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let device = context.borrow().device();
                device.dxgi_device().check_renderer(renderer)?;
                let mapping = DeferredVolumeMapping::new(&device, texture, key.subresource, mode)?;
                Native::DeferredVolume(context, mapping)
            }
            _ => return Err(super::NOT_IMPLEMENTED),
        };
        if opaque {
            self.mappings.insert(key, Mapping { address: 0, native });
            return Ok(0);
        }
        let bytes = native.bytes();
        let address = host.allocate_mapping(bytes, mode != MapMode::Read)?;
        let length = bytes.len();
        let result = (|| {
            memory::span(host, address, length)?;
            let mut mapped = [0; 16];
            mapped[..pointer].copy_from_slice(&address.to_le_bytes()[..pointer]);
            for (field, pitch) in mapped[pointer..][..8]
                .chunks_exact_mut(4)
                .zip(native.pitches())
            {
                field.copy_from_slice(&pitch.to_le_bytes());
            }
            memory::bytes(host, output, &mapped[..structure_size])
        })();
        if let Err(error) = result {
            host.release_mapping(address);
            return Err(error);
        }
        self.mappings.insert(key, Mapping { address, native });
        Ok(0)
    }

    pub(super) fn unmap(
        &mut self,
        host: &mut impl Host,
        context: u64,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let resource = host.interface(args[0])?;
        self.object(resource)?;
        let key = Key {
            context,
            resource: resource.id,
            subresource: args.u32(1),
        };
        self.unmap_key(host, key)
    }

    fn unmap_key(&mut self, host: &mut impl Host, key: Key) -> Result<u64> {
        let mapping = self.mappings.remove(&key).ok_or(Error::INVALID_CALL)?;
        let result = mapping.native.unmap(host, mapping.address);
        if mapping.address != 0 {
            host.release_mapping(mapping.address);
        }
        result.map(|_| 0)
    }

    pub(super) fn release_orphaned_mappings(&mut self, host: &mut impl Host) {
        self.canvas.tables.release_pending(host);
        self.borrowed_mappings.retain(|id, address| {
            if self.entries.contains_key(id) {
                true
            } else {
                host.release_mapping(*address);
                false
            }
        });
        self.dxgi_dcs.retain(|id, _| self.entries.contains_key(id));
        self.mappings.retain(|key, mapping| {
            if !self.entries.contains_key(&key.resource) || !self.entries.contains_key(&key.context)
            {
                if mapping.address != 0 {
                    host.release_mapping(mapping.address);
                }
                false
            } else {
                true
            }
        });
    }
}
