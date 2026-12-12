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
            26 | 27 | 29 => {
                let (adapter, iid, output) = match slot {
                    26 => {
                        args.count(3)?;
                        (factory.adapter_with_luid(args[0]), args[1], args[2])
                    }
                    27 => {
                        args.count(2)?;
                        (Err(Error::NOT_FOUND), args[0], args[1])
                    }
                    _ => {
                        args.count(4)?;
                        (
                            factory.enum_adapter_by_gpu_preference(args.u32(0), args.u32(1)),
                            args[2],
                            args[3],
                        )
                    }
                };
                memory::validate_output(host, output, memory::pointer_bytes(host))?;
                let result = memory::iid(host, iid).and_then(|iid| {
                    let adapter = adapter?;
                    self.output(host, output, Object::Adapter(adapter), iid)
                });
                if let Err(error) = result {
                    self.output_optional(host, output, None, Interface::Unknown)?;
                    return Err(error);
                }
                Ok(0)
            }
            28 => {
                args.count(3)?;
                if args.u32(0) != 0 || args.u32(2) != 4 {
                    return Err(Error::INVALID_ARGUMENT.into());
                }
                memory::bytes(host, args[1], &0u32.to_le_bytes())
            }
            30 => register_change(host, args, factory, None),
            31 => {
                args.count(1)?;
                factory.unregister_adapters_changed(args.u32(0))?;
                Ok(0)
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
            8 | 10 | 11 | 18 | 19 => {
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
            12 => {
                args.count(2)?;
                memory::validate_output(host, args[1], 4)?;
                Err(Error::UNSUPPORTED.into())
            }
            13 => {
                args.count(1)?;
                Ok(0)
            }
            14 => {
                args.count(3)?;
                let info =
                    adapter.query_video_memory_info(self.process_id, args.u32(0), args.u32(1))?;
                let bytes = [
                    info.budget,
                    info.current_usage,
                    info.available_for_reservation,
                    info.current_reservation,
                ]
                .map(u64::to_le_bytes);
                memory::bytes(host, args[2], bytes.as_flattened())
            }
            15 => {
                args.count(3)?;
                adapter.set_video_memory_reservation(
                    self.process_id,
                    args.u32(0),
                    args.u32(1),
                    args[2],
                )?;
                Ok(0)
            }
            16 => register_change(host, args, adapter.parent(), Some(adapter)),
            17 => {
                args.count(1)?;
                let _ = adapter.unregister_budget_change(args.u32(0));
                Ok(0)
            }
            20 => {
                args.count(1)?;
                adapter.check_live()?;
                memory::bytes(host, args[0], &0u32.to_le_bytes())
            }
            21 => {
                args.count(1)?;
                adapter.set_single_adapter_hybrid_mode(args.u32(0))?;
                Ok(0)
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

fn register_change(
    host: &mut impl Host,
    args: Arguments<'_>,
    factory: &Factory,
    adapter: Option<&Adapter>,
) -> Result<u64> {
    args.count(2)?;
    memory::validate_output(host, args[1], 4)?;
    let event = host.dxgi_retain_queue_event(args[0])?;
    // A registry publication may reenter while the host writes the cookie.
    // Replay a pending change only after a successful guest publication.
    let pending = std::rc::Rc::new(std::cell::Cell::new(Some(false)));
    let signal = {
        let pending = pending.clone();
        let event = event.clone();
        move || {
            if pending.get().is_some() {
                pending.set(Some(true));
            } else {
                event();
            }
        }
    };
    let cookie = match adapter {
        Some(adapter) => adapter.register_budget_change(signal)?,
        None => factory.register_adapters_changed(signal)?,
    };
    if let Err(error) = memory::bytes(host, args[1], &cookie.to_le_bytes()) {
        let _ = match adapter {
            Some(adapter) => adapter.unregister_budget_change(cookie),
            None => factory.unregister_adapters_changed(cookie),
        };
        return Err(error);
    }
    if pending.take() == Some(true) {
        event();
    }
    Ok(0)
}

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
        let preemption_fields = if slot >= 11 { 8 } else { 0 };
        size = (size + 4 + preemption_fields).next_multiple_of(pointer);
    }
    memory::bytes(host, address, &bytes[..size])
}
