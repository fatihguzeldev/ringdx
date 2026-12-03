use super::{
    Device, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result, memory::Arguments,
};
use crate::graphics::Renderer;
use std::{cell::RefCell, rc::Rc};

impl Process {
    pub(super) fn device1_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            43 => {
                args.count(1)?;
                self.output(
                    host,
                    args[0],
                    Object::Immediate(device.immediate_context()),
                    Interface::DeviceContext1,
                )?;
            }
            44 => {
                args.count(2)?;
                if args.u32(0) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let context = device.create_deferred_context()?;
                if args[1] == 0 {
                    return Ok(1);
                }
                self.output(
                    host,
                    args[1],
                    Object::Deferred(Rc::new(RefCell::new(context))),
                    Interface::DeviceContext1,
                )?;
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }

    pub(super) fn context1_call(
        &mut self,
        _host: &mut impl Host,
        _renderer: &mut impl Renderer,
        _context: Object,
        _slot: u32,
        _args: Arguments<'_>,
    ) -> Result<u64> {
        Err(NOT_IMPLEMENTED)
    }
}
