use super::{
    Device, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::graphics::Renderer;

impl Process {
    pub(super) fn device3_call(
        &mut self,
        host: &mut impl Host,
        device: Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            56 => self.create_rasterizer_state2(host, &device, args),
            61 | 62 => {
                self.versioned_context(host, &device, Interface::DeviceContext3, slot == 62, args)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn context3_call(
        &self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let device = super::bindings::immediate_view(&context).device();
        device.dxgi_device().check_renderer(renderer)?;
        match slot {
            144 => {
                args.count(2)?;
                if args.u32(0) > 4 || !matches!(context, Object::Immediate(_)) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if args[1] == 0 {
                    renderer
                        .submit_pending()
                        .map_err(|error| device.render_error(error))?;
                } else {
                    let event = host.dxgi_retain_queue_event(args[1])?;
                    let completion = renderer
                        .blit_completion()
                        .map_err(|error| device.render_error(error))?
                        .ok_or(Error::UNSUPPORTED)?;
                    completion
                        .signal_queue_event(event)
                        .map_err(|error| device.render_error(error))?;
                }
                Ok(0)
            }
            145 => {
                args.count(1)?;
                if args.u32(0) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                Ok(0)
            }
            146 => {
                args.count(1)?;
                memory::bytes(host, args[0], &0u32.to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
