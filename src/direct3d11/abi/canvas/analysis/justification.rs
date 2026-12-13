//! Copy all inputs before writing. JustifyGlyphAdvances specifically permits
//! in-place updates of both position arrays.
use super::*;
use dw::justification::{Class, Opportunity, distribute, insert_count};

fn class(bits: u16) -> Class {
    match bits & 15 {
        1 => Class::ArabicSpace,
        2 => Class::Character,
        4 => Class::Space,
        8..=15 => Class::Kashida,
        _ => Class::None,
    }
}

fn opportunity_bytes(op: Opportunity) -> [[u8; 4]; 4] {
    let flags = u32::from(op.expansion_priority)
        | u32::from(op.compression_priority) << 8
        | u32::from(op.residual_expansion) << 16
        | u32::from(op.residual_compression) << 17
        | u32::from(op.leading) << 18
        | u32::from(op.trailing) << 19;
    [
        op.expansion_min.to_bits(),
        op.expansion_max.to_bits(),
        op.compression_max.to_bits(),
        flags,
    ]
    .map(u32::to_le_bytes)
}

fn justify(host: &mut impl Host, a: Arguments<'_>) -> Result<u64> {
    let target = f32::from_bits(a.u32(0));
    let n = a.u32(1);
    if n > 65535 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if n == 0 {
        distribute(target, &[], &[])?;
        return Ok(0);
    }
    let bytes = memory::read_vec(host, a[2], n as usize * 16)?;
    let ops: Vec<_> = bytes
        .chunks_exact(16)
        .map(|b| {
            let flags = memory::at_u32(b, 12);
            Opportunity {
                expansion_min: f32::from_bits(memory::at_u32(b, 0)),
                expansion_max: f32::from_bits(memory::at_u32(b, 4)),
                compression_max: f32::from_bits(memory::at_u32(b, 8)),
                expansion_priority: flags as u8,
                compression_priority: (flags >> 8) as u8,
                residual_expansion: flags & (1 << 16) != 0,
                residual_compression: flags & (1 << 17) != 0,
                leading: flags & (1 << 18) != 0,
                trailing: flags & (1 << 19) != 0,
            }
        })
        .collect();
    let mut glyphs = extended::glyphs(host, n, a[3], a[4])?;
    let widths: Vec<_> = glyphs.iter().map(|g| g.advance).collect();
    let advanced = distribute(target, &widths, &ops)?;
    for ((g, new), op) in glyphs.iter_mut().zip(advanced).zip(ops) {
        if new != g.advance {
            g.offset.advance_offset += op.offset(new - g.advance);
            if !g.offset.advance_offset.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            g.advance = new;
        }
    }
    let (widths, offsets) = extended::arrays(&glyphs)?;
    publish(
        host,
        [
            (a[5], &widths),
            (a[6], if a[6] == 0 { &[] } else { &offsets }),
        ],
    )
}

fn opportunities(
    host: &mut impl Host,
    a: Arguments<'_>,
    props: dw::ScriptProperties,
    extension: Option<dw::Glyph>,
    map: &[u16],
    flags: &[u16],
) -> Result<u64> {
    let text = layout::utf16(host, a[5], a.u32(3))?;
    let em = f32::from_bits(a.u32(1));
    let mut output = vec![[[0; 4]; 4]; flags.len()];
    let mut start = 0;
    while start < text.len() {
        let mut end = start + 1;
        while end < text.len() && map[end] == map[start] {
            end += 1;
        }
        if end < text.len()
            && (0xd800..=0xdbff).contains(&text[end - 1])
            && (0xdc00..=0xdfff).contains(&text[end])
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let first = map[start] as usize;
        let after = map.get(end).map_or(flags.len(), |&v| v as usize);
        let cluster = &flags[first..after];
        let kind = if matches!(text[start], 0x20 | 0x1680 | 0x2000..=0x200a | 0x3000) {
            Class::Space
        } else if text[start] < 0x20 || cluster.iter().all(|v| v & 0x40 != 0) {
            Class::None
        } else if class(flags[after - 1]) == Class::Kashida {
            Class::Kashida
        } else if props.discrete {
            Class::Character
        } else {
            Class::None
        };
        output[after - 1] = opportunity_bytes(Opportunity::cluster(
            kind,
            props,
            em,
            extension,
            end == text.len(),
        ));
        start = end;
    }
    publish(host, [(a[8], output.as_flattened().as_flattened())])
}

fn insert(
    host: &mut impl Host,
    a: Arguments<'_>,
    extension: Option<dw::Glyph>,
    mut map: Vec<u16>,
    flags: &[u16],
) -> Result<u64> {
    let count = a.u32(4);
    let ids = layout::utf16(host, a[7], count)?;
    let mut glyphs = extended::glyphs(host, count, a[9], a[10])?;
    let old = if count == 0 {
        Vec::new()
    } else {
        memory::read_vec(host, a[8], count as usize * 4)?
    };
    let mut required = count;
    let mut counts = Vec::with_capacity(flags.len());
    for (i, (g, &id)) in glyphs.iter_mut().zip(&ids).enumerate() {
        let original = f32::from_bits(memory::at_u32(&old, 4 * i));
        if !original.is_finite() {
            return Err(Error::INVALID_ARGUMENT);
        }
        g.id = id;
        let k = insert_count(class(flags[i]), extension, g.advance - original)?;
        required = required.checked_add(k).ok_or(Error::INVALID_ARGUMENT)?;
        counts.push(k);
    }
    if required > a.u32(5) || required > u16::MAX.into() {
        memory::bytes(host, a[12], &required.to_le_bytes())?;
        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(required as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    let mut next = 0;
    for (i, (mut g, k)) in glyphs.into_iter().zip(counts).enumerate() {
        while next < map.len() && map[next] as usize == i {
            map[next] = output.len() as u16;
            next += 1;
        }
        if let Some(extra) = extension
            && k != 0
        {
            g.advance -= extra.advance * k as f32;
            output.push(g);
            output.extend(std::iter::repeat_n(extra, k as usize));
        } else {
            output.push(g);
        }
    }
    let (advances, offsets) = extended::arrays(&output)?;
    let clusters = if a[13] == 0 {
        Vec::new()
    } else {
        binary_u16(map)
    };
    publish(
        host,
        [
            (a[12], &required.to_le_bytes()),
            (a[13], &clusters),
            (a[14], &binary_u16(output.iter().map(|g| g.id))),
            (a[15], &advances),
            (a[16], &offsets),
        ],
    )
}

impl Process {
    pub(super) fn justify_call(
        &self,
        host: &mut impl Host,
        analyzer: &dw::TextAnalyzer,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 17 {
            return justify(host, a);
        }
        let (n, m) = (a.u32(3), a.u32(4));
        if n > 65535 || m > 65535 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let face = if a[0] == 0 {
            None
        } else {
            Some(self.font_face(host, a[0])?.0)
        };
        let script = source::script_analysis(a[2])?;
        let extension = analyzer.elongation(face.as_ref(), script, f32::from_bits(a.u32(1)))?;
        let flags = layout::utf16(host, a[if slot == 16 { 7 } else { 11 }], m)?;
        let map = if slot == 18 && a[6] == 0 && a[13] == 0 {
            Vec::new()
        } else {
            let map = layout::utf16(host, a[6], n)?;
            if (n == 0) != (m == 0)
                || map.first().is_some_and(|&i| i != 0)
                || !map.is_sorted()
                || map
                    .iter()
                    .any(|&i| flags.get(i as usize).is_none_or(|f| f & 16 == 0))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            map
        };
        if slot == 16 {
            opportunities(
                host,
                a,
                dw::TextAnalyzer::script_properties(script),
                extension,
                &map,
                &flags,
            )
        } else {
            insert(host, a, extension, map, &flags)
        }
    }
}
