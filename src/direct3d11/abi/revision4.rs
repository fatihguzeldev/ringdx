use super::{
    Device, Error, Host, NOT_IMPLEMENTED, Process, Result,
    memory::{self, Arguments},
};

impl Process {
    pub(super) fn device4_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            65 => {
                args.count(2)?;
                if args[0] == 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                memory::validate_output(host, args[1], 4)?;
                let event = host.dxgi_retain_queue_event(args[0])?;
                device.publish_removal_event(event, |cookie| {
                    memory::bytes(host, args[1], &cookie.to_le_bytes()).map(|_| ())
                })?;
                Ok(0)
            }
            66 => {
                args.count(1)?;
                device.unregister_device_removed(args.u32(0));
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
