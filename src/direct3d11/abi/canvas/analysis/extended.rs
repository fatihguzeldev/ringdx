use super::*;

pub(super) fn positions(
    host: &mut impl Host,
    glyphs: &[dw::Glyph],
    advances: u64,
    offsets: u64,
) -> Result<u64> {
    let mut a = Vec::new();
    let mut o = Vec::new();
    a.try_reserve_exact(glyphs.len() * 4)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    o.try_reserve_exact(glyphs.len() * 8)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for glyph in glyphs {
        a.extend(glyph.advance.to_le_bytes());
        o.extend(glyph.offset.advance_offset.to_le_bytes());
        o.extend(glyph.offset.ascender_offset.to_le_bytes());
    }
    publish(host, [(advances, &a), (offsets, &o)])
}

fn spacing(host: &mut impl Host, a: Arguments<'_>) -> Result<u64> {
    let [leading, trailing, minimum_advance] = [a.u32(0), a.u32(1), a.u32(2)].map(f32::from_bits);
    let spacing = dw::CharacterSpacing {
        leading,
        trailing,
        minimum_advance,
    };
    let (n, m) = (a.u32(3), a.u32(4));
    if n > 65535 || m > 65535 || (n == 0) != (m == 0) {
        return Err(Error::INVALID_ARGUMENT);
    }
    if m == 0 {
        spacing.apply_to(&mut [], &[])?;
        return Ok(0);
    }
    let clusters = layout::utf16(host, a[5], n)?;
    let flags = layout::utf16(host, a[8], m)?;
    if clusters
        .iter()
        .any(|&i| flags.get(i as usize).is_none_or(|v| v & 16 == 0))
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    let properties: Vec<_> = flags
        .into_iter()
        .map(|f| dw::GlyphProperties {
            cluster_start: f & 16 != 0,
            diacritic: f & 32 != 0,
            zero_width: f & 64 != 0,
        })
        .collect();
    // The caller may reuse both arrays in place. Read every input before
    // validating and publishing the two disjoint result spans.
    let advances = memory::read_vec(host, a[6], m as usize * 4)?;
    let offsets = memory::read_vec(host, a[7], m as usize * 8)?;
    let mut glyphs = Vec::new();
    glyphs
        .try_reserve_exact(m as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for i in 0..m as usize {
        let advance = f32::from_bits(memory::at_u32(&advances, 4 * i));
        let advance_offset = f32::from_bits(memory::at_u32(&offsets, 8 * i));
        let ascender_offset = f32::from_bits(memory::at_u32(&offsets, 8 * i + 4));
        if ![advance, advance_offset, ascender_offset]
            .into_iter()
            .all(f32::is_finite)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        glyphs.push(dw::Glyph {
            id: 0,
            advance,
            offset: dw::GlyphOffset {
                advance_offset,
                ascender_offset,
            },
        });
    }
    spacing.apply_to(&mut glyphs, &properties)?;
    positions(host, &glyphs, a[9], a[10])
}

impl Process {
    pub(super) fn extended_analysis(
        &self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            10 => spacing(host, a),
            13 | 19 => {
                let (origin, out) = if slot == 19 {
                    ([a.u32(2), a.u32(3)].map(f32::from_bits), a[4])
                } else {
                    ([0.; 2], a[2])
                };
                let transform =
                    dw::TextAnalyzer::orientation_transform(a.u32(0), a.u32(1) != 0, origin)?;
                memory::bytes(host, out, transform.map(f32::to_le_bytes).as_flattened())
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
