use super::{
    Error, Host, Interface, NO_INTERFACE, Object, Process, Result, Value, Write,
    dxgi_12_present::VersionedChainRequest,
    memory::{self, Arguments},
};
use crate::{
    dxgi::{self, SwapChainTarget},
    graphics::{PointerWidth, Renderer},
};

pub(super) fn supports(object: &Object, requested: Interface) -> bool {
    matches!(
        (object, requested),
        (
            Object::Factory(_),
            Interface::DxgiFactory3
                | Interface::DxgiFactory4
                | Interface::DxgiFactory5
                | Interface::DxgiFactory6
                | Interface::DxgiFactory7
                | Interface::DxgiFactory8
                | Interface::DxgiFactoryMedia
                | Interface::DxgiFactoryMedia2
        ) | (
            Object::Adapter(_),
            Interface::DxgiAdapter3 | Interface::DxgiAdapter4 | Interface::DxgiAdapter5
        ) | (
            Object::Device(_),
            Interface::DxgiDevice3 | Interface::DxgiDevice4
        ) | (
            Object::SwapChain(_),
            Interface::DxgiSwapChain2
                | Interface::DxgiSwapChain3
                | Interface::DxgiSwapChain4
                | Interface::DxgiSwapChain5
                | Interface::DxgiSwapChainMedia
        ) | (Object::DecodeSwapChain(_), Interface::DxgiSwapChainMedia)
            | (
                Object::Monitor(_),
                Interface::DxgiOutput2
                    | Interface::DxgiOutput3
                    | Interface::DxgiOutput4
                    | Interface::DxgiOutput5
                    | Interface::DxgiOutput6
            )
    )
}

pub(super) fn handles(interface: Interface, slot: u32) -> bool {
    match interface {
        Interface::DxgiFactory3
        | Interface::DxgiFactory4
        | Interface::DxgiFactory5
        | Interface::DxgiFactory6
        | Interface::DxgiFactory7
        | Interface::DxgiFactory8 => slot == 25,
        Interface::DxgiDevice3 | Interface::DxgiDevice4 => slot >= 17,
        Interface::DxgiSwapChain2
        | Interface::DxgiSwapChain3
        | Interface::DxgiSwapChain4
        | Interface::DxgiSwapChain5 => (29..=40).contains(&slot) || slot == 42,
        Interface::DxgiOutput2
        | Interface::DxgiOutput3
        | Interface::DxgiOutput4
        | Interface::DxgiOutput5
        | Interface::DxgiOutput6 => slot >= 23,
        Interface::DxgiFactoryMedia
        | Interface::DxgiFactoryMedia2
        | Interface::DxgiSwapChainMedia
        | Interface::DxgiDecodeSwapChain => slot >= 3,
        _ => false,
    }
}

impl Process {
    pub fn create_dxgi_factory_with_flags(
        &mut self,
        host: &mut impl Host,
        flags: u32,
        iid: u64,
        output: u64,
    ) -> Result<()> {
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        if flags & !1 != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let requested = memory::iid(host, iid)?;
        if !Interface::DxgiFactory8.derives(requested)
            && !Interface::DxgiFactoryMedia2.derives(requested)
        {
            return Err(NO_INTERFACE);
        }
        if flags != 0 && !host.dxgi_debug_available() {
            return Err(Error::SDK_COMPONENT_MISSING);
        }
        let factory = self.factory.at_current_snapshot_with_flags(flags);
        self.output(host, output, Object::Factory(factory.clone()), requested)?;
        if flags != 0 {
            factory.diagnose("CreateDXGIFactory2", 0);
            host.dxgi_attach_factory_debug_stream(&factory);
        }
        Ok(())
    }

    pub(super) fn dxgi_get_debug_interface(
        &mut self,
        host: &mut impl Host,
        flags: u32,
        iid: u64,
        output: u64,
    ) -> Result<u64> {
        memory::validate_output(host, output, memory::pointer_bytes(host))?;
        if flags != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let iid = memory::read::<16>(host, iid)?;
        if !host.dxgi_debug_available() {
            return Err(NO_INTERFACE);
        }
        host.dxgi_publish_debug_interface(iid, output)?;
        Ok(0)
    }

    pub(super) async fn dxgi_13_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        interface: Interface,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match object {
            Object::Factory(factory) if slot == 25 => {
                args.count(0)?;
                Ok(u64::from(factory.creation_flags()))
            }
            Object::Factory(factory) if matches!(slot, 3 | 5) => {
                args.count(5)?;
                memory::validate_output(host, args[4], memory::pointer_bytes(host))?;
                if args[1] == 0 {
                    return Err(Error::INVALID_CALL);
                }
                let lease = host.dxgi_composition_surface(args[1])?;
                if lease.window() == 0 {
                    return Err(Error(0x8007_0006));
                }
                let request = VersionedChainRequest {
                    desc2: slot == 5,
                    device: args[0],
                    target: SwapChainTarget::Composition,
                    window: lease.window(),
                    desc: args[2],
                    fullscreen: 0,
                    restriction: args[3],
                    output: args[4],
                    target_lease: Some(lease),
                };
                let result = self
                    .create_dxgi_versioned_chain(host, renderer, &factory, request)
                    .await;
                factory.diagnose(
                    "CreateSwapChainForCompositionSurfaceHandle",
                    result
                        .as_ref()
                        .map_or_else(|error| error.0, |status| *status as u32),
                );
                result
            }
            Object::Factory(factory) if slot == 4 => {
                self.create_decode_swap_chain(host, renderer, &factory, args)
            }
            Object::Device(device) if slot >= 18 => {
                self.dxgi_device2_call(host, renderer, &device, slot, args)
                    .await
            }
            Object::Device(device) => {
                args.count(0)?;
                let dxgi = device.dxgi_device();
                match dxgi.trim(renderer) {
                    Ok(()) => {
                        let adapter = dxgi.adapter();
                        let pressure = host.dxgi_offered_memory_pressure(adapter.desc().luid);
                        if pressure != 0 {
                            self.discard_offered_dxgi_resources(renderer, adapter, pressure)?;
                        }
                        Ok(0)
                    }
                    Err(dxgi::Error::DEVICE_REMOVED) => Ok(0),
                    Err(error) => Err(error.into()),
                }
            }
            Object::Monitor(monitor) => {
                if slot == 23 {
                    args.count(0)?;
                    return Ok(0);
                }
                if slot == 26 {
                    args.count(5)?;
                    let count = args.u32(2) as usize;
                    if args.u32(1) > 1 || count == 0 || args[3] == 0 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let len = count.checked_mul(4).ok_or(Error::INVALID_ARGUMENT)?;
                    memory::span(host, args[3], len)?;
                    host.validate_read(args[3], len)?;
                    let mut codes = [0; 256];
                    for offset in (0..len).step_by(codes.len()) {
                        let bytes = (len - offset).min(codes.len());
                        let chunk = &mut codes[..bytes];
                        host.read(args[3] + offset as u64, chunk)?;
                        if chunk.as_chunks::<4>().0.iter().any(|word| {
                            !matches!(u32::from_le_bytes(*word), 10 | 24 | 28 | 87 | 88 | 89)
                        }) {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                    }
                    // The virtual compositor currently exports only BGRA8, also the desktop fallback.
                    return self.duplicate_dxgi_output(
                        host,
                        renderer,
                        monitor,
                        Arguments::new(&[args[0], args[4]]),
                    );
                }
                if slot >= 27 {
                    args.count(1)?;
                    if !monitor.is_connected() {
                        return Err(Error::INVALID_CALL);
                    }
                    return if slot == 27 {
                        super::monitor::description1(host, &monitor, args[0])
                    } else {
                        memory::bytes(host, args[0], &0u32.to_le_bytes())
                    };
                }
                let device_arg = if slot == 25 {
                    args.count(4)?;
                    dxgi::SwapChainDesc::validate_color_space(args.u32(1))?;
                    2
                } else {
                    args.count(3)?;
                    1
                };
                memory::validate_output(host, args[device_arg + 1], 4)?;
                let Object::Device(device) =
                    self.get(host, args[device_arg], Interface::Unknown)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let adapter = device.dxgi_device().adapter();
                if args.u32(0) == 0
                    || !adapter.same_identity(&monitor.adapter)
                    || !monitor.is_connected()
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                device.dxgi_device().check_live()?;
                device.check_format_support(args.u32(0))?;
                memory::bytes(host, args[device_arg + 1], &[0; 4])
            }
            Object::SwapChain(chain) if interface == Interface::DxgiSwapChainMedia => {
                let chain = chain.try_borrow().map_err(|_| Error::INVALID_CALL)?;
                self.dxgi_swap_chain_media_call(host, chain.dxgi(), slot, args)
            }
            Object::SwapChain(chain) if slot == 33 => {
                args.count(0)?;
                let event = chain
                    .try_borrow()
                    .map_err(|_| Error::INVALID_CALL)?
                    .dxgi()
                    .frame_latency_event()
                    .cloned();
                let Some(event) = event else {
                    return Ok(0);
                };
                let handle = host.dxgi_frame_latency_handle(&event)?;
                if handle == 0
                    || host.pointer_width() == PointerWidth::Bits32 && handle > u64::from(u32::MAX)
                {
                    return Err(Error::INVALID_CALL);
                }
                Ok(handle)
            }
            Object::SwapChain(chain) => {
                let mut chain = chain.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
                let chain = chain.dxgi_mut();
                match slot {
                    36 => {
                        args.count(0)?;
                        Ok(chain.current_back_buffer_index().into())
                    }
                    37 => {
                        args.count(2)?;
                        let support = chain.desc().check_color_space_support(args.u32(0))?;
                        memory::bytes(host, args[1], &support.to_le_bytes())
                    }
                    38 => {
                        args.count(1)?;
                        chain.set_color_space(args.u32(0))?;
                        Ok(0)
                    }
                    39 => {
                        args.count(7)?;
                        Err(Error::INVALID_CALL)
                    }
                    40 => {
                        args.count(3)?;
                        let size = args.u32(1) as usize;
                        let mut bytes = [0; 72];
                        if size > bytes.len() {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        if size > 0 {
                            memory::span(host, args[2], size)
                                .and_then(|_| host.read(args[2], &mut bytes[..size]))
                                .map_err(|_| Error::INVALID_ARGUMENT)?;
                        }
                        chain.set_hdr_metadata(args.u32(0), &bytes[..size])?;
                        Ok(0)
                    }
                    42 => {
                        args.count(0)?;
                        Ok(chain.desc().color_space().into())
                    }
                    29 => {
                        args.count(2)?;
                        chain.set_source_size([args.u32(0), args.u32(1)])?;
                        Ok(0)
                    }
                    30 => {
                        args.count(2)?;
                        let [width, height] = chain.source_size()?;
                        memory::validate_output(host, args[0], 4)?;
                        memory::validate_output(host, args[1], 4)?;
                        host.publish(&[
                            Write {
                                address: args[0],
                                value: Value::Bytes(&width.to_le_bytes()),
                            },
                            Write {
                                address: args[1],
                                value: Value::Bytes(&height.to_le_bytes()),
                            },
                        ])?;
                        Ok(0)
                    }
                    31 => {
                        args.count(1)?;
                        chain.set_maximum_frame_latency(args.u32(0))?;
                        Ok(0)
                    }
                    32 => {
                        args.count(1)?;
                        memory::bytes(host, args[0], &chain.maximum_frame_latency()?.to_le_bytes())
                    }
                    34 => {
                        args.count(1)?;
                        chain.matrix_transform()?;
                        if args[0] == 0 {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        let data = memory::read::<24>(host, args[0])?;
                        let matrix = std::array::from_fn(|index| {
                            f32::from_bits(memory::at_u32(&data, index * 4))
                        });
                        chain.set_matrix_transform(matrix)?;
                        Ok(0)
                    }
                    35 => {
                        args.count(1)?;
                        let matrix = chain.matrix_transform()?;
                        if args[0] == 0 {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        memory::bytes(host, args[0], matrix.map(f32::to_le_bytes).as_flattened())
                    }
                    _ => Err(Error::INVALID_CALL),
                }
            }
            Object::DecodeSwapChain(chain) if interface == Interface::DxgiSwapChainMedia => {
                let chain = chain.try_borrow().map_err(|_| Error::INVALID_CALL)?;
                let chain = chain.as_ref().ok_or(Error::INVALID_CALL)?;
                self.dxgi_media_call(host, slot, args, || chain.latest_timing())
            }
            Object::DecodeSwapChain(chain) => {
                self.dxgi_decode_call(host, renderer, &chain, slot, args)
                    .await
            }
            _ => Err(NO_INTERFACE),
        }
    }

    fn dxgi_swap_chain_media_call(
        &self,
        host: &mut impl Host,
        chain: &dxgi::SwapChain,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        chain.device().check_live()?;
        self.dxgi_media_call(host, slot, args, || chain.latest_flip_timing())
    }

    fn dxgi_media_call(
        &self,
        host: &mut impl Host,
        slot: u32,
        args: Arguments<'_>,
        timing: impl FnOnce() -> dxgi::Result<crate::graphics::FlipTiming>,
    ) -> Result<u64> {
        match slot {
            3 => {
                args.count(1)?;
                memory::validate_output(host, args[0], 40)?;
                let timing = timing()?;
                let mut bytes = [0; 40];
                for (index, score) in [timing.presents, timing.refresh, timing.refresh]
                    .into_iter()
                    .enumerate()
                {
                    bytes[index * 4..index * 4 + 4].copy_from_slice(&score.to_le_bytes());
                }
                let qpc = host.dxgi_presentation_qpc(timing.clock_ns);
                bytes[16..24].copy_from_slice(&qpc.to_le_bytes());
                memory::bytes(host, args[0], &bytes)
            }
            4 => {
                args.count(1)?;
                if args.u32(0) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                Ok(0)
            }
            5 => {
                args.count(3)?;
                memory::validate_output(host, args[1], 4)?;
                memory::validate_output(host, args[2], 4)?;
                host.publish(&[
                    Write {
                        address: args[1],
                        value: Value::Bytes(&[0; 4]),
                    },
                    Write {
                        address: args[2],
                        value: Value::Bytes(&[0; 4]),
                    },
                ])?;
                Ok(0)
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
}
