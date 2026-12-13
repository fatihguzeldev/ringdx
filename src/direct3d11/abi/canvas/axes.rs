//! The ABI preserves the requested order and byte tags. Font selection clamps
//! only the axes available on each final face, after fallback and em scaling.
use super::*;
use std::ops::Range;

pub(super) fn read(host: &impl Host, address: u64, count: u32) -> Result<Rc<[dw::FontAxisValue]>> {
    if count == 0 {
        return Ok(Default::default());
    }
    if count > u16::MAX as u32 {
        return Err(Error::INVALID_ARGUMENT);
    }
    memory::read_vec(host, address, count as usize * 8)?
        .chunks_exact(8)
        .map(|item| {
            let tag = item[..4].try_into().unwrap();
            let value = f32::from_bits(memory::at_u32(item, 4));
            if !value.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok((tag, value))
        })
        .collect()
}

pub(super) fn write(
    host: &mut impl Host,
    values: &[dw::FontAxisValue],
    address: u64,
    count: u32,
    range: Option<(u64, Range<usize>)>,
) -> Result<u64> {
    if values.len() != count as usize {
        return Err(Error::INVALID_ARGUMENT);
    }
    let bytes = values
        .iter()
        .map(|(tag, v)| [*tag, v.to_le_bytes()])
        .collect::<Vec<_>>();
    let records = bytes.as_flattened().as_flattened();
    if let Some((out, range)) = range
        && out != 0
    {
        let packed = [range.start as u32, range.len() as u32].map(u32::to_le_bytes);
        analysis::publish(host, [(address, records), (out, packed.as_flattened())])
    } else if records.is_empty() {
        Ok(0)
    } else {
        memory::bytes(host, address, records)
    }
}

pub(super) fn text(
    host: &mut impl Host,
    value: &Canvas,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    match slot {
        38 | 84 => {
            let axes = read(host, a[0], a.u32(1))?;
            match value {
                Canvas::Format(state, _) => state.borrow_mut().style.font_axes = axes,
                Canvas::Layout(state, _) => Rc::make_mut(&mut state.borrow_mut())
                    .set_font_axis_values(layout::range(a[2])?, axes)?,
                _ => return Err(Error::INVALID_ARGUMENT),
            }
            Ok(0)
        }
        39 | 40 => {
            let format = value.format()?;
            if slot == 39 {
                return Ok(format.style.font_axes.len() as u64);
            }
            write(host, &format.style.font_axes, a[0], a.u32(1), None)
        }
        85 | 86 => {
            let Canvas::Layout(state, _) = value else {
                return Err(Error::INVALID_ARGUMENT);
            };
            let snapshot = state.borrow().clone();
            let (values, range) = snapshot.font_axis_values(a.u32(0) as usize)?;
            if slot == 85 {
                return Ok(values.len() as u64);
            }
            write(host, values, a[1], a.u32(2), Some((a[3], range)))
        }
        41 | 87 => Ok(value.format()?.automatic_optical_size.into()),
        42 | 88 => {
            if a.u32(0) > 1 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let mut format = value.format()?;
            format.automatic_optical_size = a.u32(0) != 0;
            value.replace_format(format)?;
            Ok(0)
        }
        _ => Err(NOT_IMPLEMENTED),
    }
}

impl Process {
    pub(super) fn face_axes_call(
        &mut self,
        host: &mut impl Host,
        face: &dw::FontFace,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            53 => Ok(face.resource()?.axes().len() as u64),
            54 => write(host, &face.font_axis_values()?, a[0], a.u32(1), None),
            55 => Ok(face.has_variations().into()),
            56 => self.canvas_output(host, a[0], Canvas::FontResource(face.resource()?)),
            58 | 59 => {
                let model = fonts::family_model(a.u32(0))?;
                let strings = if slot == 58 {
                    face.family_names(model)?
                } else {
                    face.face_names(model)?
                };
                self.canvas_output(host, a[1], Canvas::Strings(strings))
            }
            57 => Ok(self
                .face_of(host, a[0], I::WriteFontFace)
                .is_ok_and(|other| face.same_instance(&other))
                .into()),
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn resource_call(
        &mut self,
        host: &mut impl Host,
        resource: &dw::FontResource,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => self.canvas_output(host, a[0], Canvas::File(resource.file().clone())),
            4 => Ok(resource.face_index().into()),
            5 => Ok(resource.axes().len() as u64),
            6 => {
                let defaults = resource
                    .axes()
                    .map(|axis| (axis.tag, axis.default))
                    .collect::<Vec<_>>();
                write(host, &defaults, a[0], a.u32(1), None)
            }
            7 => {
                if a.u32(1) as usize != resource.axes().len() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let ranges = resource
                    .axes()
                    .map(|axis| [axis.tag, axis.min.to_le_bytes(), axis.max.to_le_bytes()])
                    .collect::<Vec<_>>();
                memory::bytes(host, a[0], ranges.as_flattened().as_flattened())
            }
            8 => Ok(resource.axis_attributes(a.u32(0) as usize).into()),
            9 => self.canvas_output(
                host,
                a[1],
                Canvas::Strings(resource.axis_names(a.u32(0) as usize)?),
            ),
            10 => Ok(resource.axis_value_name_count(a.u32(0) as usize) as u64),
            11 => {
                let (tag, [min, max], names) =
                    resource.axis_value_names(a.u32(0) as usize, a.u32(1) as usize)?;
                let range = [tag, min.to_le_bytes(), max.to_le_bytes()];
                memory::validate_output_pair(
                    host,
                    (a[2], 12),
                    (a[3], memory::pointer_bytes(host)),
                )?;
                let reference = self.export(
                    Object::Canvas(Rc::new(Canvas::Strings(names))),
                    I::WriteLocalizedStrings,
                )?;
                self.publish(
                    host,
                    &[
                        Write {
                            address: a[2],
                            value: Value::Bytes(range.as_flattened()),
                        },
                        Write {
                            address: a[3],
                            value: Value::Interface(Some(reference)),
                        },
                    ],
                )?;
                Ok(0)
            }
            12 => Ok(resource.has_variations().into()),
            13 | 14 => {
                match a.u32(0) {
                    0 => (),
                    1..=3 => return Err(NOT_IMPLEMENTED),
                    _ => return Err(Error::INVALID_ARGUMENT),
                }
                let face = resource.create_face(&read(host, a[1], a.u32(2))?)?;
                self.canvas_output(
                    host,
                    a[3],
                    if slot == 13 {
                        Canvas::Face(face)
                    } else {
                        Canvas::Reference(face)
                    },
                )
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
