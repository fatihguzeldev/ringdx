use super::*;

pub(super) fn positions(
    host: &mut impl Host,
    glyphs: &[dw::Glyph],
    advances: u64,
    offsets: u64,
) -> Result<u64> {
    let (a, o) = arrays(glyphs)?;
    publish(host, [(advances, &a), (offsets, &o)])
}

pub(super) fn arrays(glyphs: &[dw::Glyph]) -> Result<(Vec<u8>, Vec<u8>)> {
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
    Ok((a, o))
}

pub(super) fn glyphs(
    host: &impl Host,
    m: u32,
    advances: u64,
    offsets: u64,
) -> Result<Vec<dw::Glyph>> {
    if m == 0 {
        return Ok(Vec::new());
    }
    let advances = memory::read_vec(host, advances, m as usize * 4)?;
    let offsets = memory::read_vec(host, offsets, m as usize * 8)?;
    let mut glyphs = Vec::new();
    glyphs
        .try_reserve_exact(m as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for i in 0..m as usize {
        let advance = f32::from_bits(memory::at_u32(&advances, i * 4));
        let advance_offset = f32::from_bits(memory::at_u32(&offsets, i * 8));
        let ascender_offset = f32::from_bits(memory::at_u32(&offsets, i * 8 + 4));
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
    Ok(glyphs)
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
            justification: Default::default(),
            cluster_start: f & 16 != 0,
            diacritic: f & 32 != 0,
            zero_width: f & 64 != 0,
        })
        .collect();
    // The caller may reuse both arrays in place. Read every input before
    // validating and publishing the two disjoint result spans.
    let mut glyphs = glyphs(host, m, a[6], a[7])?;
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
            11 => {
                use dw::Baseline::*;
                let (face, _) = self.font_face(host, a[0])?;
                let baseline = match a.u32(1) {
                    0 => Default,
                    1 => Roman,
                    2 => Central,
                    3 => Math,
                    4 => Hanging,
                    5 => IdeographicBottom,
                    6 => IdeographicTop,
                    7 => Minimum,
                    8 => Maximum,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                let script = source::script_analysis(a[4])?;
                let locale = if a[5] == 0 {
                    None
                } else {
                    Some(fonts::name(host, a[5])?)
                };
                let (coord, exists) = face.baseline(
                    baseline,
                    script,
                    locale.as_deref().unwrap_or("und"),
                    a[2] != 0,
                    a[3] != 0,
                )?;
                pair(host, a[6], a[7], [coord as u32, u32::from(exists)])
            }
            14 => {
                // An invalid analysis still receives generic unknown-script properties.
                let parsed = source::script_analysis(a[0]);
                let script = parsed.unwrap_or(dw::Script::Unknown);
                let props = dw::TextAnalyzer::script_properties(script);
                let flags = [
                    props.restrict_caret,
                    props.word_dividers,
                    props.discrete,
                    props.block,
                    props.distribute_within,
                    props.connected,
                    props.cursive,
                ]
                .into_iter()
                .enumerate()
                .fold(0u32, |v, (i, b)| v | (u32::from(b) << i));
                let values = [
                    script.as_iso15924_tag().swap_bytes(),
                    props.iso_number.into(),
                    props.lookahead,
                    props.justification.map_or(0, u32::from),
                    flags,
                ]
                .map(u32::to_le_bytes);
                memory::bytes(host, a[1], values.as_flattened())?;
                parsed.map(|_| 0)
            }
            15 => {
                let (face, _) = self.font_face(host, a[2])?;
                let text = layout::utf16(host, a[0], a.u32(1))?;
                let (simple, len, glyphs) = face.text_complexity(&text)?;
                let bytes = if a[5] != 0 {
                    binary_u16(glyphs)
                } else {
                    Vec::new()
                };
                publish(
                    host,
                    [
                        (a[3], &u32::from(simple).to_le_bytes()),
                        (a[4], &(len as u32).to_le_bytes()),
                        (a[5], &bytes),
                    ],
                )
            }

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
            20 | 21 => {
                let (face, _) = self.font_face(host, a[0])?;
                let script = source::script_analysis(a[1])?;
                let locale = if a[2] == 0 {
                    String::from("und")
                } else {
                    fonts::name(host, a[2])?
                };
                if slot == 20 {
                    let tags = face.typographic_features(script, &locale)?;
                    let count = tags.len() as u32;
                    if count > a.u32(3) {
                        memory::bytes(host, a[4], &count.to_le_bytes())?;
                        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
                    }
                    publish(
                        host,
                        [(a[4], &count.to_le_bytes()), (a[5], tags.as_flattened())],
                    )
                } else {
                    if a.u32(4) > 65535 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let ids = layout::utf16(host, a[5], a.u32(4))?;
                    let flags = face.check_typographic_feature(
                        script,
                        &locale,
                        a.u32(3).to_le_bytes(),
                        &ids,
                    )?;
                    publish(host, [(a[6], &flags)])
                }
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
