use super::{
    Error, Host, Interface, InterfaceRef, NO_INTERFACE, NOT_IMPLEMENTED, Object, Process, Result,
    creation,
    memory::{self, Arguments},
};
use crate::{
    dxgi::{
        self, NotificationTarget, Output, PresentParameters, PresentScroll, PresentStatus,
        SwapChain, SwapChainDesc, SwapChainDetails, SwapChainTarget, SwapEffect,
    },
    graphics::{Rect, Renderer, modern::SamplePattern},
};
use std::{cell::RefCell, rc::Rc};

pub(super) struct VersionedChainRequest {
    pub device: u64,
    pub target: SwapChainTarget,
    pub window: u64,
    pub desc: u64,
    pub desc2: bool,
    pub fullscreen: u64,
    pub restriction: u64,
    pub output: u64,
    pub target_lease: Option<Box<dyn dxgi::CoreWindowLease>>,
}

impl Process {
    pub(super) async fn dxgi_factory2_present_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        factory: &dxgi::Factory,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let request = match slot {
            14 => {
                args.count(0)?;
                return Ok(0);
            }
            15 | 32 => {
                args.count(6)?;
                VersionedChainRequest {
                    device: args[0],
                    target: SwapChainTarget::Hwnd,
                    window: args[1],
                    desc: args[2],
                    fullscreen: args[3],
                    restriction: args[4],
                    output: args[5],
                    desc2: slot >= 32,
                    target_lease: None,
                }
            }
            16 | 33 => {
                args.count(5)?;
                VersionedChainRequest {
                    device: args[0],
                    target: SwapChainTarget::CoreWindow(args[1]),
                    window: 0,
                    desc: args[2],
                    fullscreen: 0,
                    restriction: args[3],
                    output: args[4],
                    desc2: slot >= 32,
                    target_lease: None,
                }
            }
            18 | 19 | 21 | 22 => return register_notification(host, factory, slot, args),
            20 | 23 => {
                args.count(1)?;
                factory.unregister_notification(args.u32(0), slot == 20)?;
                return Ok(0);
            }
            24 | 34 => {
                args.count(4)?;
                VersionedChainRequest {
                    device: args[0],
                    target: SwapChainTarget::Composition,
                    window: 0,
                    desc: args[1],
                    fullscreen: 0,
                    restriction: args[2],
                    output: args[3],
                    desc2: slot >= 32,
                    target_lease: None,
                }
            }
            _ => return Err(NOT_IMPLEMENTED),
        };
        self.create_dxgi_versioned_chain(host, renderer, factory, request)
            .await
    }

    pub(super) async fn create_dxgi_versioned_chain(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        factory: &dxgi::Factory,
        request: VersionedChainRequest,
    ) -> Result<u64> {
        memory::validate_output(host, request.output, memory::pointer_bytes(host))?;
        let source = self.chain_source(host, request.device)?;
        let (mut desc, mut details) = read_swap_chain_desc(host, request.desc, request.target)?;
        if request.desc2 {
            memory::span(host, request.desc, 52)?;
            let color = u32::from_le_bytes(memory::read(host, request.desc + 48)?);
            if desc.check_color_space_support(color)? == 0 {
                return Err(Error::UNSUPPORTED);
            }
        }
        let windowed = if request.fullscreen != 0 {
            let bytes = memory::read::<20>(host, request.fullscreen)?;
            let word = |index: usize| memory::at_u32(&bytes, 4 * index);
            details.refresh = [word(0), word(1)];
            details.scanline_ordering = word(2);
            details.scaling = word(3);
            word(4) != 0
        } else {
            true
        };
        let restriction = if request.restriction == 0 {
            None
        } else {
            let Object::Monitor(output) =
                self.get(host, request.restriction, Interface::DxgiOutput)?
            else {
                return Err(Error::INVALID_CALL);
            };
            let adapter = source.device().adapter();
            if !adapter.same_session(&output.adapter)
                || adapter.desc().luid != output.adapter.desc().luid
                || !output.is_connected()
            {
                return Err(Error::INVALID_CALL);
            }
            Some(output)
        };
        let lease = match request.target {
            SwapChainTarget::CoreWindow(reference) => {
                if reference == 0 {
                    return Err(Error::INVALID_CALL);
                }
                Some(host.dxgi_retain_core_window(reference)?)
            }
            _ => request.target_lease,
        };
        let window = lease
            .as_ref()
            .map_or(request.window, |lease| lease.window());
        if window != 0 {
            desc.output = Output::Window {
                handle: window,
                extent: host.window_extent(window)?,
            };
        } else if request.target != SwapChainTarget::Composition {
            return Err(Error::INVALID_CALL);
        }
        if matches!(request.target, SwapChainTarget::CoreWindow(_)) {
            details.target = SwapChainTarget::CoreWindow(window);
        }
        let mut created = source.create(factory, renderer, desc, details).await?;
        let chain = created.dxgi_mut();
        chain.set_restriction(restriction.clone());
        if let Some(lease) = lease {
            chain.retain_core_window(lease);
        }
        let status = if windowed {
            0
        } else {
            super::fullscreen::enter_fullscreen(host, chain, restriction, true, self.process_id)?
        };
        self.output(
            host,
            request.output,
            Object::SwapChain(Rc::new(RefCell::new(created))),
            if request.desc2 {
                Interface::DxgiSwapChain5
            } else {
                Interface::DxgiSwapChain1
            },
        )?;
        Ok(status)
    }

    pub(super) async fn dxgi_present1(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        // The exclusive process borrow keeps the decoded array stable across
        // queue admission. No guest pointers survive decoding.
        let scroll = decode_present_parameters(host, args[2], &mut self.present_dirty)?;
        let Object::SwapChain(chain) = &mut self
            .entries
            .get_mut(&reference.id)
            .ok_or(super::POINTER)?
            .object
        else {
            return Err(NO_INTERFACE);
        };
        let chain = Rc::get_mut(chain).ok_or(Error::INVALID_CALL)?.get_mut();
        update_window_extent(host, chain.dxgi_mut())?;
        let status = chain
            .present(
                renderer,
                args.u32(0),
                args.u32(1),
                Some(PresentParameters {
                    dirty: &self.present_dirty,
                    scroll,
                }),
            )
            .await?;
        Ok(present_status(status))
    }

    pub(super) fn dxgi_swap_chain1_call(
        &mut self,
        host: &mut impl Host,
        chain: &Rc<RefCell<super::swap_chain::Chain>>,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let mut chain = chain.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
        let chain = chain.dxgi_mut();
        chain.device().check_live()?;
        match slot {
            18 | 41 => {
                args.count(1)?;
                let desc = chain.desc();
                let details = chain.details();
                let effect = match desc.effect {
                    SwapEffect::Discard => 0,
                    SwapEffect::Sequential => 1,
                    SwapEffect::FlipSequential => 3,
                    SwapEffect::FlipDiscard => 4,
                };
                let words = [
                    desc.width,
                    desc.height,
                    super::textures::raw_format(desc.format)?,
                    0,
                    details.samples,
                    details.sample_pattern as u32,
                    details.usage,
                    desc.buffer_count,
                    details.scaling_mode,
                    effect,
                    details.alpha_mode,
                    details.flags,
                    desc.color_space(),
                ]
                .map(u32::to_le_bytes);
                let count = if slot == 41 { 13 } else { 12 };
                memory::bytes(host, args[0], words[..count].as_flattened())
            }
            19 => {
                args.count(1)?;
                if chain.target() == SwapChainTarget::Composition {
                    return Err(Error::INVALID_CALL);
                }
                let details = chain.details();
                write_words(
                    host,
                    args[0],
                    [
                        details.refresh[0],
                        details.refresh[1],
                        details.scanline_ordering,
                        details.scaling,
                        u32::from(chain.active_fullscreen().is_none()),
                    ],
                )
            }
            20 => {
                args.count(1)?;
                let Output::Window { handle, .. } = chain.output() else {
                    return Err(Error::INVALID_CALL);
                };
                if chain.target() != SwapChainTarget::Hwnd {
                    return Err(Error::INVALID_CALL);
                }
                memory::bytes(
                    host,
                    args[0],
                    &handle.to_le_bytes()[..memory::pointer_bytes(host)],
                )
            }
            21 => {
                args.count(2)?;
                let SwapChainTarget::CoreWindow(window) = chain.target() else {
                    return Err(NO_INTERFACE);
                };
                let iid = memory::read::<16>(host, args[0])?;
                memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
                host.dxgi_publish_core_window(window, iid, args[1])?;
                Ok(0)
            }
            23 => {
                args.count(0)?;
                Ok(0)
            }
            24 => {
                args.count(1)?;
                self.output_optional(
                    host,
                    args[0],
                    chain.restriction().cloned().map(Object::Monitor),
                    Interface::DxgiOutput,
                )
            }
            25 => {
                args.count(1)?;
                let bytes = memory::read::<16>(host, args[0])?;
                chain.set_background(std::array::from_fn(|index| {
                    f32::from_bits(memory::at_u32(&bytes, 4 * index))
                }))?;
                Ok(0)
            }
            26 => {
                args.count(1)?;
                write_words(host, args[0], chain.background().map(f32::to_bits))
            }
            27 => {
                args.count(1)?;
                chain.set_rotation(args.u32(0))?;
                Ok(0)
            }
            28 => {
                args.count(1)?;
                write_words(host, args[0], [chain.rotation()])
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}

pub(super) fn update_window_extent(host: &impl Host, chain: &mut SwapChain) -> Result<()> {
    if chain.target() != SwapChainTarget::Composition
        && let Output::Window { handle, .. } = chain.output()
    {
        chain.set_window_extent(host.window_extent(handle)?)?;
    }
    Ok(())
}

pub(super) fn present_status(status: PresentStatus) -> u64 {
    if status == PresentStatus::Occluded {
        0x087a0001
    } else {
        0
    }
}

pub(super) fn validate_flags(host: &impl Host, flags: u32) -> Result<()> {
    if flags & dxgi::GDI_COMPATIBLE != 0 && !host.dxgi_gdi_available() {
        return Err(Error::UNSUPPORTED);
    }
    Ok(())
}

fn read_swap_chain_desc(
    host: &impl Host,
    address: u64,
    target: SwapChainTarget,
) -> Result<(SwapChainDesc, SwapChainDetails)> {
    let bytes = memory::read::<48>(host, address)?;
    let word = |index: usize| memory::at_u32(&bytes, 4 * index);
    if target == SwapChainTarget::Composition && (word(0) == 0 || word(1) == 0) {
        return Err(Error::INVALID_CALL);
    }
    let usage = word(6);
    if usage & !(0x10 | 0x20 | 0x40 | 0x400) != 0 {
        return Err(Error::INVALID_CALL);
    }
    if word(3) != 0 || usage & (0x10 | 0x20) == 0 || usage & 0x400 != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let effect = match word(9) {
        0 => SwapEffect::Discard,
        1 => SwapEffect::Sequential,
        3 => SwapEffect::FlipSequential,
        4 => SwapEffect::FlipDiscard,
        _ => return Err(Error::INVALID_CALL),
    };
    let flags = word(11);
    validate_flags(host, flags)?;
    Ok((
        SwapChainDesc {
            width: word(0),
            height: word(1),
            format: creation::format(word(2))?,
            buffer_count: word(7),
            effect,
            output: Output::Headless,
        },
        SwapChainDetails {
            usage,
            target,
            flags,
            versioned: true,
            scaling_mode: word(8),
            alpha_mode: word(10),
            samples: word(4),
            sample_pattern: SamplePattern::from_quality(word(5)).ok_or(Error::INVALID_CALL)?,
            ..Default::default()
        },
    ))
}

fn decode_present_parameters(
    host: &impl Host,
    address: u64,
    dirty: &mut Vec<Rect>,
) -> Result<Option<PresentScroll>> {
    let pointer = memory::pointer_bytes(host);
    let mut bytes = [0; 32];
    memory::span(host, address, pointer * 4)?;
    host.read(address, &mut bytes[..pointer * 4])?;
    let count = memory::at_u32(&bytes, 0) as usize;
    let dirty_address = memory::at_pointer(host, &bytes, pointer);
    let scroll_address = memory::at_pointer(host, &bytes, pointer * 2);
    let offset_address = memory::at_pointer(host, &bytes, pointer * 3);
    if (scroll_address != 0) != (offset_address != 0) {
        return Err(Error::INVALID_CALL);
    }
    dirty.clear();
    if count != 0 {
        let length = count.checked_mul(16).ok_or(Error::INVALID_CALL)?;
        memory::span(host, dirty_address, length)?;
        host.validate_read(dirty_address, length)?;
        dirty
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        // Read contiguous RECTs in bounded batches, without keeping guest memory
        // mapped while we wait for a frame slot or invoking the host per rectangle.
        let mut batch = [[0; 16]; 32];
        while dirty.len() < count {
            let n = (count - dirty.len()).min(batch.len());
            let address = dirty_address + (dirty.len() * 16) as u64;
            host.read(address, batch[..n].as_flattened_mut())?;
            for row in &batch[..n] {
                dirty.push(decode_rect(row)?);
            }
        }
    }
    let scroll = if scroll_address == 0 {
        None
    } else {
        let offset = memory::read::<8>(host, offset_address)?;
        Some(PresentScroll {
            destination: decode_rect(&memory::read(host, scroll_address)?)?,
            offset: [
                memory::at_u32(&offset, 0) as i32,
                memory::at_u32(&offset, 4) as i32,
            ],
        })
    };
    Ok(scroll)
}

fn decode_rect(bytes: &[u8; 16]) -> Result<Rect> {
    let rect = Rect {
        left: memory::at_u32(bytes, 0),
        top: memory::at_u32(bytes, 4),
        right: memory::at_u32(bytes, 8),
        bottom: memory::at_u32(bytes, 12),
    };
    // A guest RECT uses signed LONG coordinates.
    if (rect.left | rect.top | rect.right | rect.bottom) > i32::MAX as u32 {
        return Err(Error::INVALID_CALL);
    }
    Ok(rect)
}

fn register_notification(
    host: &mut impl Host,
    factory: &dxgi::Factory,
    slot: u32,
    args: Arguments<'_>,
) -> Result<u64> {
    let (target, output) = if matches!(slot, 18 | 21) {
        args.count(3)?;
        if args[0] == 0 {
            return Err(Error::INVALID_CALL);
        }
        host.window_extent(args[0])?;
        (
            NotificationTarget::Window {
                handle: args[0],
                message: args.u32(1),
            },
            args[2],
        )
    } else {
        args.count(2)?;
        if args[0] == 0 {
            return Err(Error::INVALID_CALL);
        }
        (NotificationTarget::Event(args[0]), args[1])
    };
    memory::validate_output(host, output, 4)?;
    let stereo = slot <= 19;
    let lease = host.dxgi_register_notification(target, stereo)?;
    let cookie = factory.register_notification(stereo, lease)?;
    if let Err(error) = write_words(host, output, [cookie]) {
        let _ = factory.unregister_notification(cookie, stereo);
        return Err(error);
    }
    Ok(0)
}

fn write_words<const N: usize>(host: &mut impl Host, address: u64, words: [u32; N]) -> Result<u64> {
    let bytes = words.map(u32::to_le_bytes);
    memory::bytes(host, address, bytes.as_flattened())
}
