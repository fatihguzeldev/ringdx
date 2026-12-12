use super::{Host, Interface, Object, Process, Result, Value, Write, memory};
use crate::{
    direct3d11::{
        Error,
        creation::{self as d3d11, CreatedDevice, CreatedSwapChain, DeviceOutputs, DeviceRequest},
    },
    dxgi::{self, Output, SwapChainDesc, SwapChainDetails, SwapEffect},
    graphics::{PixelFormat, Renderer, modern::SamplePattern},
};
use std::{cell::RefCell, rc::Rc};

impl Process {
    pub(super) fn d3d11_on12_create_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        args: [u64; 10],
    ) -> Result<u64> {
        let outputs = Outputs {
            swap: 0,
            device: args[7],
            context: args[8],
            level: args[9],
        };
        self.check_outputs(host, outputs)?;
        if (args[2] == 0) != (args[3] as u32 == 0) || (args[4] == 0) != (args[5] as u32 == 0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let Object::D3d12(super::d3d12::Object::Device(native)) =
            self.get(host, args[0], Interface::Device12)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let levels = feature_levels(host, args[2], args[3] as u32)?;
        let queues = self.on12_queues(host, args[4], args[5] as u32)?;
        let device = d3d11::create_device_on12(
            self.current_device_factory(),
            renderer,
            &native,
            args[1] as u32,
            levels.as_deref(),
            &queues,
            args[6] as u32,
        )?;
        let created = CreatedDevice {
            feature_level: device.feature_level().ok_or(Error::UNSUPPORTED)?,
            immediate_context: (outputs.context != 0).then(|| device.immediate_context()),
            device: (outputs.device != 0).then_some(device),
        };
        self.publish_created(host, outputs, created, None)?;
        Ok(u64::from(outputs.device == 0 && outputs.context == 0))
    }

    pub fn d3d11_create_device(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        args: [u64; 10],
    ) -> Result<()> {
        let outputs = Outputs {
            swap: 0,
            device: args[7],
            level: args[8],
            context: args[9],
        };
        self.check_outputs(host, outputs)?;
        let adapter = self.adapter(host, args[0])?;
        let levels = feature_levels(host, args[4], args[5] as u32)?;
        let created = d3d11::create_device(
            self.current_device_factory(),
            renderer,
            request(&args, adapter.as_ref(), levels.as_deref()),
            outputs.device_outputs(),
        )?;
        if let Some(device) = &created.device {
            device.dxgi_device().set_process(self.process_id);
        } else if let Some(context) = &created.immediate_context {
            context.device().dxgi_device().set_process(self.process_id);
        }
        self.publish_created(host, outputs, created, None)
    }

    pub async fn d3d11_create_device_and_swap_chain(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        args: [u64; 12],
    ) -> Result<()> {
        self.d3d11_create_device_and_swap_chain_status(host, renderer, args)
            .await
            .map(drop)
    }

    pub(super) async fn d3d11_create_device_and_swap_chain_status(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        args: [u64; 12],
    ) -> Result<u64> {
        let outputs = Outputs {
            swap: args[8],
            device: args[9],
            level: args[10],
            context: args[11],
        };
        self.check_outputs(host, outputs)?;
        let adapter = self.adapter(host, args[0])?;
        let levels = feature_levels(host, args[4], args[5] as u32)?;
        let desc = match (args[7], outputs.swap) {
            (_, 0) => None,
            (0, _) => return Err(Error::INVALID_ARGUMENT),
            (address, _) => Some(swap_chain_desc(host, address)?),
        };
        let process = self.process_id;
        let (created, mut swap) = d3d11::create_device_and_swap_chain_with_details(
            self.current_device_factory(),
            renderer,
            request(&args, adapter.as_ref(), levels.as_deref()),
            outputs.device_outputs(),
            desc.map(|desc| (desc.native, desc.details)),
            process,
        )
        .await?;
        let status = if let Some((swap, desc)) = swap.as_mut().zip(desc) {
            desc.initialize(host, swap.dxgi_mut(), self.process_id)?
        } else {
            u64::from(outputs.device == 0 && outputs.context == 0)
        };
        self.publish_created(host, outputs, created, swap)?;
        Ok(status)
    }

    pub(super) async fn d3d10_create(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        args: &[u64],
        revision1: bool,
        with_swap: bool,
    ) -> Result<u64> {
        const BASE_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x80 | 0x200 | 0x400;
        let sdk = 4 + usize::from(revision1);
        let flags = args[3] as u32;
        let driver = args[1] as u32;
        let software = args[2];
        let level = if revision1 { args[4] as u32 } else { 0xa000 };
        let outputs = Outputs {
            swap: if with_swap { args[sdk + 2] } else { 0 },
            device: args[sdk + if with_swap { 3 } else { 1 }],
            level: 0,
            context: 0,
        };
        self.check_outputs(host, outputs)?;
        let adapter = self.adapter(host, args[0])?;
        if args[sdk] as u32 != if revision1 { 32 } else { 29 }
            || flags & !BASE_FLAGS != 0
            || !matches!(driver, 0..=3 | 5)
            || adapter.is_some() && driver != 0
            || (software != 0) != (revision1 && driver == 3)
            || !matches!(level, 0x9100 | 0x9200 | 0x9300 | 0xa000 | 0xa100)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if flags & (0x2 | 0x400) != 0 {
            return Err(Error::SDK_COMPONENT_MISSING);
        }
        if driver != 0 || flags & 0x4 != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let desc = match (outputs.swap, with_swap.then(|| args[sdk + 1])) {
            (0, _) => None,
            (_, Some(0)) => return Err(Error::INVALID_ARGUMENT),
            (_, Some(desc)) => Some(swap_chain_desc(host, desc)?),
            (_, None) => unreachable!(),
        };
        let levels = [level];
        let request = DeviceRequest {
            adapter: adapter.as_ref(),
            driver_type: if adapter.is_some() {
                d3d11::DRIVER_UNKNOWN
            } else {
                d3d11::DRIVER_HARDWARE
            },
            flags,
            feature_levels: Some(&levels),
            ..DeviceRequest::default()
        };
        let process = self.process_id;
        let (created, mut swap) = d3d11::create_d3d10_device(
            self.current_device_factory(),
            renderer,
            request,
            outputs.device_outputs(),
            desc.map(|desc| (desc.native, desc.details)),
            revision1,
            process,
        )
        .await?;
        let status = if let Some((swap, desc)) = swap.as_mut().zip(desc) {
            desc.initialize(host, swap.dxgi_mut(), self.process_id)?
        } else {
            u64::from(outputs.device == 0)
        };
        self.publish_created(host, outputs, created, swap)?;
        Ok(status)
    }

    fn current_device_factory(&mut self) -> &dxgi::Factory {
        if !self.factory.is_current() {
            self.factory = self.factory.at_current_snapshot();
        }
        &self.factory
    }

    fn adapter(&self, host: &impl Host, address: u64) -> Result<Option<dxgi::Adapter>> {
        if address == 0 {
            return Ok(None);
        }
        match self.get(host, address, Interface::DxgiAdapter)? {
            Object::Adapter(adapter) => Ok(Some(adapter)),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    fn check_outputs(&self, host: &impl Host, outputs: Outputs) -> Result<()> {
        let pointer = memory::pointer_bytes(host);
        let outputs = [
            (outputs.swap, pointer),
            (outputs.device, pointer),
            (outputs.context, pointer),
            (outputs.level, 4),
        ];
        for (index, &(address, len)) in outputs.iter().enumerate() {
            if address == 0 {
                continue;
            }
            memory::validate_output(host, address, len)?;
            let start = u128::from(address);
            let end = start + len as u128;
            if outputs[..index].iter().any(|&(previous, size)| {
                previous != 0
                    && start < u128::from(previous) + size as u128
                    && u128::from(previous) < end
            }) {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        Ok(())
    }

    fn publish_created(
        &mut self,
        host: &mut impl Host,
        outputs: Outputs,
        created: CreatedDevice,
        swap: Option<CreatedSwapChain>,
    ) -> Result<()> {
        let level = (created.feature_level as u32).to_le_bytes();
        let interfaces = [
            (
                outputs.swap,
                swap.map(|swap| {
                    Object::SwapChain(Rc::new(RefCell::new(super::swap_chain::Chain::Immediate(
                        swap,
                    ))))
                }),
            ),
            (outputs.device, created.device.map(Object::Device)),
            (
                outputs.context,
                created.immediate_context.map(Object::Immediate),
            ),
        ];
        let mut writes = Vec::with_capacity(4);
        let mut retained = Vec::with_capacity(3);
        for (address, object) in interfaces {
            if address == 0 {
                continue;
            }
            let reference = match object {
                Some(object) => match self.export(object, Interface::Unknown) {
                    Ok(reference) => {
                        retained.push(reference);
                        Some(reference)
                    }
                    Err(error) => {
                        for reference in retained {
                            self.release(reference)?;
                        }
                        return Err(error);
                    }
                },
                None => None,
            };
            writes.push(Write {
                address,
                value: Value::Interface(reference),
            });
        }
        if outputs.level != 0 {
            writes.push(Write {
                address: outputs.level,
                value: Value::Bytes(&level),
            });
        }
        self.publish(host, &writes)
    }
}

#[derive(Clone, Copy)]
struct Outputs {
    swap: u64,
    device: u64,
    level: u64,
    context: u64,
}

impl Outputs {
    fn device_outputs(self) -> DeviceOutputs {
        DeviceOutputs {
            device: self.device != 0,
            immediate_context: self.context != 0,
        }
    }
}

fn request<'a>(
    args: &[u64],
    adapter: Option<&'a dxgi::Adapter>,
    levels: Option<&'a [u32]>,
) -> DeviceRequest<'a> {
    DeviceRequest {
        adapter,
        driver_type: args[1] as u32,
        software: args[2],
        flags: args[3] as u32,
        feature_levels: levels,
        sdk_version: args[6] as u32,
    }
}

pub(super) fn feature_levels(
    host: &impl Host,
    address: u64,
    count: u32,
) -> Result<Option<Vec<u32>>> {
    if address == 0 {
        return Ok(None);
    }
    let length = (count as usize)
        .checked_mul(4)
        .ok_or(Error::OUT_OF_MEMORY)?;
    memory::span(host, address, length)?;
    host.validate_read(address, length)?;
    let mut levels = Vec::new();
    levels
        .try_reserve_exact(count as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for index in 0..count {
        levels.push(u32::from_le_bytes(memory::read(
            host,
            address + u64::from(index) * 4,
        )?));
    }
    Ok(Some(levels))
}

pub(super) fn format(format: u32) -> Result<PixelFormat> {
    let format = super::textures::format(format)?;
    match format {
        PixelFormat::Abgr8888
        | PixelFormat::Abgr8888Srgb
        | PixelFormat::Argb8888
        | PixelFormat::Argb8888Srgb => Ok(format),
        PixelFormat::Typed(typed) if typed.displayable() => Ok(format),
        _ => Err(Error::UNSUPPORTED),
    }
}

#[derive(Clone, Copy)]
pub(super) struct GuestSwapChainDesc {
    pub(super) native: SwapChainDesc,
    pub(super) details: SwapChainDetails,
    windowed: bool,
}

impl GuestSwapChainDesc {
    pub(super) fn initialize(
        self,
        host: &mut impl Host,
        chain: &mut dxgi::SwapChain,
        process_id: u64,
    ) -> Result<u64> {
        const OCCLUDED: u64 = 0x087a0001;
        if self.windowed {
            return Ok(0);
        }
        match super::fullscreen::enter_fullscreen(host, chain, None, true, process_id) {
            Ok(0) => Ok(0),
            Ok(_) => Ok(OCCLUDED),
            Err(error) if error == dxgi::Error::NOT_CURRENTLY_AVAILABLE.into() => Ok(OCCLUDED),
            Err(error) => Err(error),
        }
    }
}

pub(super) fn swap_chain_layout(host: &impl Host) -> (usize, usize) {
    if memory::pointer_bytes(host) == 4 {
        (44, 60)
    } else {
        (48, 72)
    }
}

pub(super) fn validate_swap_chain_flags(host: &impl Host, flags: u32) -> Result<()> {
    if flags & !dxgi::BASE_SWAP_CHAIN_FLAGS != 0
        || flags & dxgi::GDI_COMPATIBLE != 0 && !host.dxgi_gdi_available()
    {
        return Err(Error::UNSUPPORTED);
    }
    Ok(())
}

pub(super) fn swap_chain_desc(host: &impl Host, address: u64) -> Result<GuestSwapChainDesc> {
    let (window_offset, size) = swap_chain_layout(host);
    let pointer_bytes = memory::pointer_bytes(host);
    let mut bytes = [0; 72];
    memory::span(host, address, size)?;
    host.read(address, &mut bytes[..size])?;
    let word = |offset| memory::at_u32(&bytes, offset);
    let window = memory::at_pointer(host, &bytes, window_offset);
    let tail = window_offset + pointer_bytes;
    let sample_pattern = SamplePattern::from_quality(word(32)).ok_or(Error::INVALID_CALL)?;
    let flags = word(tail + 8);
    validate_swap_chain_flags(host, flags)?;
    const SHADER_INPUT: u32 = 0x10;
    const RENDER_TARGET_OUTPUT: u32 = 0x20;
    const BACK_BUFFER: u32 = 0x40;
    const UNORDERED_ACCESS: u32 = 0x400;
    const VALID_USAGE: u32 = SHADER_INPUT | RENDER_TARGET_OUTPUT | BACK_BUFFER | UNORDERED_ACCESS;
    let usage = word(36);
    if usage & !VALID_USAGE != 0 {
        return Err(Error::INVALID_CALL);
    }
    if usage & (RENDER_TARGET_OUTPUT | SHADER_INPUT) == 0 || usage & UNORDERED_ACCESS != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let effect = match word(tail + 4) {
        0 => SwapEffect::Discard,
        1 => SwapEffect::Sequential,
        3 => SwapEffect::FlipSequential,
        4 => SwapEffect::FlipDiscard,
        _ => return Err(Error::UNSUPPORTED),
    };
    Ok(GuestSwapChainDesc {
        native: SwapChainDesc {
            width: word(0),
            height: word(4),
            format: format(word(16))?,
            buffer_count: word(40),
            effect,
            output: Output::Window {
                handle: window,
                extent: host.window_extent(window)?,
            },
        },
        windowed: word(tail) != 0,
        details: SwapChainDetails {
            refresh: [word(8), word(12)],
            scanline_ordering: word(20),
            scaling: word(24),
            samples: word(28),
            sample_pattern,
            usage,
            flags,
            ..Default::default()
        },
    })
}
