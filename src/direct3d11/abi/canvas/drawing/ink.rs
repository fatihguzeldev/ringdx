//! Ink points are three packed floats. Copy complete segment arrays before
//! changing the shared stroke or touching a caller's output range.
use super::*;
use d2::ink::{Ink, InkPoint, InkSegment, InkStyle, InkStyleDesc, Nib};

fn nib(code: u32) -> Result<Nib> {
    match code {
        0 => Ok(Nib::Round),
        1 => Ok(Nib::Square),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

fn point([x, y, radius]: [f32; 3]) -> InkPoint {
    InkPoint {
        point: [x, y],
        radius,
    }
}
fn coords(p: InkPoint) -> [f32; 3] {
    [p.point[0], p.point[1], p.radius]
}
fn segments(host: &impl Host, address: u64, count: u32) -> Result<Vec<InkSegment>> {
    let mut result = Vec::new();
    if count == 0 {
        return Ok(result);
    }
    let len = (count as usize)
        .checked_mul(36)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let bytes = memory::read_vec(host, address, len)?;
    result
        .try_reserve_exact(count as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for segment in bytes.chunks_exact(36) {
        result.push(std::array::from_fn(|i| {
            point(std::array::from_fn(|j| {
                f32::from_bits(memory::at_u32(segment, 12 * i + 4 * j))
            }))
        }));
    }
    Ok(result)
}

pub(super) fn style_call(
    host: &mut impl Host,
    style: &InkStyle,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    match slot {
        4 => style.set_transform(Matrix(floats(host, a[0])?))?,
        5 => {
            return memory::bytes(
                host,
                a[0],
                style
                    .desc()
                    .transform
                    .0
                    .map(f32::to_le_bytes)
                    .as_flattened(),
            );
        }
        6 => style.set_nib(nib(a.u32(0))?),
        7 => return Ok(u64::from(style.desc().nib == Nib::Square)),
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(0)
}

impl Process {
    fn ink_style(&self, host: &impl Host, address: u64) -> Result<Option<InkStyle>> {
        if address == 0 {
            return Ok(None);
        }
        let object = self.canvas_value(host, address, I::D2dInkStyle)?;
        let Canvas::InkStyle { style, .. } = object.as_ref() else {
            return Err(NO_INTERFACE);
        };
        Ok(Some(style.clone()))
    }

    pub(super) fn ink_call(
        &self,
        host: &mut impl Host,
        ink: &Ink,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            4 => ink.set_start_point(point(floats(host, a[0])?))?,
            5 => return structure(host, a[0], coords(ink.start_point()).map(f32::to_bits)),
            6 => ink.add_segments(&segments(host, a[0], a.u32(1))?)?,
            7 => ink.remove_segments_at_end(a.u32(0))?,
            8 => ink.set_segments(a.u32(0), &segments(host, a[1], a.u32(2))?)?,
            9 => ink.set_segment_at_end(segments(host, a[0], 1)?[0])?,
            10 => return Ok(ink.segment_count().into()),
            11 => {
                let values = ink.segments(a.u32(0), a.u32(2))?;
                if !values.is_empty() {
                    let mut out = Vec::new();
                    out.try_reserve_exact(values.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    for seg in values {
                        out.push(seg.map(|p| coords(p).map(f32::to_le_bytes)));
                    }
                    return memory::bytes(
                        host,
                        a[1],
                        out.as_flattened().as_flattened().as_flattened(),
                    );
                }
            }
            12 | 13 => {
                let style = self.ink_style(host, a[0])?;
                let world = if a[1] == 0 {
                    Matrix::IDENTITY
                } else {
                    Matrix(floats(host, a[1])?)
                };
                if slot == 13 {
                    let rect = ink.bounds(style.as_ref(), world)?;
                    return memory::bytes(host, a[2], rect.map(f32::to_le_bytes).as_flattened());
                }
                let object = self.canvas_value(host, a[3], I::D2dSimplifiedGeometrySink)?;
                let Canvas::Sink(sink, _) = object.as_ref() else {
                    return Err(NO_INTERFACE);
                };
                let mut sink = sink.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
                ink.stream_as_geometry(style.as_ref(), world, f32::from_bits(a.u32(2)), &mut sink)?;
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }

    pub(super) fn context_ink(
        &mut self,
        host: &mut impl Host,
        target: &mut Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let device = target.context.device();
        let factory = target.device.factory()?;
        match slot {
            95 => {
                let ink = device.create_ink(point(floats(host, a[0])?))?;
                self.canvas_output(
                    host,
                    a[1],
                    Canvas::Ink {
                        factory: factory.clone(),
                        ink,
                    },
                )
            }
            96 => {
                let desc = if a[0] == 0 {
                    Default::default()
                } else {
                    let [kind, x, y, u, v, dx, dy] = words(host, a[0])?;
                    InkStyleDesc {
                        nib: nib(kind)?,
                        transform: Matrix([x, y, u, v, dx, dy].map(f32::from_bits)),
                    }
                };
                let style = device.create_ink_style(desc)?;
                self.canvas_output(
                    host,
                    a[1],
                    Canvas::InkStyle {
                        factory: factory.clone(),
                        style,
                    },
                )
            }
            102 => {
                let object = self.canvas_value(host, a[0], I::D2dInk)?;
                let Canvas::Ink { ink, .. } = object.as_ref() else {
                    return Err(NO_INTERFACE);
                };
                let style = self.ink_style(host, a[2])?;
                target
                    .context
                    .draw_ink(ink, &self.brush(host, a[1])?, style.as_ref());
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
