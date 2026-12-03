use super::{
    Device, Error, Host, Interface, Object, Process, Result, Texture2D, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d::programmed::SharedToken,
    direct3d11::SharedResourceAccess,
    dxgi,
    graphics::{Image, modern::TextureDimension},
};
use std::rc::Rc;

pub(super) struct SubresourceSurface {
    pub(super) texture: Texture2D,
    pub(super) index: u32,
}

pub(super) fn surface_image(texture: &Texture2D, index: u32) -> Result<(&Image, [u32; 2])> {
    let mips = texture.desc().mip_levels;
    let range = [index % mips, index / mips];
    let image = texture
        .storage
        .subresource(range[0], range[1])
        .ok_or(Error::INVALID_CALL)?;
    Ok((image, range))
}

impl Process {
    pub(super) fn dxgi_resource1_call(
        &mut self,
        host: &mut impl Host,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let Object::Texture2D(texture) = object else {
            return Err(Error::INVALID_CALL);
        };
        match slot {
            12 => {
                args.count(2)?;
                let index = args.u32(0);
                memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                if matches!(
                    texture.dimension(),
                    TextureDimension::D1 | TextureDimension::D1Array
                ) {
                    return Err(Error::INVALID_CALL);
                }
                surface_image(&texture, index)?;
                self.output(
                    host,
                    args[1],
                    Object::SubresourceSurface(Rc::new(SubresourceSurface { texture, index })),
                    Interface::DxgiSurface2,
                )?;
                Ok(0)
            }
            13 => {
                args.count(4)?;
                let pointer = memory::pointer_bytes(host);
                memory::validate_output(host, args[3], pointer)?;
                if args[0] != 0 {
                    return Err(dxgi::Error::UNSUPPORTED.into());
                }
                let access =
                    SharedResourceAccess::from_raw(args.u32(1)).ok_or(Error::INVALID_CALL)?;
                let name = (args[2] != 0)
                    .then(|| read_name(host, args[2], dxgi::Error::UNSUPPORTED.into()))
                    .transpose()?;
                self.dxgi_shared_handles
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let handle = self.shared_textures.prepare_resource_handle(
                    &texture,
                    access,
                    name.as_deref(),
                    Some(self.process_id),
                )?;
                let token = handle.token();
                memory::bytes(host, args[3], &token.0.to_le_bytes()[..pointer])?;
                handle.publish();
                self.dxgi_shared_handles.insert(token, handle);
                Ok(0)
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }

    pub fn close_dxgi_shared_handle(&mut self, handle: u64) -> Result<()> {
        self.dxgi_shared_handles
            .remove(&SharedToken(handle))
            .ok_or(dxgi::Error::INVALID_HANDLE)?;
        Ok(())
    }

    pub(super) fn dxgi_surface_resource(
        &mut self,
        host: &mut impl Host,
        texture: &Texture2D,
        index: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        memory::validate_output_pair(host, (args[1], memory::pointer_bytes(host)), (args[2], 4))?;
        let iid = memory::iid(host, args[0])?;
        let reference = self.export(Object::Texture2D(texture.clone()), iid)?;
        self.publish(
            host,
            &[
                Write {
                    address: args[1],
                    value: Value::Interface(Some(reference)),
                },
                Write {
                    address: args[2],
                    value: Value::Bytes(&index.to_le_bytes()),
                },
            ],
        )?;
        Ok(0)
    }

    pub(super) fn open_shared_resource1(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
        by_name: bool,
    ) -> Result<u64> {
        let offset = if by_name { 2 } else { 1 };
        args.count(offset + 2)?;
        let iid = memory::iid(host, args[offset])?;
        memory::validate_output(host, args[offset + 1], memory::pointer_bytes(host))?;
        let texture = if by_name {
            let access =
                SharedResourceAccess::from_raw(args.u32(1)).ok_or(Error::INVALID_ARGUMENT)?;
            let name = read_name(host, args[0], super::NOT_IMPLEMENTED)?;
            self.shared_textures.open_resource_by_name_for_process(
                device,
                &name,
                access,
                Some(self.process_id),
            )?
        } else {
            self.shared_textures.open_resource_handle_for_process(
                device,
                SharedToken(args[0]),
                Some(self.process_id),
            )?
        };
        self.output(host, args[offset + 1], Object::Texture2D(texture), iid)?;
        Ok(0)
    }

    pub(super) fn dxgi_shared_resource_luid(
        &self,
        host: &mut impl Host,
        factory: &dxgi::Factory,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        memory::validate_output(host, args[1], 8)?;
        let luid = self.shared_textures.shared_resource_luid(
            factory,
            SharedToken(args[0]),
            self.process_id,
        )?;
        memory::bytes(host, args[1], &luid.to_le_bytes())
    }
}

fn read_name(host: &impl Host, pointer: u64, unscoped: Error) -> Result<Vec<u16>> {
    const MAX_NAME: usize = 260;
    let local = b"Local\\".map(u16::from);
    let mut units = Vec::new();
    for index in 0..=MAX_NAME + local.len() {
        let address = pointer
            .checked_add(index as u64 * 2)
            .ok_or(super::POINTER)?;
        let unit = u16::from_le_bytes(memory::read(host, address)?);
        if unit == 0 {
            if units.starts_with(&local) {
                units.drain(..local.len());
            }
            if units.contains(&(b'\\' as u16)) {
                return Err(unscoped);
            }
            if units.is_empty() || units.len() > MAX_NAME {
                return Err(Error::INVALID_ARGUMENT);
            }
            return Ok(units);
        }
        units.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        units.push(unit);
    }
    Err(Error::INVALID_ARGUMENT)
}
