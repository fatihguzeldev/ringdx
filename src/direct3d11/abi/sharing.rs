use super::{
    Device, Error, Host, InterfaceRef, Object, Process, Result, TextureStorage,
    memory::{self, Arguments},
};
use crate::direct3d::programmed::SharedToken;

impl Process {
    pub(super) fn open_shared_resource(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let iid = memory::iid(host, args[1])?;
        if device.2.d3d10.is_some() && super::d3d10::project(iid, false) != iid {
            return Err(super::NO_INTERFACE);
        }
        memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
        let token = SharedToken(args[0]);
        let texture =
            match self
                .shared_textures
                .open_for_process(device, token, Some(self.process_id))?
            {
                Some(texture) => texture,
                None => device.open_shared_resource(
                    host.legacy_shared_resources()
                        .ok_or(Error::INVALID_ARGUMENT)?,
                    token,
                )?,
            };
        self.output(host, args[2], Object::Texture2D(texture), iid)?;
        Ok(0)
    }

    pub(super) fn dxgi_resource_call(
        &mut self,
        host: &mut impl Host,
        reference: InterfaceRef,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            6 | 7 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                let device = match object {
                    Object::Buffer(buffer) => buffer.device(),
                    Object::Texture2D(texture) => texture.device(),
                    Object::Texture3D(texture) => texture.device(),
                    _ => unreachable!(),
                };
                self.output(host, args[1], Object::Device(device), iid)?;
                Ok(0)
            }
            8 => {
                args.count(1)?;
                let handle = match object {
                    Object::Texture2D(texture) => texture.shared_token(),
                    _ => None,
                }
                .ok_or(Error::INVALID_CALL)?;
                memory::bytes(
                    host,
                    args[0],
                    &handle.0.to_le_bytes()[..memory::pointer_bytes(host)],
                )
            }
            9 => {
                args.count(1)?;
                let (bind, read_only, back_buffer, shared) = match object {
                    Object::Buffer(buffer) => (
                        buffer.desc().bind.0,
                        buffer.desc().usage == crate::direct3d11::BufferUsage::Immutable,
                        false,
                        false,
                    ),
                    Object::Texture2D(texture) => (
                        texture.desc().bind.0,
                        texture.desc().usage == crate::direct3d11::TextureUsage::Immutable
                            || texture.is_shared_read_only()
                            || matches!(&texture.storage, TextureStorage::BackBuffer(buffer) if !buffer.is_writable()),
                        matches!(texture.storage, TextureStorage::BackBuffer(_)),
                        texture.shared_token().is_some() || texture.shares_nt_backing(),
                    ),
                    Object::Texture3D(texture) => (
                        texture.desc().bind.0,
                        texture.desc().usage == crate::direct3d11::TextureUsage::Immutable,
                        false,
                        false,
                    ),
                    _ => unreachable!(),
                };
                let usage = (u32::from(bind & 8 != 0) << 4)
                    | (u32::from(bind & 32 != 0) << 5)
                    | (u32::from(back_buffer) << 6)
                    | (u32::from(shared) << 7)
                    | (u32::from(read_only) << 8)
                    | (u32::from(bind & 128 != 0) << 10);
                memory::bytes(host, args[0], &usage.to_le_bytes())
            }
            10 => self.resource_priority(reference, 8, args),
            11 => {
                args.count(1)?;
                let priority = self.resource_priority(reference, 9, Arguments::new(&[]))? as u32;
                memory::bytes(host, args[0], &priority.to_le_bytes())
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }

    pub(super) fn resource_priority(
        &mut self,
        reference: InterfaceRef,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let identity = self.entries[&reference.id].identity;
        let record = self.identities.get_mut(&identity).unwrap();
        if slot == 8 {
            args.count(1)?;
            record.eviction_priority = args.u32(0);
            Ok(0)
        } else {
            args.count(0)?;
            Ok(record.eviction_priority.into())
        }
    }
}
