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
    subresource: u32,
}

pub(super) struct Mapping {
    pub(super) address: u64,
    native: Native,
}

enum Native {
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

    fn pitches(&self) -> [u32; 2] {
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
                if let Some(bytes) = mapping.bytes_mut() {
                    host.read(address, bytes)?;
                }
                mapping.unmap()
            }
            Self::Texture(mut mapping, _) => {
                if let Some(bytes) = mapping.bytes_mut() {
                    host.read(address, bytes)?;
                }
                mapping.unmap()
            }
            Self::Volume(mut mapping) => {
                if let Some(bytes) = mapping.bytes_mut() {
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
        let key = Key {
            resource: resource.id,
            context: context_id,
            subresource: args.u32(1),
        };
        let pointer = memory::pointer_bytes(host);
        memory::validate_output(host, args[4], pointer + 8)?;
        if self.mappings.contains_key(&key)
            || !resource.interface.derives(super::Interface::Resource)
        {
            return Err(Error::INVALID_CALL);
        }
        let mode = match args.u32(2) {
            1 => MapMode::Read,
            2 => MapMode::Write,
            3 => MapMode::ReadWrite,
            4 => MapMode::WriteDiscard,
            5 => MapMode::WriteNoOverwrite,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let nonblock = args.u32(3) & 0x100000 != 0;
        if args.u32(3) & !0x100000 != 0
            || nonblock && matches!(mode, MapMode::WriteDiscard | MapMode::WriteNoOverwrite)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.mappings
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut native = match (context, self.object(resource)?) {
            (Object::Immediate(context), Object::Buffer(buffer)) => {
                if key.subresource != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mapping = if nonblock {
                    context.device().dxgi_device().check_renderer(renderer)?;
                    context.map_buffer(buffer, mode)?
                } else {
                    context
                        .map_buffer_with_renderer(renderer, buffer, mode)
                        .await?
                };
                Native::Buffer(mapping, buffer.desc().byte_width)
            }
            (Object::Immediate(context), Object::Texture2D(texture)) => {
                let desc = texture.desc();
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
            (Object::Immediate(context), Object::Texture3D(texture)) => Native::Volume(
                context
                    .map_texture_3d_with_flags(renderer, texture, key.subresource, mode, nonblock)
                    .await?,
            ),
            (Object::Deferred(context), Object::Texture3D(texture)) => {
                let device = context.borrow().device();
                device.dxgi_device().check_renderer(renderer)?;
                let mapping = DeferredVolumeMapping::new(&device, texture, key.subresource, mode)?;
                Native::DeferredVolume(context, mapping)
            }
            _ => return Err(super::NOT_IMPLEMENTED),
        };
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
            memory::bytes(host, args[4], &mapped[..pointer + 8])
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
        let mapping = self.mappings.remove(&key).ok_or(Error::INVALID_CALL)?;
        let result = mapping.native.unmap(host, mapping.address);
        host.release_mapping(mapping.address);
        result.map(|_| 0)
    }

    pub(super) fn release_orphaned_mappings(&mut self, host: &mut impl Host) {
        self.mappings.retain(|key, mapping| {
            if !self.entries.contains_key(&key.resource) || !self.entries.contains_key(&key.context)
            {
                host.release_mapping(mapping.address);
                false
            } else {
                true
            }
        });
    }
}
