use super::{
    Device, Host, Interface, NO_INTERFACE, NOT_IMPLEMENTED, Object, Process, Result,
    memory::{self, Arguments},
};
use crate::dxgi::{Adapter, DriverInterface, Error, Factory};

impl Process {
    pub(super) fn dxgi_factory_call(
        &mut self,
        host: &mut impl Host,
        factory: &Factory,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            6 => {
                args.count(2)?;
                memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                let _ = memory::read::<16>(host, args[0])?;
                self.output_optional(host, args[1], None, Interface::Unknown)?;
                Err(NO_INTERFACE)
            }
            7 | 12 => {
                args.count(2)?;
                if args[1] == 0 {
                    return Err(Error::INVALID_CALL.into());
                }
                memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                let adapter = if slot == 12 {
                    factory.enum_adapter1(args.u32(0))
                } else {
                    factory.enum_adapter(args.u32(0))
                };
                match adapter {
                    Ok(adapter) => {
                        self.output(
                            host,
                            args[1],
                            Object::Adapter(adapter),
                            Interface::DxgiAdapter,
                        )?;
                        Ok(0)
                    }
                    Err(error) => {
                        self.output_optional(host, args[1], None, Interface::DxgiAdapter)?;
                        Err(error.into())
                    }
                }
            }
            8 => {
                args.count(2)?;
                let window = (args[0] != 0).then_some(args[0]);
                factory.make_window_association(window, args.u32(1), |previous, next| {
                    if let Some(window) = window {
                        host.window_extent(window)?;
                    }
                    if previous.is_some() || next.is_some() {
                        host.monitor_dxgi_window(previous, next)?;
                    }
                    Ok::<(), super::Error>(())
                })?;
                Ok(0)
            }
            9 => {
                args.count(1)?;
                if args[0] == 0 {
                    return Err(Error::INVALID_CALL.into());
                }
                let handle = factory.window_association().map_or(0, |(handle, _)| handle);
                memory::bytes(
                    host,
                    args[0],
                    &handle.to_le_bytes()[..memory::pointer_bytes(host)],
                )
            }
            11 => {
                args.count(2)?;
                memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                Err(Error::UNSUPPORTED.into())
            }
            13 => {
                args.count(0)?;
                Ok(u64::from(factory.is_current()))
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn dxgi_adapter_call(
        &mut self,
        host: &mut impl Host,
        adapter: &Adapter,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            6 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                self.output(
                    host,
                    args[1],
                    Object::Factory(adapter.parent().clone()),
                    iid,
                )?;
                Ok(0)
            }
            8 | 10 | 11 => {
                args.count(1)?;
                adapter_description(host, adapter, args[0], slot)
            }
            9 => {
                args.count(2)?;
                let iid = memory::read::<16>(host, args[0])?;
                let interface = match iid {
                    ID3D10_DEVICE_IID => DriverInterface::D3d10Device,
                    ID3D10_DEVICE1_IID => DriverInterface::D3d10Device1,
                    iid if iid == Interface::DxgiDevice.iid() => DriverInterface::DxgiDevice,
                    _ => return Err(Error::UNSUPPORTED.into()),
                };
                let version = adapter.check_interface_support(interface)?;
                if args[1] == 0 {
                    return Ok(0);
                }
                memory::bytes(host, args[1], &version.to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn dxgi_device_call(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let device = device.dxgi_device();
        match slot {
            6 | 7 => {
                args.count(if slot == 6 { 2 } else { 1 })?;
                let (address, iid) = if slot == 6 {
                    (args[1], memory::iid(host, args[0])?)
                } else {
                    (args[0], Interface::DxgiAdapter)
                };
                self.output(
                    host,
                    address,
                    Object::Adapter(device.adapter().clone()),
                    iid,
                )?;
                Ok(0)
            }
            10 => {
                args.count(1)?;
                device.set_gpu_thread_priority(args.u32(0) as i32)?;
                Ok(0)
            }
            11 => {
                args.count(1)?;
                memory::bytes(host, args[0], &device.gpu_thread_priority().to_le_bytes())
            }
            12 => {
                args.count(1)?;
                device.set_maximum_frame_latency(args.u32(0))?;
                Ok(0)
            }
            13 => {
                args.count(1)?;
                memory::validate_output(host, args[0], 4)?;
                device.check_live()?;
                memory::bytes(host, args[0], &device.maximum_frame_latency().to_le_bytes())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}

const ID3D10_DEVICE_IID: [u8; 16] = [
    0x0f, 0x4c, 0x7e, 0x9b, 0x2c, 0x34, 0x06, 0x41, 0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0,
];
const ID3D10_DEVICE1_IID: [u8; 16] = [
    0x8f, 0x4c, 0x7e, 0x9b, 0x2c, 0x34, 0x06, 0x41, 0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0,
];

fn adapter_description(
    host: &mut impl Host,
    adapter: &Adapter,
    address: u64,
    slot: u32,
) -> Result<u64> {
    if address == 0 {
        return Err(Error::INVALID_CALL.into());
    }
    let pointer = memory::pointer_bytes(host);
    let metadata = adapter.desc1();
    let mut bytes = [0; 320];
    for (target, value) in bytes[..256].chunks_exact_mut(2).zip(metadata.description()) {
        target.copy_from_slice(&value.to_le_bytes());
    }
    for (target, value) in bytes[256..272]
        .chunks_exact_mut(4)
        .zip(metadata.hardware_ids)
    {
        target.copy_from_slice(&value.to_le_bytes());
    }
    let luid = 272 + 3 * pointer;
    for (target, value) in bytes[272..luid]
        .chunks_exact_mut(pointer)
        .zip(metadata.memory_bytes)
    {
        let value = if pointer == 4 {
            value.min(u64::from(u32::MAX))
        } else {
            value
        };
        target.copy_from_slice(&value.to_le_bytes()[..pointer]);
    }
    let mut size = luid + 8;
    bytes[luid..size].copy_from_slice(&adapter.desc().luid.to_le_bytes());
    if slot >= 10 {
        bytes[size..size + 4].copy_from_slice(&metadata.flags().to_le_bytes());
        let preemption_fields = if slot == 11 { 8 } else { 0 };
        size = (size + 4 + preemption_fields).next_multiple_of(pointer);
    }
    memory::bytes(host, address, &bytes[..size])
}
