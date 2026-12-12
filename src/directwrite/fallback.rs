//! A fallback snapshot resolves family names once. The interval index keeps
//! declaration order even when mappings overlap.
use super::{
    Error, FontAttributes, FontCollection, FontFace, FontFamily, Result, TextFormat, TextStyle,
    analysis::scalars,
};
use icu_segmenter::GraphemeClusterSegmenter;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
    rc::Rc,
};

#[derive(Clone, Debug)]
pub struct FontMapping {
    pub collection: FontCollection,
    pub families: Vec<String>,
    pub ranges: Vec<RangeInclusive<u32>>,
    pub locale: Option<String>,
    pub base_family: Option<String>,
    pub scale: f32,
}
#[derive(Clone, Debug)]
struct Mapping {
    record: FontMapping,
    families: Vec<usize>,
}
#[derive(Default)]
pub struct FontFallbackBuilder {
    mappings: Vec<Mapping>,
    system: bool,
}
#[derive(Default, Debug)]
struct Index {
    mappings: Vec<Mapping>,
    by_start: BTreeMap<u32, Vec<usize>>,
    system: bool,
}
#[derive(Clone, Debug, Default)]
pub struct FontFallback(Rc<Index>);
#[derive(Debug)]
pub struct MappedCharacters {
    pub face: Option<FontFace>,
    pub scale: f32,
    pub length: usize,
}
impl FontFallbackBuilder {
    pub fn add_mapping(&mut self, record: FontMapping) -> Result<()> {
        if !record.scale.is_finite()
            || record.scale <= 0.
            || record.ranges.is_empty()
            || record.families.is_empty()
            || record.families.iter().any(String::is_empty)
            || record
                .ranges
                .iter()
                .any(|r| r.is_empty() || *r.end() > 0x10ffff)
            || record.ranges.windows(2).any(|w| w[0].end() >= w[1].start())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let families = record
            .families
            .iter()
            .filter_map(|name| record.collection.find_family_name(name))
            .collect();
        self.mappings.push(Mapping { record, families });
        Ok(())
    }
    pub fn include_system_fallback(&mut self) {
        self.system = true;
    }
    pub fn add_mappings(&mut self, fallback: &FontFallback) {
        self.system |= fallback.0.system;
        self.mappings.extend(fallback.0.mappings.iter().cloned());
    }
    pub fn build(&self) -> FontFallback {
        let mut events = Vec::new();
        for (i, mapping) in self.mappings.iter().enumerate() {
            for range in &mapping.record.ranges {
                events.push((*range.start(), false, i));
                events.push((range.end() + 1, true, i));
            }
        }
        events.sort_unstable_by_key(|&(p, remove, _)| (p, !remove));
        let mut active = BTreeSet::new();
        let mut by_start = BTreeMap::new();
        for batch in events.chunk_by(|a, b| a.0 == b.0) {
            for &(_, remove, i) in batch {
                if remove {
                    active.remove(&i);
                } else {
                    active.insert(i);
                }
            }
            by_start.insert(batch[0].0, active.iter().copied().collect());
        }
        FontFallback(Rc::new(Index {
            by_start,
            mappings: self.mappings.clone(),
            system: self.system,
        }))
    }
}

impl FontFace {
    fn covers(&self, text: &[u16]) -> bool {
        let mut previous = None;
        let cmap = self.shaper().charmap();
        for ch in scalars(text) {
            if matches!(ch,'\u{fe00}'..='\u{fe0f}'|'\u{e0100}'..='\u{e01ef}') {
                if previous.is_none_or(|p: char| cmap.map_unicode_variant(p, ch).is_none()) {
                    return false;
                }
            } else if !ch.is_control()
                && !matches!(ch, '\u{200c}' | '\u{200d}')
                && self.glyph_index(ch) == 0
            {
                return false;
            }
            previous = Some(ch);
        }
        true
    }
}
impl FontFallback {
    fn candidate(
        &self,
        family: &str,
        attrs: FontAttributes,
        locale: &str,
        cluster: &[u16],
    ) -> Option<(FontFace, f32)> {
        let code = scalars(cluster).next()? as u32;
        let (_, candidates) = self.0.by_start.range(..=code).next_back()?;
        for &id in candidates {
            let mapping = &self.0.mappings[id];
            let record = &mapping.record;
            if record
                .base_family
                .as_deref()
                .is_some_and(|name| !family.eq_ignore_ascii_case(name))
                || record.locale.as_deref().is_some_and(|name| {
                    !locale.eq_ignore_ascii_case(name)
                        && !locale
                            .split('-')
                            .next()
                            .is_some_and(|lang| lang.eq_ignore_ascii_case(name))
                })
            {
                continue;
            }
            let families = record.collection.families();
            for &idx in &mapping.families {
                let family: &FontFamily = &families[idx];
                let face = &family.first_match(attrs).face;
                if face.covers(cluster) {
                    return Some((face.clone(), record.scale));
                }
            }
        }
        None
    }
}

impl TextFormat {
    fn map_cluster(&self, style: &TextStyle, cluster: &[u16]) -> (Option<FontFace>, f32) {
        if style.face.covers(cluster) {
            return (Some(style.face.clone()), 1.);
        }
        if let Some(explicit) = &self.fallback {
            if let Some((face, scale)) =
                explicit.candidate(&self.family, self.attributes, &style.locale, cluster)
            {
                return (Some(face), scale);
            }
            if !explicit.0.system {
                return (None, 1.);
            }
        }
        (
            self.collection
                .fallback(&style.locale)
                .find(|f| f.covers(cluster))
                .cloned(),
            1.,
        )
    }
    pub(super) fn resolve(&self, style: &TextStyle, cluster: &[u16]) -> (FontFace, f32) {
        let (face, scale) = self.map_cluster(style, cluster);
        (
            face.unwrap_or_else(|| style.face.clone()),
            style.em_size * scale,
        )
    }
    pub fn map_characters(&self, text: &[u16]) -> MappedCharacters {
        let mut mapped = MappedCharacters {
            length: 0,
            face: None,
            scale: 1.,
        };
        for end in GraphemeClusterSegmenter::new().segment_utf16(text).skip(1) {
            let (face, scale) = self.map_cluster(&self.style, &text[mapped.length..end]);
            if mapped.length != 0
                && (mapped.scale != scale
                    || mapped.face.as_ref().map(FontFace::identity)
                        != face.as_ref().map(FontFace::identity))
            {
                break;
            }
            mapped = MappedCharacters {
                length: end,
                face,
                scale,
            };
        }
        mapped
    }
}
