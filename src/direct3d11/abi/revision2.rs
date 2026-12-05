use super::{
    Device, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result,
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
            52 => self.resource_tiling(host, &device, args),
            53 => {
                args.count(4)?;
                let flags = args.u32(2);
                if flags & !1 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let levels = if flags == 0 {
                    device.check_multisample_quality_levels(args.u32(0), args.u32(1))?
                } else {
                    device.check_tiled_multisample_quality_levels(args.u32(0), args.u32(1))?
                };
                memory::bytes(host, args[3], &levels.to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn context2_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            134..=139 => return self.tile_call(host, renderer, context, slot, args),
            140 | 143 => args.count(0),
            141 | 142 => args.count(2),
            _ => return Err(NOT_IMPLEMENTED),
        }?;
        Ok(0)
    }
}
