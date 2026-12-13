//! Capture selected values and nested boxes before appending any clears.
use super::*;

fn regions(h: &impl Host, n: u32, p: u64) -> Result<Vec<[u32; 6]>> {
    if n == 0 || p == 0 {
        return Ok(Vec::new());
    }
    let bytes = (n as usize)
        .checked_mul(24)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let boxes = memory::read_vec(h, p, bytes)?;
    let mut result = Vec::new();
    result
        .try_reserve_exact(n as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for b in boxes.chunks_exact(24) {
        result.push(std::array::from_fn(|i| memory::at_u32(b, 4 * i)));
    }
    Ok(result)
}

pub(super) fn record(
    h: &impl Host,
    list: &mut api::CommandList,
    slot: u32,
    a: Arguments<'_>,
) -> Result<()> {
    let mask = a.u32(0);
    let mut clears = Vec::new();
    if slot == 94 {
        if !(1..=3).contains(&mask) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let z = f32::from_bits(a.u32(1));
        clears.push(api::Bound::Depth {
            flags: mask,
            depth: if z.is_nan() { 0. } else { z.clamp(0., 1.) },
            stencil: a.u32(2) as u8,
            regions: regions(h, a.u32(3), a[4])?,
        });
    } else {
        if mask > 255 || a[2] == 0 && a[3] != 0 || mask != 0 && a[2] != 0 && a[3] == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let count = (u32::BITS - mask.leading_zeros()) as usize;
        if count != 0 {
            let w = memory::pointer_bytes(h);
            let values = memory::read_vec(h, a[1], count * 16)?;
            let counts = (a[2] != 0)
                .then(|| memory::read_vec(h, a[2], count * 4))
                .transpose()?;
            let ptrs = (a[3] != 0)
                .then(|| memory::read_vec(h, a[3], count * w))
                .transpose()?;
            for i in 0..count {
                if mask & (1 << i) == 0 {
                    continue;
                }
                let n = counts.as_ref().map_or(0, |v| memory::at_u32(v, 4 * i));
                let p = ptrs.as_ref().map_or(0, |v| memory::at_pointer(h, v, w * i));
                clears.push(api::Bound::Color {
                    slot: i,
                    value: std::array::from_fn(|j| memory::at_u32(&values, 16 * i + j * 4)),
                    regions: regions(h, n, p)?,
                });
            }
        }
    }
    Ok(list.clear_bound(clears)?)
}
