//! The SDK uses y-down em coordinates and counter-clockwise sweep angles.
//! The shared paint tree retains y-up font units and clockwise sweeps.
use super::*;
use dw::paint::{Element, FeatureLevel, Gradient, PaintColor, Reader};

pub(super) fn level(value: u32) -> Result<FeatureLevel> {
    match value {
        0 => Ok(FeatureLevel::None),
        1 => Ok(FeatureLevel::ColrV0),
        2 => Ok(FeatureLevel::ColrV1),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

fn color(c: PaintColor) -> [u32; 7] {
    let [r, g, b, a] = c.value.map(f32::to_bits);
    [
        r,
        g,
        b,
        a,
        u32::from(c.index),
        c.alpha_multiplier.to_bits(),
        c.attributes(),
    ]
}

fn clip([l, b, r, t]: [f32; 4], em: f32) -> [u32; 4] {
    if [l, b, r, t] == [0.; 4] {
        return [0; 4];
    }
    [l / em, -t / em, r / em, -b / em].map(f32::to_bits)
}

const ELEMENT_SIZE: u32 = 36;
fn element(reader: &Reader, size: u32) -> Result<[u32; 9]> {
    if size < ELEMENT_SIZE {
        return Err(Error::INVALID_ARGUMENT);
    }
    let mut data = [0; 9];
    let em = reader.units_per_em();
    data[0] = match reader.element()? {
        Element::None => 0,
        Element::Layers(n) => {
            data[1] = n;
            1
        }
        Element::SolidGlyph(id, c) => {
            data[1] = id.into();
            data[2..].copy_from_slice(&color(c));
            2
        }
        Element::Solid(c) => {
            data[1..8].copy_from_slice(&color(c));
            3
        }
        Element::Gradient(gradient, extend, stops) => {
            data[1] = extend as u32;
            data[2] = stops.len() as u32;
            let (kind, coords) = match *gradient {
                Gradient::Linear([x, y], [u, v]) => {
                    // skrifa projects the rotation point onto an equivalent
                    // perpendicular. Reconstruct that line in the guest space.
                    (
                        4,
                        [
                            x / em,
                            -y / em,
                            u / em,
                            -v / em,
                            (x + y - v) / em,
                            (x - y - u) / em,
                        ],
                    )
                }
                Gradient::Radial([x, y, r], [u, v, s]) => {
                    (5, [x / em, -y / em, r / em, u / em, -v / em, s / em])
                }
                Gradient::Sweep([x, y], start, end) => {
                    (6, [x / em, -y / em, 360. - end, 360. - start, 0., 0.])
                }
            };
            data[3..].copy_from_slice(&coords.map(f32::to_bits));
            kind
        }
        Element::Glyph(id) => {
            data[1] = id.into();
            7
        }
        Element::ColorGlyph(id, rect) => {
            data[1] = id.into();
            data[2..6].copy_from_slice(&clip(rect, em));
            8
        }
        Element::Transform([a, b, c, d, x, y]) => {
            data[1..7].copy_from_slice(&[a, -b, -c, d, x / em, -y / em].map(f32::to_bits));
            9
        }
        Element::Composite(mode) => {
            data[1] = mode as u32;
            10
        }
    };
    Ok(data)
}

fn gradient(host: &mut impl Host, reader: &Reader, slot: u32, a: Arguments<'_>) -> Result<u64> {
    let first = a.u32(0);
    let count = a.u32(1);
    let Element::Gradient(geometry, _, all) = reader.element()? else {
        return Err(Error::INVALID_ARGUMENT);
    };
    let reverse = matches!(geometry, Gradient::Sweep(..));
    let start = if reverse {
        (all.len() as u32)
            .checked_sub(count)
            .and_then(|n| n.checked_sub(first))
            .ok_or(Error::INVALID_ARGUMENT)?
    } else {
        first
    };
    let stops = reader.gradient_stops(start, count)?;
    let mut data = Vec::with_capacity(stops.len() * if slot == 10 { 20 } else { 28 });
    for i in 0..stops.len() {
        let s = stops[if reverse { stops.len() - 1 - i } else { i }];
        let c = reader.color(s.palette_index, s.alpha)?;
        if slot == 10 {
            let offset = if reverse { 1. - s.offset } else { s.offset };
            data.extend(offset.to_le_bytes());
            data.extend(c.value.into_iter().flat_map(f32::to_le_bytes));
        } else {
            data.extend(color(c).into_iter().flat_map(u32::to_le_bytes));
        }
    }
    analysis::publish(host, [(a[2], &data)])
}

pub(super) fn reader_call(
    host: &mut impl Host,
    state: &RefCell<Reader>,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    let mut reader = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
    match slot {
        3 | 7 | 8 => {
            // The cursor advances only after all result spans are published.
            let mut next = reader.clone();
            let (out, size) = match slot {
                3 => {
                    next.set_current_glyph(
                        a.u32(0).try_into().map_err(|_| Error::INVALID_ARGUMENT)?,
                    )?;
                    (a[1], a.u32(2))
                }
                7 => {
                    next.first_child()?;
                    (a[0], a.u32(1))
                }
                _ => {
                    next.next_sibling()?;
                    (a[0], a.u32(1))
                }
            };
            let data = element(&next, size)?.map(u32::to_le_bytes);
            if slot == 3 {
                let rect = clip(next.clip_box(), next.units_per_em()).map(u32::to_le_bytes);
                let flags = if a[4] != 0 {
                    next.glyph_attributes()?
                } else {
                    0
                }
                .to_le_bytes();
                analysis::publish(
                    host,
                    [
                        (out, data.as_flattened()),
                        (a[3], rect.as_flattened()),
                        (a[4], if a[4] == 0 { &[][..] } else { &flags[..] }),
                    ],
                )?;
            } else {
                memory::bytes(host, out, data.as_flattened())?;
            }
            *reader = next;
        }
        4 => reader.set_text_color(floats(host, a[0])?)?,
        5 => reader.set_palette(a.u32(0))?,
        6 => {
            if a.u32(1) != reader.palette_entry_count() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let mut entries = Vec::with_capacity(a.u32(1) as usize);
            for i in 0..a.u32(1) {
                entries.push(floats(
                    host,
                    a[0].checked_add(u64::from(i) * 16).ok_or(POINTER)?,
                )?);
            }
            reader.set_custom_palette(&entries)?;
        }
        9 => reader.parent()?,
        10 | 11 => return gradient(host, &reader, slot, a),
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(0)
}
