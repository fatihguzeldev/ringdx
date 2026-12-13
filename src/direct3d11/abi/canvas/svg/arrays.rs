//! Counted SVG arrays have a common contiguous update contract. Check the
//! destination range before allocating or reading the guest's replacement.
use super::*;
use d2::SvgAttribute as Value;

pub(super) enum Action {
    Read(u64),
    Update(Value),
}

fn input<T>(
    host: &impl Host,
    address: u64,
    count: u32,
    stride: usize,
    limit: usize,
    read: impl Fn(&[u8]) -> Result<T>,
) -> Result<Vec<T>> {
    let count = count as usize;
    if count > limit {
        return Err(Error::INVALID_ARGUMENT);
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = memory::read_vec(host, address, count * stride)?;
    bytes.chunks_exact(stride).map(read).collect()
}

pub(super) fn dashes(
    host: &impl Host,
    address: u64,
    count: u32,
    units: bool,
) -> Result<Vec<(f32, bool)>> {
    input(
        host,
        address,
        count,
        if units { 8 } else { 4 },
        d2::SVG_MAX_DASHES,
        |row| {
            let unit = if units { memory::at_u32(row, 4) } else { 0 };
            if unit > 1 {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok((f32::from_bits(memory::at_u32(row, 0)), unit != 0))
        },
    )
}
pub(super) fn points(host: &impl Host, address: u64, count: u32) -> Result<Vec<d2::Point>> {
    input(host, address, count, 8, d2::SVG_MAX_ITEMS, |row| {
        Ok([memory::at_u32(row, 0), memory::at_u32(row, 4)].map(f32::from_bits))
    })
}
pub(super) fn commands(host: &impl Host, address: u64, count: u32) -> Result<Vec<u32>> {
    input(host, address, count, 4, d2::SVG_MAX_ITEMS, |row| {
        Ok(memory::at_u32(row, 0))
    })
}
pub(super) fn segments(host: &impl Host, address: u64, count: u32) -> Result<Vec<f32>> {
    input(host, address, count, 4, d2::SVG_MAX_ITEMS * 7, |row| {
        Ok(f32::from_bits(memory::at_u32(row, 0)))
    })
}
fn remove<T>(values: &mut Vec<T>, count: u32) -> Result<()> {
    values.truncate(
        values
            .len()
            .checked_sub(count as usize)
            .ok_or(Error::INVALID_ARGUMENT)?,
    );
    Ok(())
}
fn update<T: Copy>(
    values: &mut Vec<T>,
    start: u32,
    count: u32,
    limit: usize,
    read: impl FnOnce() -> Result<Vec<T>>,
) -> Result<()> {
    let end = start.checked_add(count).ok_or(Error::INVALID_ARGUMENT)? as usize;
    let start = start as usize;
    if start > values.len() || end > limit {
        return Err(Error::INVALID_ARGUMENT);
    }
    let data = read()?;
    let overlap = (values.len() - start).min(data.len());
    values[start..start + overlap].copy_from_slice(&data[..overlap]);
    values.extend_from_slice(&data[overlap..]);
    Ok(())
}
fn get<'a, T>(values: &'a [T], a: Arguments<'_>) -> Result<&'a [T]> {
    let start = a.u32(2);
    let end = start.checked_add(a.u32(1)).ok_or(Error::INVALID_ARGUMENT)?;
    values
        .get(start as usize..end as usize)
        .ok_or(Error::INVALID_ARGUMENT)
}
fn output(host: &mut impl Host, address: u64, words: impl Iterator<Item = u32>) -> Result<Action> {
    let bytes = words.flat_map(u32::to_le_bytes).collect::<Vec<_>>();
    if !bytes.is_empty() {
        memory::bytes(host, address, &bytes)?;
    }
    Ok(Action::Read(0))
}
pub(super) fn call(
    host: &mut impl Host,
    value: &Value,
    slot: u32,
    a: Arguments<'_>,
) -> Result<Action> {
    match (value, slot) {
        (Value::Dashes(v), 11) => return Ok(Action::Read(v.len() as u64)),
        (Value::Points(v), 9) => return Ok(Action::Read(v.len() as u64)),
        (Value::Path(p), 9) => return Ok(Action::Read(p.segments.len() as u64)),
        (Value::Path(p), 13) => return Ok(Action::Read(p.commands.len() as u64)),
        (Value::Dashes(v), 10) => {
            return output(host, a[0], get(v, a)?.iter().map(|(n, _)| n.to_bits()));
        }
        (Value::Dashes(v), 9) => {
            return output(
                host,
                a[0],
                get(v, a)?
                    .iter()
                    .flat_map(|&(n, p)| [n.to_bits(), p as u32]),
            );
        }
        (Value::Points(v), 8) => {
            return output(
                host,
                a[0],
                get(v, a)?.iter().flat_map(|p| p.map(f32::to_bits)),
            );
        }
        (Value::Path(p), 8) => {
            return output(host, a[0], get(&p.segments, a)?.iter().map(|n| n.to_bits()));
        }
        (Value::Path(p), 12) => return output(host, a[0], get(&p.commands, a)?.iter().copied()),
        _ => {}
    }
    let mut next = value.clone();
    match (&mut next, slot) {
        (Value::Dashes(v), 6) => remove(v, a.u32(0))?,
        (Value::Points(v), 6) => remove(v, a.u32(0))?,
        (Value::Path(p), 6) => remove(&mut p.segments, a.u32(0))?,
        (Value::Path(p), 10) => remove(&mut p.commands, a.u32(0))?,
        (Value::Dashes(v), 7 | 8) => update(v, a.u32(2), a.u32(1), d2::SVG_MAX_DASHES, || {
            dashes(host, a[0], a.u32(1), slot == 7)
        })?,
        (Value::Points(v), 7) => update(v, a.u32(2), a.u32(1), d2::SVG_MAX_ITEMS, || {
            points(host, a[0], a.u32(1))
        })?,
        (Value::Path(p), 7) => update(
            &mut p.segments,
            a.u32(2),
            a.u32(1),
            d2::SVG_MAX_ITEMS * 7,
            || segments(host, a[0], a.u32(1)),
        )?,
        (Value::Path(p), 11) => update(
            &mut p.commands,
            a.u32(2),
            a.u32(1),
            d2::SVG_MAX_ITEMS,
            || commands(host, a[0], a.u32(1)),
        )?,
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(Action::Update(next))
}
