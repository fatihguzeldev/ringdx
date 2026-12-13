use super::*;

pub(super) fn read(host: &impl Host, address: u64, count: u32) -> Result<Vec<dw::FontAxisRange>> {
    if count == 0 {
        return Ok(vec![]);
    }
    if count > u16::MAX.into() {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(memory::read_vec(host, address, count as usize * 12)?
        .chunks_exact(12)
        .map(|bytes| dw::FontAxisRange {
            tag: bytes[..4].try_into().unwrap(),
            min: f32::from_bits(memory::at_u32(bytes, 4)),
            max: f32::from_bits(memory::at_u32(bytes, 8)),
        })
        .collect())
}

fn output(
    host: &mut impl Host,
    dst: u64,
    capacity: u32,
    count: u64,
    len: usize,
    bytes: &[u8],
) -> Result<u64> {
    let size = (len as u32).to_le_bytes();
    if len > capacity as usize {
        memory::bytes(host, count, &size)?;
        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
    }
    analysis::publish(host, [(dst, bytes), (count, &size)])
}

impl Process {
    pub(super) fn filter_set(
        &mut self,
        host: &mut impl Host,
        set: &dw::FontSet,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (out, subset) = match slot {
            13 => {
                let props = properties(host, a[0], u32::from(a[0] != 0))?;
                let values = axes::read(host, a[1], a.u32(2))?;
                (a[3], set.matching_axes(props.first(), &values)?)
            }
            31 => {
                let family = fonts::name(host, a[0])?;
                let values = axes::read(host, a[1], a.u32(2))?;
                (a[4], set.matching_family(&family, &values, a.u32(3))?)
            }
            14 => (a[0], set.first_resources()),
            15 => {
                let len = (a.u32(1) as usize)
                    .checked_mul(4)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let mut indices = Vec::new();
                if len != 0 {
                    let bytes = memory::read_vec(host, a[0], len)?;
                    indices
                        .try_reserve_exact(len / 4)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    indices.extend(
                        bytes
                            .chunks_exact(4)
                            .map(|word| memory::at_u32(word, 0) as usize),
                    );
                }
                (a[2], set.select(&indices)?)
            }
            16..=19 => {
                let indices = if slot == 16 || slot == 18 {
                    set.range_indices(&read(host, a[0], a.u32(1))?, a.u32(2) != 0)?
                } else {
                    set.property_indices(&properties(host, a[0], a.u32(1))?, a.u32(2) != 0)?
                };
                if slot >= 18 {
                    let words = indices
                        .iter()
                        .map(|&i| (i as u32).to_le_bytes())
                        .collect::<Vec<_>>();
                    return output(
                        host,
                        a[3],
                        a.u32(4),
                        a[5],
                        words.len(),
                        words.as_flattened(),
                    );
                }
                (a[3], set.select(&indices)?)
            }
            20 | 21 => {
                let index = (slot == 20).then(|| a.u32(0) as usize);
                let i = usize::from(index.is_some());
                let ranges = set
                    .axis_ranges(index)?
                    .into_iter()
                    .map(|r| [r.tag, r.min.to_le_bytes(), r.max.to_le_bytes()])
                    .collect::<Vec<_>>();
                return output(
                    host,
                    a[i],
                    a.u32(i + 1),
                    a[i + 2],
                    ranges.len(),
                    ranges.as_flattened().as_flattened(),
                );
            }
            _ => return Err(NOT_IMPLEMENTED),
        };
        self.canvas_output(host, out, Canvas::Set(subset))
    }
}
