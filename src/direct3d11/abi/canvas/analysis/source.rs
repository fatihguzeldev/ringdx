//! Keep callbacks synchronous. A font stream can break between surrogate
//! halves, so assemble the complete logical span before running itemization.
use super::*;
use crate::direct3d11::abi::TextAnalysis;
use icu_properties::{PropertyParser, props::Script};

pub(super) fn script_analysis(value: u64) -> Result<dw::Script> {
    use icu_properties::{PropertyNamesShort, props::EnumeratedProperty};
    fn property<T: EnumeratedProperty>(id: u16) -> Result<T> {
        T::try_from_u32(id.into()).map_err(|_| Error::INVALID_ARGUMENT)
    }
    let script = property::<Script>(value as u16)?;
    if value >> 32 > 1 {
        return Err(Error::INVALID_ARGUMENT);
    }
    PropertyNamesShort::<Script>::new()
        .get(script)
        .and_then(dw::Script::from_short_name)
        .ok_or(Error::INVALID_ARGUMENT)
}
fn breaks(text: &[u16], clusters: &[dw::TextCluster]) -> Result<Vec<u8>> {
    let mut flags = Vec::new();
    flags
        .try_reserve_exact(text.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    let mut before = 2;
    for cluster in clusters {
        for i in cluster.range.clone() {
            let after = if i + 1 < cluster.range.end {
                2
            } else if cluster.hard_break {
                3
            } else if cluster.break_after {
                1
            } else {
                2
            };
            flags.push(
                before
                    | (after << 2)
                    | (u8::from(cluster.whitespace) << 4)
                    | (u8::from(text[i] == 0xad) << 5),
            );
            before = after;
        }
    }
    Ok(flags)
}

pub(super) fn analyze(
    process: &Process,
    host: &mut impl Host,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    let (source, start, len, sink) = (a[0], a.u32(1), a.u32(2), a[3]);
    let end = start.checked_add(len).ok_or(Error::INVALID_ARGUMENT)?;
    if source == 0 || sink == 0 {
        return Err(POINTER);
    }
    if len == 0 {
        return Ok(0);
    }
    if len > 1024 * 1024 {
        return Err(Error::OUT_OF_MEMORY);
    }
    let mut text = Vec::new();
    let mut sections = Vec::new();
    let mut rtl = false;
    let mut pos = start;
    while pos < end {
        let span = host.dwrite_text_span(source, pos..end)?;
        if span.text.is_empty() || span.text.len() > (end - pos) as usize {
            return Err(Error::INVALID_ARGUMENT);
        }
        let stop = pos + span.text.len() as u32;
        let state = host.dwrite_analysis_attributes(source, pos..stop)?;
        if state.bidi_level.is_some_and(|v| v > 126) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if slot == 5 {
            // The host's reference is borrowed for this synchronous callback.
            // Never cache it across subsequent source calls.
            if let Some(reference) = state.substitution {
                if reference.interface() != I::WriteNumberSubstitution {
                    return Err(NO_INTERFACE);
                }
                process.object(reference)?;
            }
            host.dwrite_analysis_sink(
                sink,
                pos..stop,
                TextAnalysis::NumberSubstitution(state.substitution),
            )?;
        } else {
            text.try_reserve(span.text.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            text.extend(span.text);
            if pos == start {
                rtl = state.right_to_left;
            }
            if slot == 12 {
                sections.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                sections.push((text.len(), state.stacked, state.bidi_level));
            }
        }
        pos = stop;
    }
    if slot == 5 {
        return Ok(0);
    }
    if slot == 4 {
        let mut at = start;
        for group in dw::bidi_levels(&text, rtl).chunk_by(|a, b| a == b) {
            let (explicit, resolved) = group[0];
            let next = at + group.len() as u32;
            host.dwrite_analysis_sink(sink, at..next, TextAnalysis::Bidi { explicit, resolved })?;
            at = next;
        }
        return Ok(0);
    }
    let clusters = dw::analyze_text(&text, rtl);
    if slot == 6 {
        let flags = breaks(&text, &clusters)?;
        host.dwrite_analysis_sink(sink, start..end, TextAnalysis::LineBreakpoints(&flags))?;
        return Ok(0);
    }
    let mut section = 0;
    let mut previous = None;
    let mut from = start;
    for group in clusters {
        let units = &text[group.range.clone()];
        let kind = if slot == 3 {
            let script = PropertyParser::<Script>::new()
                .get_strict_u16(group.script.short_name())
                .unwrap_or(0);
            TextAnalysis::Script {
                script,
                no_visual: group.hard_break || group.tab,
            }
        } else {
            while sections[section].0 <= group.range.start {
                section += 1;
            }
            let (_, stacked, bidi_level) = sections[section];
            let sideways = dw::TextAnalyzer::upright(units, stacked);
            let level = bidi_level.unwrap_or(group.bidi_level);
            TextAnalysis::Orientation {
                angle: if sideways {
                    0
                } else if level & 1 != 0 {
                    3
                } else {
                    1
                },
                adjusted_level: if sideways { level & !1 } else { level },
                sideways,
                right_to_left: level & 1 != 0,
            }
        };
        if let Some(last) = previous.replace(kind)
            && last != kind
        {
            let to = start + group.range.start as u32;
            host.dwrite_analysis_sink(sink, from..to, last)?;
            from = to;
        }
    }
    if let Some(last) = previous {
        host.dwrite_analysis_sink(sink, from..end, last)?;
    }
    Ok(0)
}
