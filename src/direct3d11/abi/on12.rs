use super::{
    Device, Error, Host, Interface, NO_INTERFACE, Object, Process, Result,
    d3d12::Object as Native,
    memory::{self, Arguments},
};
use crate::{
    direct3d::d3d12::{CommandQueue, ResourceState},
    direct3d11::{TextureResource, on12::ResourceFlags},
    graphics::Renderer,
};

impl Process {
    fn on12_texture(&self, host: &impl Host, address: u64) -> Result<crate::direct3d11::Texture2D> {
        match self.get(host, address, Interface::Resource)? {
            Object::Texture2D(texture) => Ok(texture),
            Object::Texture3D(texture) => Ok(texture.interop_texture()),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    fn on12_queue(&self, host: &impl Host, address: u64) -> Result<CommandQueue> {
        match self.get(host, address, Interface::CommandQueue12)? {
            Object::D3d12(Native::Queue(queue)) => Ok(queue),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn on12_queues(
        &self,
        host: &impl Host,
        address: u64,
        count: u32,
    ) -> Result<Vec<CommandQueue>> {
        let pointers = memory::pointers(host, address, count)?;
        let mut queues = Vec::new();
        queues
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for pointer in pointers {
            queues.push(self.on12_queue(host, pointer?)?);
        }
        Ok(queues)
    }

    /// Bind an explicit subset from the same process without granting a feature level.
    pub fn bind_d3d11_on12_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        device: u64,
        queues: &[u64],
        mask: u32,
        output: u64,
    ) -> Result<()> {
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        let Object::D3d12(Native::Device(native)) = self.get(host, device, Interface::Device12)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let queues = queues
            .iter()
            .map(|&address| self.on12_queue(host, address))
            .collect::<Result<Vec<_>>>()?;
        let wrapper = Device::bind_on12(&native, renderer, &queues, mask)?;
        self.output(host, output, Object::Device(wrapper), Interface::Device)
    }

    pub(super) fn on12_call(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let signature = Interface::On12_2.signature(slot).ok_or(NO_INTERFACE)?;
        args.count(usize::from(signature.args) - 1)?;
        match slot {
            3 => {
                let Object::D3d12(native) = self.get(host, args[0], Interface::Resource12)? else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let bytes = memory::read::<16>(host, args[1])?;
                let flags = ResourceFlags {
                    bind: memory::at_u32(&bytes, 0),
                    misc: memory::at_u32(&bytes, 4),
                    cpu_access: memory::at_u32(&bytes, 8),
                    stride: memory::at_u32(&bytes, 12),
                };
                let input = ResourceState(args.u32(2));
                let output = ResourceState(args.u32(3));
                let iid = memory::iid(host, args[4])?;
                if args[5] != 0 {
                    memory::validate_output(host, args[5], memory::pointer_bytes(host))?;
                }
                let (object, lease) = match native {
                    Native::Buffer(buffer) => {
                        let (wrapper, lease) =
                            device.prepare_wrapped_buffer(&buffer, flags, input, output)?;
                        (Object::Buffer(wrapper), lease)
                    }
                    Native::Texture(texture) if texture.layout().dimension == 4 => {
                        let (wrapper, lease) =
                            device.prepare_wrapped_volume(&texture, flags, input, output)?;
                        (Object::Texture3D(wrapper), lease)
                    }
                    Native::Texture(texture) => {
                        let (wrapper, lease) =
                            device.prepare_wrapped_texture(&texture, flags, input, output)?;
                        (Object::Texture2D(wrapper), lease)
                    }
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                object.vtable(iid, None).ok_or(NO_INTERFACE)?;
                if args[5] == 0 {
                    return Ok(1);
                }
                self.output(host, args[5], object, iid)?;
                lease.acquire();
            }
            4 | 5 => {
                let count = args.u32(1);
                if slot == 4 && args[0] == 0 {
                    device.release_wrapped_resources(None)?;
                    return Ok(0);
                }
                let pointers = memory::pointers(host, args[0], count)?;
                let mut wrappers = Vec::new();
                wrappers
                    .try_reserve_exact(count as usize)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for pointer in pointers {
                    wrappers.push(match self.get(host, pointer?, Interface::Resource)? {
                        Object::Buffer(buffer) => TextureResource::Buffer(buffer),
                        Object::Texture2D(texture) => TextureResource::Texture2D(texture),
                        Object::Texture3D(texture) => TextureResource::Texture3D(texture),
                        _ => return Err(Error::INVALID_ARGUMENT),
                    });
                }
                if slot == 4 {
                    device.release_wrapped_resources(Some(&wrappers))?;
                } else {
                    device.acquire_wrapped_resources(&wrappers)?;
                }
            }
            6 => {
                let iid = memory::iid(host, args[0])?;
                let native = Native::Device(device.d3d12_device()?.clone());
                if !native.primary().derives(iid) {
                    return Err(NO_INTERFACE);
                }
                self.output(host, args[1], Object::D3d12(native), iid)?;
            }
            7 => {
                let texture = self.on12_texture(host, args[0])?;
                let queue = self.on12_queue(host, args[1])?;
                let iid = memory::iid(host, args[2])?;
                if !Interface::Resource12_2.derives(iid) {
                    return Err(NO_INTERFACE);
                }
                memory::validate_output(host, args[3], memory::pointer_bytes(host))?;
                device.publish_unwrap(&texture, &queue, |native| {
                    self.output(host, args[3], Object::D3d12(Native::Texture(native)), iid)
                })?;
            }
            8 => {
                let texture = self.on12_texture(host, args[0])?;
                let count = args.u32(1);
                let pointers = memory::pointers(host, args[3], count)?;
                let size = (count as usize)
                    .checked_mul(8)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                if size != 0 {
                    memory::span(host, args[2], size)?;
                    host.validate_read(args[2], size)?;
                }
                let mut fences = Vec::new();
                fences
                    .try_reserve_exact(count as usize)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for (index, pointer) in pointers.enumerate() {
                    let Object::D3d12(Native::Fence(fence)) =
                        self.get(host, pointer?, Interface::Fence12)?
                    else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    let value = u64::from_le_bytes(memory::read(host, args[2] + 8 * index as u64)?);
                    fences.push((fence, value));
                }
                let mut waits = Vec::new();
                waits
                    .try_reserve_exact(count as usize)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                waits.extend(fences.iter().map(|(f, v)| (f.as_ref(), *v)));
                device.return_underlying_resource(&texture, &waits)?;
            }
            _ => return Err(NO_INTERFACE),
        }
        Ok(0)
    }
}
