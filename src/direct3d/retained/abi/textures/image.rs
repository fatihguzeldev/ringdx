//! Snapshot the guest D3DRMIMAGE. Pointers, row padding and palette entries
//! belong to the caller and need not remain mapped after initialization.
use super::*;

pub(super) fn decode(h: &impl Host, p: u64) -> Result<Pixels> {
    let header = read::<28>(h, p)?;
    let word = |at| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    let (width, height, depth, rgb, pitch) = (word(0), word(4), word(16), word(20) != 0, word(24));
    let (pointer, masks, palette) = match h.pointer_width() {
        PointerWidth::Bits32 => (28, 36, 56),
        PointerWidth::Bits64 => (32, 48, 72),
    };
    let field = |offset| p.checked_add(offset).ok_or(POINTER);
    let (src, _) = load::pointer(h, field(pointer)?)?;
    let fields = read::<20>(h, field(masks)?)?;
    let word = |at| u32::from_le_bytes(fields[at..at + 4].try_into().unwrap());
    let masks = [word(0), word(4), word(8), word(12)];
    let count = width
        .checked_mul(height)
        .filter(|&n| n > 0 && n <= u32::MAX / 4)
        .ok_or(Error::BAD_VALUE)?;
    let bytes = (u64::from(width) * u64::from(depth)).div_ceil(8);
    if src == 0
        || pitch % 4 != 0
        || pitch > i32::MAX as u32
        || bytes > u64::from(pitch)
        || depth == 0
    {
        return Err(Error::BAD_VALUE);
    }
    let mut colors = Vec::new();
    if rgb {
        if !matches!(depth, 8 | 16 | 24 | 32) || masks[..3].contains(&0) {
            return Err(Error::BAD_VALUE);
        }
        let mut used = 0;
        for mask in masks.into_iter().filter(|&v| v != 0) {
            let shifted = mask >> mask.trailing_zeros();
            if used & mask != 0
                || 32 - mask.leading_zeros() > depth
                || shifted & shifted.wrapping_add(1) != 0
            {
                return Err(Error::BAD_VALUE);
            }
            used |= mask;
        }
    } else {
        let size = word(16);
        if !matches!(depth, 1 | 4 | 8) || size == 0 || size > 1 << depth {
            return Err(Error::BAD_VALUE);
        }
        let (start, _) = load::pointer(h, field(palette)?)?;
        for i in 0..size {
            let [r, g, b, _] = read(h, start.checked_add(u64::from(i) * 4).ok_or(POINTER)?)?;
            colors.push(u32::from_le_bytes([b, g, r, 255]))
        }
    }
    let last = u64::from(height - 1) * u64::from(pitch) + bytes - 1;
    read::<1>(h, src.checked_add(last).ok_or(POINTER)?)?;
    let mut row = Vec::new();
    row.try_reserve_exact(bytes as usize)?;
    row.resize(bytes as usize, 0);
    let mut argb = Vec::new();
    argb.try_reserve_exact(count as usize)?;
    for y in 0..height {
        h.read(src + u64::from(y) * u64::from(pitch), &mut row)?;
        if rgb {
            for chunk in row.chunks_exact(depth as usize / 8) {
                let mut data = [0; 4];
                data[..chunk.len()].copy_from_slice(chunk);
                let value = u32::from_le_bytes(data);
                let [r, g, b, a] = masks.map(|mask| {
                    if mask == 0 {
                        return 255;
                    }
                    let shift = mask.trailing_zeros();
                    let max = u64::from(mask >> shift);
                    let v = u64::from((value & mask) >> shift);
                    ((v * 255 + max / 2) / max) as u8
                });
                argb.push(u32::from_le_bytes([b, g, r, a]));
            }
        } else {
            for x in 0..width {
                let bit = u64::from(x) * u64::from(depth);
                let index = (row[(bit / 8) as usize] >> (8 - depth - bit as u32 % 8)) as usize;
                argb.push(
                    *colors
                        .get(index & ((1 << depth) - 1))
                        .ok_or(Error::BAD_VALUE)?,
                );
            }
        }
    }
    Ok(Pixels {
        width,
        height,
        argb,
    })
}
