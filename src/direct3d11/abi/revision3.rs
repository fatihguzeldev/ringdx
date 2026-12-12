use super::{
    Device, DeviceMethod, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result,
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
            54 => self.create_versioned_texture(
                host,
                &device,
                DeviceMethod::CreateTexture2D,
                Some(Interface::Texture2D1),
                args,
            ),
            55 => self.create_versioned_texture(
                host,
                &device,
                DeviceMethod::CreateTexture3D,
                Some(Interface::Texture3D1),
                args,
            ),
            56 => self.create_rasterizer_state2(host, &device, args),
            57..=59 => {
                let (method, interface) = match slot {
                    57 => (
                        DeviceMethod::CreateShaderResourceView,
                        Interface::ShaderResourceView1,
                    ),
                    58 => (
                        DeviceMethod::CreateUnorderedAccessView,
                        Interface::UnorderedAccessView1,
                    ),
                    _ => (
                        DeviceMethod::CreateRenderTargetView,
                        Interface::RenderTargetView1,
                    ),
                };
                self.create_versioned_texture_view(
                    host,
                    &device,
                    method,
                    Some(interface),
                    args,
                    true,
                )
            }
            60 => self.create_query1(host, &device, args),
            61 | 62 => {
                self.versioned_context(host, &device, Interface::DeviceContext3, slot == 62, args)
            }
            63 | 64 => self.transfer_mapped_subresource(host, &device, slot == 63, args),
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
                    device
                        .context_state()
                        .queue
                        .enqueue_event(Some(completion), event)?;
                }
                Ok(0)
            }
            145 => {
                args.count(1)?;
                if args.u32(0) != 0 {
                    device
                        .dxgi_device()
                        .adapter()
                        .parent()
                        .diagnose("SetHardwareProtectionState", Error::UNSUPPORTED.0);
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
