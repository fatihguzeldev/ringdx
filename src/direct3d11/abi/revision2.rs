use super::{
    Device, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::graphics::Renderer;

impl Process {
    pub(super) fn device2_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            50 | 51 => {
                self.versioned_context(host, &device, Interface::DeviceContext2, slot == 51, args)
            }
            52 => {
                args.count(7)?;
                device.dxgi_device().check_live()?;
                let resource = self.get(host, args[0], Interface::Resource)?;
                let owner = match resource {
                    Object::Buffer(buffer) => buffer.device(),
                    Object::Texture2D(texture) => texture.device(),
                    Object::Texture3D(texture) => texture.device(),
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                if !device.same_object(&owner) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let outputs = [(1, 4), (2, 12), (3, 12), (4, 4)];
                let writes = outputs.map(|(index, size)| Write {
                    address: args[index],
                    value: Value::Bytes(&[0; 12][..size]),
                });
                let mut publishing = [const {
                    Write {
                        address: 0,
                        value: Value::Bytes(&[]),
                    }
                }; 4];
                let mut count = 0;
                for write in writes.into_iter().filter(|write| write.address != 0) {
                    publishing[count] = write;
                    count += 1;
                }
                self.publish(host, &publishing[..count])?;
                Ok(0)
            }
            53 => {
                args.count(4)?;
                let flags = args.u32(2);
                if flags & !1 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let ordinary = device.check_multisample_quality_levels(args.u32(0), args.u32(1))?;
                let levels = if flags == 0 { ordinary } else { 0 };
                memory::bytes(host, args[3], &levels.to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn context2_call(
        &mut self,
        _host: &mut impl Host,
        _renderer: &mut impl Renderer,
        _context: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            140 | 143 => args.count(0),
            141 | 142 => args.count(2),
            _ => return Err(NOT_IMPLEMENTED),
        }?;
        Ok(0)
    }
}
