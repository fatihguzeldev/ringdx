use super::{
    Error, Host, Interface, InterfaceRef, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::Device,
    dxgi::{self, CaptureAcquire, CaptureFrame, CapturePoll, CaptureSession},
    graphics::{Rect, Renderer},
};
use std::{
    future::{Future, pending},
    pin::Pin,
    rc::Rc,
};

pub(super) struct Duplication {
    device: Device,
    monitor: Rc<dxgi::Monitor>,
    source: Rc<CaptureSession>,
}

impl Drop for Duplication {
    fn drop(&mut self) {
        self.source.close();
    }
}

pub(super) struct GuestCaptureAcquire {
    acquire: CaptureAcquire,
    observation: CapturePoll,
    deadline: Pin<Box<dyn Future<Output = ()>>>,
    device: Device,
    reference: InterfaceRef,
    outputs: [u64; 2],
    generations: [u64; 2],
}

pub(super) struct GuestCaptureReply {
    frame: Box<CaptureFrame>,
    acquire: CaptureAcquire,
    device: Device,
    reference: InterfaceRef,
    outputs: [u64; 2],
    generations: [u64; 2],
}

impl GuestCaptureAcquire {
    pub fn prepare(
        host: &impl Host,
        reference: InterfaceRef,
        duplication: &Duplication,
        args: Arguments<'_>,
    ) -> Result<Self> {
        args.count(3)?;
        memory::validate_output_pair(host, (args[1], 48), (args[2], memory::pointer_bytes(host)))?;
        let acquire = duplication.source.begin()?;
        let observation = acquire.poll_frame()?;
        let deadline: Pin<Box<dyn Future<Output = ()>>> = match (&observation, args.u32(0)) {
            (CapturePoll::Pending(_), 0) => return Err(dxgi::Error::WAIT_TIMEOUT.into()),
            (CapturePoll::Pending(_), timeout) if timeout != u32::MAX => {
                Box::pin(host.dxgi_timeout(timeout)?)
            }
            _ => Box::pin(pending()),
        };
        Ok(Self {
            acquire,
            observation,
            deadline,
            device: duplication.device.clone(),
            reference,
            outputs: [args[1], args[2]],
            generations: [
                host.output_generation(args[1], 48),
                host.output_generation(args[2], memory::pointer_bytes(host)),
            ],
        })
    }

    pub async fn wait(self) -> Result<GuestCaptureReply> {
        let Self {
            acquire,
            observation,
            mut deadline,
            device,
            reference,
            outputs,
            generations,
        } = self;
        let frame = acquire.wait(observation, deadline.as_mut()).await?;
        Ok(GuestCaptureReply {
            frame,
            acquire,
            device,
            reference,
            outputs,
            generations,
        })
    }
}

impl GuestCaptureReply {
    pub fn publish(self, process: &mut Process, host: &mut impl Host) -> Result<u64> {
        process.object(self.reference)?;
        self.acquire.check_live()?;
        let [info_address, resource_address] = self.outputs;
        if self.generations
            != [
                host.output_generation(info_address, 48),
                host.output_generation(resource_address, memory::pointer_bytes(host)),
            ]
        {
            return Err(super::POINTER);
        }
        let info = frame_info(&self.frame)?;
        let texture = self.device.texture_from_capture(self.frame.image.clone());
        let object = process.export(Object::Texture2D(texture), Interface::DxgiResource)?;
        process.publish(
            host,
            &[
                Write {
                    address: self.outputs[0],
                    value: Value::Bytes(&info),
                },
                Write {
                    address: self.outputs[1],
                    value: Value::Interface(Some(object)),
                },
            ],
        )?;
        self.acquire.publish(self.frame);
        Ok(0)
    }
}

impl Process {
    pub(super) fn duplicate_dxgi_output(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        monitor: Rc<dxgi::Monitor>,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
        let Object::Device(device) = self.get(host, args[0], Interface::Unknown)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let dxgi = device.dxgi_device();
        dxgi.check_renderer(renderer)?;
        if !dxgi.adapter().same_session(&monitor.adapter)
            || dxgi.adapter().desc().luid != monitor.adapter.desc().luid
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let source = host.dxgi_capture_source(monitor.target())?;
        let session = monitor.adapter.parent().claim_capture(
            self.process_id,
            monitor.clone(),
            dxgi.clone(),
            source,
        )?;
        let object = Duplication {
            device,
            monitor,
            source: Rc::new(session),
        };
        self.output(
            host,
            args[1],
            Object::Duplication(Rc::new(object)),
            Interface::DxgiOutputDuplication,
        )?;
        Ok(0)
    }

    pub(super) async fn dxgi_duplication_call(
        &mut self,
        host: &mut impl Host,
        reference: InterfaceRef,
        duplication: &Duplication,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let source = &duplication.source;
        match slot {
            6 => {
                args.count(2)?;
                let iid = memory::iid(host, args[0])?;
                self.output(
                    host,
                    args[1],
                    Object::Monitor(duplication.monitor.clone()),
                    iid,
                )?;
                Ok(0)
            }
            7 => {
                args.count(1)?;
                let desc = source.description();
                let mut bytes = [0; 36];
                bytes[..28].copy_from_slice(&super::monitor::encode_mode(desc.mode)?);
                write_words(
                    &mut bytes[28..],
                    [desc.rotation, u32::from(desc.system_memory)],
                );
                memory::bytes(host, args[0], &bytes)
            }
            8 => GuestCaptureAcquire::prepare(host, reference, duplication, args)?
                .wait()
                .await?
                .publish(self, host),
            9 | 10 => {
                args.count(3)?;
                let bytes = source.inspect(|frame| {
                    if slot == 9 {
                        dirty_rects(frame)
                    } else {
                        move_rects(frame)
                    }
                })?;
                metadata(host, args.u32(0), args[1], args[2], &bytes, None)
            }
            11 => {
                args.count(4)?;
                let shape = source.inspect(|frame| {
                    frame
                        .cursor_shape
                        .as_ref()
                        .map(|shape| {
                            let mut info = [0; 24];
                            write_words(
                                &mut info,
                                [
                                    shape.kind,
                                    shape.extent[0],
                                    shape.extent[1],
                                    shape.pitch,
                                    shape.hotspot[0] as u32,
                                    shape.hotspot[1] as u32,
                                ],
                            );
                            let mut bytes = Vec::new();
                            bytes
                                .try_reserve_exact(shape.bytes.len())
                                .map_err(|_| dxgi::Error::OUT_OF_MEMORY)?;
                            bytes.extend_from_slice(&shape.bytes);
                            Ok((bytes, info))
                        })
                        .transpose()
                })?;
                let (bytes, info) = shape.unwrap_or_default();
                metadata(
                    host,
                    args.u32(0),
                    args[1],
                    args[2],
                    &bytes,
                    Some((args[3], &info)),
                )
            }
            12 => {
                args.count(1)?;
                let pointer = memory::pointer_bytes(host);
                memory::validate_output(host, args[0], pointer * 2)?;
                if !source.description().system_memory {
                    return Err(dxgi::Error::UNSUPPORTED.into());
                }
                if source.mapping().is_some() {
                    return Err(Error::INVALID_CALL);
                }
                let image = source.inspect(|frame| Ok(frame.image.clone()))?;
                let pitch = i32::try_from(image.pitch()).map_err(|_| Error::INVALID_CALL)?;
                self.borrowed_mappings
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let address = image
                    .try_read(|pixels| host.allocate_mapping(pixels, false))
                    .map_err(dxgi::Error::from)??;
                let mut bytes = [0; 16];
                bytes[..4].copy_from_slice(&pitch.to_le_bytes());
                bytes[pointer..2 * pointer].copy_from_slice(&address.to_le_bytes()[..pointer]);
                let result = memory::span(
                    host,
                    address,
                    image.pitch() as usize * image.height() as usize,
                )
                .and_then(|()| memory::bytes(host, args[0], &bytes[..2 * pointer]));
                if result.is_err() {
                    host.release_mapping(address);
                    return result;
                }
                source.set_mapping(address);
                self.borrowed_mappings.insert(reference.id, address);
                Ok(0)
            }
            13 => {
                args.count(0)?;
                let address = source.take_mapping().ok_or(Error::INVALID_CALL)?;
                self.borrowed_mappings.remove(&reference.id);
                host.release_mapping(address);
                Ok(0)
            }
            14 => {
                args.count(0)?;
                source.release_frame()?;
                Ok(0)
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }
}

fn write_words<const N: usize>(to: &mut [u8], words: [u32; N]) {
    for (slot, word) in to.chunks_exact_mut(4).zip(words) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
}

fn frame_info(frame: &CaptureFrame) -> Result<[u8; 48]> {
    let total = metadata_len(frame.dirty.as_ref().map_or(0, Vec::len), 16)?
        .checked_add(metadata_len(frame.moves.len(), 24)?)
        .ok_or(Error::OUT_OF_MEMORY)?;
    let shape = metadata_len(
        frame
            .cursor_shape
            .as_ref()
            .map_or(0, |shape| shape.bytes.len()),
        1,
    )?;
    let [x, y] = frame.cursor.unwrap_or_default();
    let mut bytes = [0; 48];
    bytes[..8].copy_from_slice(&frame.present_time.to_le_bytes());
    bytes[8..16].copy_from_slice(&frame.mouse_time.to_le_bytes());
    write_words(
        &mut bytes[16..],
        [
            frame.accumulated,
            u32::from(frame.rects_coalesced),
            u32::from(frame.protected_masked_out),
            x as u32,
            y as u32,
            u32::from(frame.cursor.is_some()),
            total,
            shape,
        ],
    );
    Ok(bytes)
}

fn metadata_len(count: usize, size: u32) -> dxgi::Result<u32> {
    u32::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(size))
        .ok_or(dxgi::Error::OUT_OF_MEMORY)
}

fn append_rect(bytes: &mut Vec<u8>, rect: Rect) {
    for value in [rect.left, rect.top, rect.right, rect.bottom] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn dirty_rects(frame: &CaptureFrame) -> dxgi::Result<Vec<u8>> {
    let rects = frame.dirty.as_deref().unwrap_or_default();
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(metadata_len(rects.len(), 16)? as usize)
        .map_err(|_| dxgi::Error::OUT_OF_MEMORY)?;
    for &rect in rects {
        append_rect(&mut bytes, rect);
    }
    Ok(bytes)
}

fn move_rects(frame: &CaptureFrame) -> dxgi::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(metadata_len(frame.moves.len(), 24)? as usize)
        .map_err(|_| dxgi::Error::OUT_OF_MEMORY)?;
    for delta in &frame.moves {
        for value in delta.origin {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        append_rect(&mut bytes, delta.destination);
    }
    Ok(bytes)
}

fn metadata(
    host: &mut impl Host,
    capacity: u32,
    output: u64,
    required: u64,
    bytes: &[u8],
    shape: Option<(u64, &[u8; 24])>,
) -> Result<u64> {
    let size = metadata_len(bytes.len(), 1)?;
    memory::validate_output(host, required, 4)?;
    if capacity < size {
        memory::bytes(host, required, &size.to_le_bytes())?;
        return Err(dxgi::Error::MORE_DATA.into());
    }
    let length = size.to_le_bytes();
    let mut writes = Vec::with_capacity(3);
    writes.push(Write {
        address: required,
        value: Value::Bytes(&length),
    });
    if size != 0 {
        memory::validate_output_pair(host, (required, 4), (output, size as usize))?;
        writes.push(Write {
            address: output,
            value: Value::Bytes(bytes),
        });
    }
    if let Some((address, info)) = shape {
        memory::validate_output_pair(host, (required, 4), (address, info.len()))?;
        if size != 0 {
            memory::validate_output_pair(host, (output, size as usize), (address, info.len()))?;
        }
        writes.push(Write {
            address,
            value: Value::Bytes(info),
        });
    }
    host.publish(&writes)?;
    Ok(0)
}
