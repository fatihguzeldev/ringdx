use super::{
    Error, Host, Interface, Object, Process, Result, creation,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::creation::CreatedSwapChain,
    dxgi::{self, Output, SwapEffect},
    graphics::Renderer,
};
use std::{cell::RefCell, rc::Rc};

use super::d3d12::Object as Object12;
use crate::{direct3d::d3d12::CommandQueue, direct3d11::Device};

pub(super) enum Source {
    Immediate(Device),
    Direct(CommandQueue),
}

impl Source {
    pub(super) fn device(&self) -> &dxgi::Device {
        match self {
            Self::Immediate(device) => device.dxgi_device(),
            Self::Direct(queue) => queue.device().dxgi_device(),
        }
    }

    pub(super) async fn create(
        self,
        factory: &dxgi::Factory,
        renderer: &mut impl Renderer,
        desc: dxgi::SwapChainDesc,
        details: dxgi::SwapChainDetails,
    ) -> Result<Chain> {
        match self {
            Self::Immediate(device) => Ok(Chain::Immediate(
                CreatedSwapChain::create(factory, renderer, device, desc, details).await?,
            )),
            Self::Direct(queue) => Ok(Chain::Direct(
                factory
                    .create_for_queue_with_details(&queue, renderer, desc, details)
                    .await?,
            )),
        }
    }
}

// D3D10/11 own binding release on successful flip. A queue chain has no
// immediate context: its current slot and device come from DXGI.
pub(super) enum Chain {
    Immediate(CreatedSwapChain),
    Direct(dxgi::SwapChain),
}

impl Chain {
    pub(super) fn dxgi(&self) -> &dxgi::SwapChain {
        match self {
            Self::Immediate(chain) => chain.dxgi(),
            Self::Direct(chain) => chain,
        }
    }

    pub(super) fn dxgi_mut(&mut self) -> &mut dxgi::SwapChain {
        match self {
            Self::Immediate(chain) => chain.dxgi_mut(),
            Self::Direct(chain) => chain,
        }
    }

    pub(super) fn immediate_device(&self) -> Option<&Device> {
        match self {
            Self::Immediate(chain) => Some(chain.device()),
            Self::Direct(_) => None,
        }
    }

    pub(super) fn device_object(&self) -> Object {
        match self {
            Self::Immediate(chain) => Object::Device(chain.device().clone()),
            Self::Direct(chain) => Object::D3d12(Object12::Device(
                chain.present_queue().unwrap().device().clone(),
            )),
        }
    }

    pub(super) fn buffer(&self, index: u32) -> Result<Object> {
        let buffer = self.dxgi().get_buffer(index)?;
        Ok(match self {
            Self::Immediate(chain) => {
                Object::Texture2D(chain.device().texture_from_back_buffer(buffer)?)
            }
            Self::Direct(_) => {
                let device = buffer
                    .direct_queue()
                    .ok_or(Error::INVALID_CALL)?
                    .device()
                    .clone();
                let texture = device
                    .texture_from_back_buffer(buffer)
                    .map_err(dxgi::Error::from)?;
                Object::D3d12(Object12::Texture(texture))
            }
        })
    }

    pub(super) async fn present(
        &mut self,
        renderer: &mut impl Renderer,
        interval: u32,
        flags: u32,
        parameters: Option<dxgi::PresentParameters<'_>>,
    ) -> Result<dxgi::PresentStatus> {
        match (self, parameters) {
            (Self::Immediate(chain), None) => chain.present(renderer, interval, flags).await,
            (Self::Immediate(chain), Some(params)) => {
                chain.present1(renderer, interval, flags, params).await
            }
            (Self::Direct(chain), None) => Ok(chain.present(renderer, interval, flags).await?),
            (Self::Direct(chain), Some(params)) => {
                Ok(chain.present1(renderer, interval, flags, params).await?)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    pub(super) masks: Option<Vec<u32>>,
    pub(super) queues: Option<Vec<CommandQueue>>,
}

impl Process {
    pub(super) fn chain_source(&self, host: &impl Host, address: u64) -> Result<Source> {
        match self.get(host, address, Interface::Unknown)? {
            Object::Device(device) => Ok(Source::Immediate(device)),
            Object::D3d12(Object12::Queue(queue))
                if queue.device().process() == self.process_id =>
            {
                Ok(Source::Direct(queue))
            }
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub(super) fn resize_bindings(
        &self,
        host: &impl Host,
        reference: super::InterfaceRef,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<Bindings> {
        args.count(if slot == 43 { 8 } else { 7 })?;
        let Object::SwapChain(chain) = self.object(reference)? else {
            return Err(Error::INVALID_CALL);
        };
        let chain = chain.try_borrow().map_err(|_| Error::INVALID_CALL)?;
        if chain.immediate_device().is_some() && (slot == 39 || args[5] != 0 || args[6] != 0) {
            return Err(Error::INVALID_CALL);
        }
        let count = match args.u32(0) {
            0 => chain.dxgi().desc().buffer_count,
            other => other,
        };
        drop(chain);
        if !(1..=dxgi::SwapChain::MAX_BUFFERS).contains(&count) {
            return Err(Error::INVALID_CALL);
        }
        let count = count as usize;
        let width = memory::pointer_bytes(host);
        for (address, bytes) in [(args[5], count * 4), (args[6], count * width)] {
            if address != 0 {
                memory::span(host, address, bytes)?;
                host.validate_read(address, bytes)?;
            }
        }
        let mut bindings = Bindings::default();
        if args[5] != 0 {
            let mut masks = Vec::new();
            masks
                .try_reserve_exact(count)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for i in 0..count {
                masks.push(u32::from_le_bytes(memory::read(
                    host,
                    args[5] + (i * 4) as u64,
                )?));
            }
            bindings.masks = Some(masks);
        }
        if args[6] != 0 {
            let mut queues = Vec::new();
            queues
                .try_reserve_exact(count)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for i in 0..count {
                let address = memory::pointer(host, args[6] + (i * width) as u64)?;
                let Object::D3d12(Object12::Queue(queue)) = self
                    .get(host, address, Interface::Unknown)
                    .map_err(|_| Error::INVALID_CALL)?
                else {
                    return Err(Error::INVALID_CALL);
                };
                queues.push(queue);
            }
            bindings.queues = Some(queues);
        }
        Ok(bindings)
    }
}

impl Process {
    pub(super) async fn factory_create_swap_chain(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        factory: &dxgi::Factory,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        if args[1] == 0 || args[2] == 0 {
            return Err(Error::INVALID_CALL);
        }
        memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
        let source = self.chain_source(host, args[0])?;
        let desc = creation::swap_chain_desc(host, args[1])?;
        let mut chain = source
            .create(factory, renderer, desc.native, desc.details)
            .await?;
        let status = desc.initialize(host, chain.dxgi_mut(), self.process_id)?;
        self.output(
            host,
            args[2],
            Object::SwapChain(Rc::new(RefCell::new(chain))),
            Interface::DxgiSwapChain,
        )?;
        Ok(status)
    }
}

pub(super) fn get_desc(host: &mut impl Host, address: u64, chain: &dxgi::SwapChain) -> Result<u64> {
    if address == 0 {
        return Err(Error::INVALID_CALL);
    }
    chain.device().check_live()?;
    let desc = chain.desc();
    let details = chain.details();
    let (window_offset, size) = creation::swap_chain_layout(host);
    let pointer_size = memory::pointer_bytes(host);
    let tail = window_offset + pointer_size;
    let mut bytes = [0; 72];
    let words = [
        desc.width,
        desc.height,
        details.refresh[0],
        details.refresh[1],
        super::textures::raw_format(desc.format)?,
        details.scanline_ordering,
        details.scaling,
        details.samples,
        details.sample_pattern as u32,
        details.usage,
        desc.buffer_count,
    ];
    for (bytes, word) in bytes.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    let handle = match desc.output {
        Output::Window { handle, .. } => handle,
        Output::Headless => 0,
    };
    bytes[window_offset..tail].copy_from_slice(&handle.to_le_bytes()[..pointer_size]);
    let windowed = u32::from(chain.active_fullscreen().is_none());
    bytes[tail..tail + 4].copy_from_slice(&windowed.to_le_bytes());
    let effect = match desc.effect {
        SwapEffect::Discard => 0u32,
        SwapEffect::Sequential => 1,
        SwapEffect::FlipSequential => 3,
        SwapEffect::FlipDiscard => 4,
    };
    bytes[tail + 4..tail + 8].copy_from_slice(&effect.to_le_bytes());
    bytes[tail + 8..tail + 12].copy_from_slice(&details.flags.to_le_bytes());
    memory::bytes(host, address, &bytes[..size])
}

pub(super) fn resize_target(
    host: &mut impl Host,
    address: u64,
    chain: &mut dxgi::SwapChain,
) -> Result<u64> {
    if address == 0 {
        return Err(Error::INVALID_CALL);
    }
    let mode = memory::read::<28>(host, address)?;
    let extent = [memory::at_u32(&mode, 0), memory::at_u32(&mode, 4)];
    if extent.contains(&0) {
        return Err(Error::INVALID_CALL);
    }
    let format = memory::at_u32(&mode, 16);
    let mode = dxgi::DisplayMode {
        extent,
        refresh: [memory::at_u32(&mode, 8), memory::at_u32(&mode, 12)],
        format: if format == 0 {
            None
        } else {
            Some(creation::format(format)?)
        },
        scanline_ordering: memory::at_u32(&mode, 20),
        scaling: memory::at_u32(&mode, 24),
    };
    if mode.scanline_ordering > 3 || mode.scaling > 2 {
        return Err(Error::INVALID_CALL);
    }
    if let Some(status) = super::fullscreen::resize_target(chain, mode)? {
        return Ok(status);
    }
    let Output::Window { handle, .. } = chain.desc().output else {
        return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
    };
    let extent = host.resize_window(handle, extent)?;
    chain.set_window_extent(extent)?;
    Ok(0)
}
