//! The ABI preserves the requested order and byte tags. Font selection clamps
//! only the axes available on each final face, after fallback and em scaling.
use super::*;
use std::ops::Range;

pub(super) fn read(host: &impl Host, address: u64, count: u32) -> Result<Rc<[([u8; 4], f32)]>> {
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
    values: &[([u8; 4], f32)],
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
