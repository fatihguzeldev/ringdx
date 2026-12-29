use super::{
    Error, Host, Interface, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{CpuAccess, TextureStorage, TextureUsage, queries::FORMAT_DISPLAY},
    dxgi::{self, DisplayMode, Factory, Monitor, MonitorDesc, MonitorTarget, Scanout},
    graphics::{Clear, Image, PixelFormat, Renderer, TypedFormat},
};

pub(super) fn lookup(host: &impl Host, target: MonitorTarget) -> Result<MonitorDesc> {
    let desc = host.dxgi_monitor(target)?;
    let matches = match target {
        MonitorTarget::AdapterIndex { adapter_luid, .. } => desc.adapter_luid == adapter_luid,
        MonitorTarget::Handle {
            adapter_luid,
            handle,
        } => desc.adapter_luid == adapter_luid && desc.handle == handle,
        MonitorTarget::Window(_) => true,
    };
    if !matches
        || desc.handle == 0
        || host.pointer_width() == crate::graphics::PointerWidth::Bits32
            && desc.handle > u32::MAX as u64
    {
        return Err(Error::INVALID_CALL);
    }
    Ok(desc)
}

impl Process {
    pub(super) fn enum_monitor_output(
        &mut self,
        host: &mut impl Host,
        adapter: &dxgi::Adapter,
        index: u32,
        address: u64,
    ) -> Result<u64> {
        if address == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        memory::validate_output(host, address, memory::pointer_bytes(host))?;
        if adapter.parent().has_output_snapshot() {
            let monitor = adapter.enum_output(index)?;
            self.output(
                host,
                address,
                Object::Monitor(monitor),
                Interface::DxgiOutput,
            )?;
            return Ok(0);
        }
        self.monitor_output(
            host,
            adapter.parent(),
            MonitorTarget::AdapterIndex {
                adapter_luid: adapter.desc().luid,
                index,
            },
            address,
        )
    }

    pub(super) fn monitor_output(
        &mut self,
        host: &mut impl Host,
        factory: &Factory,
        target: MonitorTarget,
        address: u64,
    ) -> Result<u64> {
        if address == 0 {
            return Err(Error::INVALID_CALL);
        }
        memory::validate_output(host, address, memory::pointer_bytes(host))?;
        let desc = lookup(host, target)?;
        let monitor = factory.live_output(desc.adapter_luid, desc.handle)?;
        self.output(
            host,
            address,
            Object::Monitor(monitor),
            Interface::DxgiOutput,
        )?;
        Ok(0)
    }

    pub(super) async fn dxgi_output_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        monitor: &Monitor,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            6 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                self.output(host, args[1], Object::Adapter(monitor.adapter.clone()), iid)?;
                Ok(0)
            }
            7 => {
                args.count(1)?;
                description(host, monitor, args[0])
            }
            8 | 19 => {
                args.count(4)?;
                display_modes(host, monitor, args, slot == 19)
            }
            9 | 20 => {
                args.count(3)?;
                let revised = slot == 20;
                let stereo = if revised {
                    let bytes = memory::read::<32>(host, args[0])?;
                    memory::at_u32(&bytes, 28) != 0
                } else {
                    false
                };
                let mut input = read_mode(host, args[0])?;
                let size = if revised { 32 } else { 28 };
                memory::validate_output(host, args[1], size)?;
                let device = if args[2] != 0 {
                    let Object::Device(device) = self.get(host, args[2], Interface::Unknown)?
                    else {
                        return Err(Error::INVALID_CALL);
                    };
                    let dxgi = device.dxgi_device();
                    dxgi.check_live()?;
                    if !dxgi.adapter().same_session(&monitor.adapter)
                        || dxgi.adapter().desc().luid != monitor.adapter.desc().luid
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    Some(device)
                } else {
                    None
                };
                let output = output_description(host, monitor)?;
                let current = nominal_mode(output, PixelFormat::Argb8888)?;
                let mut catalog = if stereo {
                    if !output.attached_to_desktop {
                        return Err(dxgi::Error::NOT_FOUND.into());
                    }
                    host.dxgi_stereo_display_modes(monitor.target(), false)?
                } else {
                    display_catalog(host, monitor, output)?
                };
                if let Some(device) = &device {
                    catalog.retain(|mode| {
                        mode.format
                            .and_then(|format| super::textures::raw_format(format).ok())
                            .is_some_and(|format| {
                                device
                                    .check_format_support(format)
                                    .is_ok_and(|flags| flags & FORMAT_DISPLAY != 0)
                            })
                    });
                }
                let format = match input.format {
                    Some(format) => format,
                    None if device.is_none() => return Err(Error::INVALID_CALL),
                    None => catalog
                        .iter()
                        .find(|mode| mode.format == current.format)
                        .or_else(|| catalog.first())
                        .and_then(|mode| mode.format)
                        .ok_or(dxgi::Error::NOT_FOUND)?,
                };
                input.format = Some(format);
                let mode = dxgi::closest_mode(catalog, input, current)?;
                let mut bytes = [0; 32];
                bytes[..28].copy_from_slice(&encode_mode(mode)?);
                bytes[28..].copy_from_slice(&u32::from(stereo).to_le_bytes());
                memory::bytes(host, args[1], &bytes[..size])
            }
            10 => {
                args.count(0)?;
                let desc = output_description(host, monitor)?;
                if !desc.attached_to_desktop || !monitor.is_connected() {
                    return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
                }
                let tick = host.dxgi_wait_for_vblank(monitor.target())?;
                monitor.wait_for_vblank(tick).await?;
                Ok(0)
            }
            11 => {
                args.count(2)?;
                let Object::Device(device) = self.get(host, args[0], Interface::Unknown)? else {
                    return Err(Error::INVALID_CALL);
                };
                if !output_description(host, monitor)?.attached_to_desktop {
                    return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
                }
                monitor.take_ownership(device.dxgi_device(), self.process_id)?;
                Ok(0)
            }
            12 => {
                args.count(0)?;
                monitor.release_ownership(self.process_id);
                Ok(0)
            }
            13 => {
                args.count(1)?;
                if !output_description(host, monitor)?.attached_to_desktop {
                    return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
                }
                gamma_capabilities(host, args[0])
            }
            14 => {
                args.count(1)?;
                let bytes = memory::read::<{ dxgi::GAMMA_BYTES }>(host, args[0])?;
                monitor.set_gamma(self.process_id, dxgi::GammaControl::decode(&bytes)?)?;
                Ok(0)
            }
            15 => {
                args.count(1)?;
                let mut bytes = [0; dxgi::GAMMA_BYTES];
                monitor.read_gamma(self.process_id, &mut bytes)?;
                memory::bytes(host, args[0], &bytes)
            }
            16 | 17 | 21 => {
                args.count(1)?;
                let interface = if slot == 21 {
                    Interface::Unknown
                } else {
                    Interface::DxgiSurface
                };
                let Object::Texture2D(texture) = self.get(host, args[0], interface)? else {
                    return Err(Error::INVALID_CALL);
                };
                if slot == 21 && !super::surface::has_surface(&texture) {
                    return Err(Error::INVALID_CALL);
                }
                let device = texture.device();
                device.dxgi_device().check_renderer(renderer)?;
                if slot == 16 {
                    monitor.validate_scanout(device.dxgi_device())?;
                    let TextureStorage::BackBuffer(back_buffer) = &texture.storage else {
                        return Err(Error::INVALID_CALL);
                    };
                    let image = texture.image();
                    if image.leased() {
                        return Err(Error::INVALID_CALL);
                    }
                    let rotation =
                        back_buffer.scanout_rotation(output_description(host, monitor)?.rotation);
                    let snapshot =
                        Image::gpu_surface(image.width(), image.height(), image.format())
                            .map_err(dxgi::Error::from)?;
                    if image.sample_count() == 1 {
                        renderer.copy_rect(image, image.bounds(), &snapshot, 0, 0)
                    } else {
                        renderer.resolve_color(image, &snapshot)
                    }
                    .map_err(|error| device.render_error(error))?;
                    monitor.publish_frame(device.dxgi_device(), Some((&snapshot, rotation)));
                } else {
                    let frame = monitor.frame(device.dxgi_device())?;
                    if !matches!(
                        texture.desc().usage,
                        TextureUsage::Staging(CpuAccess::Write | CpuAccess::ReadWrite)
                    ) || texture.image().leased()
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    match frame {
                        Scanout::Visible(image, rotation) => {
                            renderer.copy_display_image(&image, texture.image(), rotation)
                        }
                        Scanout::Masked => renderer.clear(Clear {
                            target: texture.image(),
                            depth: None,
                            rects: &[],
                            color: Some([0., 0., 0., 1.]),
                            z: None,
                            stencil: None,
                        }),
                    }
                    .map_err(|error| device.render_error(error))?;
                }
                Ok(0)
            }
            18 => {
                args.count(1)?;
                memory::validate_output(host, args[0], 32)?;
                monitor.require_fullscreen()?;
                let stats = host.dxgi_output_frame_statistics(monitor.target())?;
                super::fullscreen::write_statistics(host, args[0], stats)
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }
}

pub(super) fn description(host: &mut impl Host, monitor: &Monitor, address: u64) -> Result<u64> {
    if address == 0 {
        return Err(Error::INVALID_CALL);
    }
    let mut bytes = [0; 96];
    let size = encode_description(host, monitor, &mut bytes)?;
    memory::bytes(host, address, &bytes[..size])
}

pub(super) fn description1(host: &mut impl Host, monitor: &Monitor, address: u64) -> Result<u64> {
    let mut bytes = [0; 152];
    let base = encode_description(host, monitor, &mut bytes)?;
    bytes[base..base + 4].copy_from_slice(&8u32.to_le_bytes());
    // Full-range RGB G22 / Rec.709, D65 white and 80-nit SDR reference.
    let color = [
        0.64f32, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290, 0.0, 80.0, 80.0,
    ];
    bytes[base + 8..base + 52].copy_from_slice(color.map(f32::to_le_bytes).as_flattened());
    let size = (base + 52).next_multiple_of(memory::pointer_bytes(host));
    memory::bytes(host, address, &bytes[..size])
}

fn encode_description(host: &impl Host, monitor: &Monitor, bytes: &mut [u8]) -> Result<usize> {
    let desc = output_description(host, monitor)?;
    for (target, code_unit) in bytes[..64].chunks_exact_mut(2).zip(desc.device_name) {
        target.copy_from_slice(&code_unit.to_le_bytes());
    }
    for (target, coordinate) in bytes[64..80].chunks_exact_mut(4).zip(desc.desktop_rect) {
        target.copy_from_slice(&coordinate.to_le_bytes());
    }
    bytes[80..84].copy_from_slice(&u32::from(desc.attached_to_desktop).to_le_bytes());
    bytes[84..88].copy_from_slice(&desc.rotation.to_le_bytes());
    let pointer = memory::pointer_bytes(host);
    let size = 88 + pointer;
    bytes[88..size].copy_from_slice(&desc.handle.to_le_bytes()[..pointer]);
    Ok(size)
}

fn output_description(host: &impl Host, monitor: &Monitor) -> Result<MonitorDesc> {
    if let Some(desc) = monitor.adapter.monitor_description(monitor.handle) {
        if host.pointer_width() == crate::graphics::PointerWidth::Bits32
            && desc.handle > u32::MAX as u64
        {
            return Err(Error::INVALID_CALL);
        }
        return Ok(desc);
    }
    lookup(host, monitor.target())
}

fn nominal_mode(output: MonitorDesc, format: PixelFormat) -> Result<DisplayMode> {
    let [left, top, right, bottom] = output.desktop_rect;
    if right <= left || bottom <= top {
        return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
    }
    Ok(DisplayMode {
        extent: [right.abs_diff(left), bottom.abs_diff(top)],
        refresh: [60, 1],
        format: Some(format),
        scanline_ordering: 1,
        scaling: 1,
    })
}

fn display_catalog(
    host: &impl Host,
    monitor: &Monitor,
    output: MonitorDesc,
) -> Result<Vec<DisplayMode>> {
    if !output.attached_to_desktop {
        return Ok(Vec::new());
    }
    if let Some(modes) = host.dxgi_display_modes(monitor.target())? {
        return Ok(modes);
    }
    [
        PixelFormat::Argb8888,
        PixelFormat::Abgr8888,
        PixelFormat::Typed(TypedFormat::Rgb10A2Unorm),
        PixelFormat::Typed(TypedFormat::Rgba16Float),
    ]
    .into_iter()
    .map(|format| nominal_mode(output, format))
    .collect()
}

fn display_modes(
    host: &mut impl Host,
    monitor: &Monitor,
    args: Arguments<'_>,
    revised: bool,
) -> Result<u64> {
    memory::validate_output(host, args[2], 4)?;
    let format = super::textures::format(args.u32(0))?;
    let output = output_description(host, monitor)?;
    let flags = args.u32(1);
    if flags & !(if revised { 15 } else { 3 }) != 0 {
        return Err(Error::INVALID_CALL);
    }
    let modes = dxgi::matching_modes(display_catalog(host, monitor, output)?, format, flags & 3)?;
    let stereo = if revised && flags & 4 != 0 && output.attached_to_desktop {
        dxgi::matching_modes(
            host.dxgi_stereo_display_modes(monitor.target(), flags & 8 != 0)?,
            format,
            flags & 3,
        )?
    } else {
        Vec::new()
    };
    let total = modes
        .len()
        .checked_add(stereo.len())
        .ok_or(Error::OUT_OF_MEMORY)?;
    let count = u32::try_from(total).map_err(|_| Error::OUT_OF_MEMORY)?;
    let count_bytes = count.to_le_bytes();
    if args[3] == 0 {
        return memory::bytes(host, args[2], &count_bytes);
    }
    if count > u32::from_le_bytes(memory::read(host, args[2])?) {
        memory::bytes(host, args[2], &count_bytes)?;
        return Err(dxgi::Error::MORE_DATA.into());
    }
    let length = total
        .checked_mul(if revised { 32 } else { 28 })
        .ok_or(Error::OUT_OF_MEMORY)?;
    memory::validate_output(host, args[3], length)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for (stereo, modes) in [(0u32, modes), (1, stereo)] {
        for mode in modes {
            bytes.extend_from_slice(&encode_mode(mode)?);
            if revised {
                bytes.extend_from_slice(&stereo.to_le_bytes());
            }
        }
    }
    host.publish(&[
        Write {
            address: args[2],
            value: Value::Bytes(&count_bytes),
        },
        Write {
            address: args[3],
            value: Value::Bytes(&bytes),
        },
    ])?;
    Ok(0)
}

pub(super) fn read_mode(host: &impl Host, address: u64) -> Result<DisplayMode> {
    let bytes = memory::read::<28>(host, address)?;
    let word = |field: usize| memory::at_u32(&bytes, field * 4);
    let format = if word(4) == 0 {
        None
    } else {
        Some(super::textures::format(word(4))?)
    };
    Ok(DisplayMode {
        extent: [word(0), word(1)],
        refresh: [word(2), word(3)],
        format,
        scanline_ordering: word(5),
        scaling: word(6),
    })
}

pub(super) fn encode_mode(mode: DisplayMode) -> Result<[u8; 28]> {
    let format = mode
        .format
        .map(super::textures::raw_format)
        .transpose()?
        .unwrap_or(0);
    let fields = [
        mode.extent[0],
        mode.extent[1],
        mode.refresh[0],
        mode.refresh[1],
        format,
        mode.scanline_ordering,
        mode.scaling,
    ];
    let mut bytes = [0; 28];
    for (slot, word) in bytes.chunks_exact_mut(4).zip(fields) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    Ok(bytes)
}

fn gamma_capabilities(host: &mut impl Host, address: u64) -> Result<u64> {
    let mut bytes = [0; (4 + 1025) * 4];
    for (slot, word) in bytes.chunks_exact_mut(4).zip(
        [1, 1.0f32.to_bits(), 0, dxgi::GAMMA_POINTS as u32]
            .into_iter()
            .chain(
                (0..dxgi::GAMMA_POINTS)
                    .map(|i| (i as f32 / (dxgi::GAMMA_POINTS - 1) as f32).to_bits()),
            ),
    ) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    memory::bytes(host, address, &bytes)
}
