//! Unprotected video projection. Decode and protected profiles remain empty
//! until the host can honor the guest's reference and bitstream contracts.
use super::{
    Device, Error, Host, Interface, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::VideoView,
    graphics::{Rect, Renderer, VideoField, VideoTransform},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
pub(super) struct Stream {
    source: Option<Rect>,
    destination: Option<Rect>,
    alpha: Option<f32>,
    background: [f32; 4],
    frame_format: u32,
    color: u32,
    output_color: u32,
    auto: bool,
}

pub(super) enum Kind {
    Enumerator,
    Processor(Cell<Stream>),
    View(VideoView, [u8; 16], bool),
}

pub(super) struct Video {
    device: Device,
    content: [u32; 10],
    kind: Kind,
}

fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    std::array::from_fn(|n| memory::at_u32(bytes, n * 4))
}

fn rect([left, top, right, bottom]: [u32; 4]) -> Rect {
    Rect {
        left,
        top,
        right,
        bottom,
    }
}
fn rate() -> [u32; 5] {
    [0, 0, 2, 0, 0]
}
fn conversion(format: u32, space: u32) -> bool {
    match format {
        28 | 87 => space == 0,
        103 | 104 => matches!(space, 6..=9),
        _ => false,
    }
}

impl Video {
    pub(super) fn interface(&self) -> Interface {
        match self.kind {
            Kind::Enumerator => Interface::VideoProcessorEnumerator1,
            Kind::Processor(_) => Interface::VideoProcessor,
            Kind::View(_, _, false) => Interface::VideoProcessorInputView,
            Kind::View(_, _, true) => Interface::VideoProcessorOutputView,
        }
    }
    fn format(&self, code: u32) -> u32 {
        let support = self.device.video_support();
        match code {
            28 | 87 if support.rgb => 3,
            103 if support.nv12 => 1,
            104 if support.p010 => 1,
            _ => 0,
        }
    }
}

impl Process {
    fn video_object(
        &self,
        host: &impl Host,
        address: u64,
        interface: Interface,
        device: &Device,
    ) -> Result<Rc<Video>> {
        let Object::Video(video) = self.get(host, address, interface)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if !device.same_object(&video.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(video)
    }

    pub(super) fn video_call(
        &mut self,
        h: &mut impl Host,
        renderer: &mut impl Renderer,
        iid: Interface,
        obj: Object,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        a.count(usize::from(iid.signature(slot).ok_or(super::NO_INTERFACE)?.args) - 1)?;
        match obj {
            Object::Device(d) => {
                d.dxgi_device().check_live()?;
                let (content, kind, out) = match slot {
                    4 | 8 | 9 => {
                        let e = self.video_object(
                            h,
                            a[usize::from(slot != 4)],
                            Interface::VideoProcessorEnumerator,
                            &d,
                        )?;
                        if slot == 4 {
                            if a.u32(1) != 0 {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                            (
                                e.content,
                                Kind::Processor(Cell::new(Stream {
                                    source: None,
                                    destination: None,
                                    alpha: None,
                                    background: [0., 0., 0., 1.],
                                    frame_format: e.content[0],
                                    color: 0,
                                    output_color: 0,
                                    auto: true,
                                })),
                                a[2],
                            )
                        } else {
                            let Object::Texture2D(texture) =
                                self.get(h, a[0], Interface::Resource)?
                            else {
                                return Err(Error::INVALID_ARGUMENT);
                            };
                            if !d.same_object(&texture.device()) {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                            let bytes = memory::read::<16>(h, a[2])?;
                            let output = slot == 9;
                            let (mip, layer) = match (output, words(&bytes)) {
                                (false, [0, 1, m, l]) => (m, l),
                                (true, [1, m, _, _]) => (m, 0),
                                (true, [2, m, l, 1]) => (m, l),
                                _ => return Err(Error::INVALID_ARGUMENT),
                            };
                            let view = texture.video_view(output, mip, layer)?;
                            let i = if output { 7 } else { 3 };
                            if view.extent() != e.content[i..i + 2] {
                                return Err(Error::INVALID_ARGUMENT);
                            }
                            (e.content, Kind::View(view, bytes, output), a[3])
                        }
                    }
                    10 => {
                        let content = words::<10>(&memory::read::<40>(h, a[0])?);
                        if content[0] > 2 || content[9] > 2 || content[1..9].contains(&0) {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        if u64::from(content[1]) * u64::from(content[6])
                            != u64::from(content[2]) * u64::from(content[5])
                        {
                            return Err(Error::UNSUPPORTED);
                        }
                        (content, Kind::Enumerator, a[1])
                    }
                    11 => return Ok(0),
                    12 | 15 => return Err(Error::INVALID_ARGUMENT),
                    13 => {
                        memory::read::<16>(h, a[0])?;
                        return memory::bytes(h, a[2], &[0; 4]);
                    }
                    14 => {
                        memory::read::<28>(h, a[0])?;
                        return memory::bytes(h, a[1], &[0; 4]);
                    }
                    21 => {
                        memory::read::<16>(h, a[0])?;
                        memory::read::<8>(h, a[3])?;
                        if a[5] != 0 {
                            memory::read::<16>(h, a[5])?;
                        }
                        // D3D11_VIDEO_DECODER_CAPS_UNSUPPORTED
                        return memory::bytes(h, a[6], &0x10u32.to_le_bytes());
                    }
                    _ => return Err(Error::UNSUPPORTED),
                };
                if out == 0 && matches!(slot, 8 | 9) {
                    return Ok(1);
                }
                let v = Video {
                    device: d,
                    content,
                    kind,
                };
                let iid = if slot == 10 {
                    Interface::VideoProcessorEnumerator
                } else {
                    v.interface()
                };
                self.output(h, out, Object::Video(Rc::new(v)), iid)?;
                Ok(0)
            }
            Object::Video(video) => {
                if slot == 3 {
                    return self.child_device(h, a, video.device.clone());
                }
                match (&video.kind, slot) {
                    (Kind::Enumerator | Kind::Processor(_), 7) => {
                        memory::bytes(h, a[0], video.content.map(u32::to_le_bytes).as_flattened())
                    }
                    (Kind::Enumerator, 8) => {
                        memory::bytes(h, a[1], &video.format(a.u32(0)).to_le_bytes())
                    }
                    (Kind::Enumerator, 9) => memory::bytes(
                        h,
                        a[0],
                        [0x18u32, 0x80, 0, 1, 0, 0, 1, 1, 1]
                            .map(u32::to_le_bytes)
                            .as_flattened(),
                    ),
                    (Kind::Enumerator, 10) if a.u32(0) == 0 => {
                        memory::bytes(h, a[1], rate().map(u32::to_le_bytes).as_flattened())
                    }
                    (Kind::Enumerator, 13) => {
                        let valid = video.format(a.u32(0)) & 1 != 0
                            && video.format(a.u32(2)) & 2 != 0
                            && conversion(a.u32(0), a.u32(1))
                            && a.u32(3) == 0;
                        memory::bytes(h, a[4], &u32::from(valid).to_le_bytes())
                    }
                    (Kind::Processor(_), 8) => {
                        memory::bytes(h, a[0], rate().map(u32::to_le_bytes).as_flattened())
                    }
                    (Kind::View(view, _, _), 7) => {
                        self.output(
                            h,
                            a[0],
                            Object::Texture2D(view.texture.clone()),
                            Interface::Resource,
                        )?;
                        Ok(0)
                    }
                    (Kind::View(_, desc, _), 8) => memory::bytes(h, a[0], desc),
                    _ => Err(Error::INVALID_ARGUMENT),
                }
            }
            Object::Immediate(context) => {
                if slot == 3 {
                    return self.child_device(h, a, context.device());
                }
                if !matches!(slot,14|15|21|22|27|28|30..=32|37|40|41|43..=45|50|53|70|72|74|76) {
                    return Err(Error::UNSUPPORTED);
                }
                let processor =
                    self.video_object(h, a[0], Interface::VideoProcessor, &context.device())?;
                let Kind::Processor(state) = &processor.kind else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let mut s = state.get();
                if matches!(slot, 27..=50 | 74 | 76) && a.u32(1) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if slot == 53 {
                    if a.u32(3) != 1 {
                        return Err(Error::UNSUPPORTED);
                    }
                    let width = memory::pointer_bytes(h);
                    let base = 20usize.next_multiple_of(width);
                    let data = memory::read_vec(h, a[4], base + 6 * width)?;
                    let [enabled, index, field, past, future] = words(&data);
                    if enabled == 0
                        || index | past | future != 0
                        || memory::at_pointer(h, &data, base + 4 * width) != 0
                    {
                        return Err(Error::UNSUPPORTED);
                    }
                    let input = self.video_object(
                        h,
                        memory::at_pointer(h, &data, base + width),
                        Interface::VideoProcessorInputView,
                        &context.device(),
                    )?;
                    let output = self.video_object(
                        h,
                        a[1],
                        Interface::VideoProcessorOutputView,
                        &context.device(),
                    )?;
                    if processor.content != input.content || processor.content != output.content {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let (Kind::View(src, _, _), Kind::View(dst, _, _)) =
                        (&input.kind, &output.kind)
                    else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    let full = |v: &VideoView| {
                        let [w, h] = v.extent();
                        rect([0, 0, w, h])
                    };
                    let transform = VideoTransform {
                        source: s.source.unwrap_or_else(|| full(src)),
                        destination: s.destination.unwrap_or_else(|| full(dst)),
                        field: if s.frame_format == 0 {
                            VideoField::Progressive
                        } else if (field & 1) == s.frame_format - 1 {
                            VideoField::Top
                        } else {
                            VideoField::Bottom
                        },
                        bt709: s.color & 4 != 0,
                        limited: s.color & 48 != 32,
                        alpha: s.alpha.unwrap_or(1.),
                        background: s.background,
                        frame: u64::from(a.u32(2)),
                    };
                    context.process_video(renderer, src, dst, transform)?;
                    return Ok(0);
                }
                match slot {
                    14 if a.u32(1) == 0 => {
                        s.background = words(&memory::read::<16>(h, a[2])?).map(f32::from_bits)
                    }
                    15 | 28 => {
                        let value =
                            u32::from_le_bytes(memory::read(h, a[if slot == 15 { 1 } else { 2 }])?);
                        if value & !53 != 0 || value & 48 == 48 {
                            return Err(Error::UNSUPPORTED);
                        }
                        if slot == 15 {
                            s.output_color = value
                        } else {
                            s.color = value
                        }
                    }
                    21 => {
                        return pair(
                            h,
                            a[1],
                            0,
                            a[2],
                            s.background.map(f32::to_le_bytes).as_flattened(),
                        );
                    }
                    22 => return memory::bytes(h, a[1], &s.output_color.to_le_bytes()),
                    27 if a.u32(2) <= 2 => s.frame_format = a.u32(2),
                    30 | 31 => {
                        let value = if a.u32(2) == 0 {
                            None
                        } else {
                            Some(rect(words(&memory::read::<16>(h, a[3])?)))
                        };
                        if slot == 30 {
                            s.source = value
                        } else {
                            s.destination = value
                        }
                    }
                    32 => {
                        let alpha = f32::from_bits(a.u32(3));
                        if a.u32(2) != 0 && !(0.0..=1.0).contains(&alpha) {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        s.alpha = (a.u32(2) != 0).then_some(alpha);
                    }
                    37 => s.auto = a.u32(2) != 0,
                    40 | 41 | 50 | 76 => {
                        let value = match slot {
                            40 => s.frame_format,
                            41 => s.color,
                            50 => u32::from(s.auto),
                            _ if s.color == 0 => 0,
                            _ => 6 + ((s.color & 4) >> 1) + u32::from(s.color & 48 == 32),
                        };
                        return memory::bytes(h, a[2], &value.to_le_bytes());
                    }
                    43 | 44 => {
                        let value = if slot == 43 { s.source } else { s.destination };
                        let r = value.unwrap_or(rect([0; 4]));
                        return pair(
                            h,
                            a[2],
                            u32::from(value.is_some()),
                            a[3],
                            [r.left, r.top, r.right, r.bottom]
                                .map(u32::to_le_bytes)
                                .as_flattened(),
                        );
                    }
                    45 => {
                        return pair(
                            h,
                            a[2],
                            u32::from(s.alpha.is_some()),
                            a[3],
                            &s.alpha.unwrap_or(1.).to_le_bytes(),
                        );
                    }
                    70 if a.u32(1) == 0 => s.output_color = 0,
                    72 => return memory::bytes(h, a[1], &[0; 4]),
                    74 if matches!(a.u32(2), 0 | 6..=9) => {
                        s.color = match a.u32(2) {
                            0 => 0,
                            v => ((v - 6) / 2) * 4 + 16 + (v % 2) * 16,
                        }
                    }
                    _ => return Err(Error::UNSUPPORTED),
                };
                state.set(s);
                Ok(0)
            }
            _ => Err(super::NO_INTERFACE),
        }
    }
}

fn pair(host: &mut impl Host, first: u64, value: u32, second: u64, bytes: &[u8]) -> Result<u64> {
    memory::validate_output_pair(host, (first, 4), (second, bytes.len()))?;
    host.publish(&[
        Write {
            address: first,
            value: Value::Bytes(&value.to_le_bytes()),
        },
        Write {
            address: second,
            value: Value::Bytes(bytes),
        },
    ])?;
    Ok(0)
}
