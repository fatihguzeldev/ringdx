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
        let Object::Device(device) = self.get(host, args[0], Interface::Unknown)? else {
            return Err(Error::INVALID_CALL);
        };
        let desc = creation::swap_chain_desc(host, args[1])?;
        let mut chain =
            CreatedSwapChain::create(factory, renderer, device, desc.native, desc.details).await?;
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
