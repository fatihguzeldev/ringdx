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
    mappings: Vec<Rc<Mapping>>,
    system: bool,
    snapshot: Option<FontCollection>,
}
#[derive(Default, Debug)]
struct Index {
    mappings: Vec<Rc<Mapping>>,
    by_start: BTreeMap<u32, Vec<usize>>,
    system: bool,
    snapshot: Option<FontCollection>,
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
    pub(crate) fn with_base(collection: FontCollection) -> Self {
        Self {
            snapshot: Some(collection),
            ..Default::default()
        }
    }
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
        self.mappings.push(Rc::new(Mapping { record, families }));
        Ok(())
    }
    pub fn include_system_fallback(&mut self) {
        self.system = true;
    }
    pub(crate) fn checked_append(&mut self, fallback: &FontFallback) -> Result<()> {
        if self.mappings.len() + fallback.0.mappings.len() > 65536 {
            return Err(Error::OUT_OF_MEMORY);
        }
        self.add_mappings(fallback);
        Ok(())
    }
    pub fn add_mappings(&mut self, fallback: &FontFallback) {
        self.system |= fallback.0.system;
        if self.snapshot.is_none() {
            self.snapshot = fallback.0.snapshot.clone();
        }
        self.mappings.extend(fallback.0.mappings.iter().cloned());
    }
    pub fn build(&self) -> FontFallback {
        self.index(usize::MAX).expect("available address space")
    }
    pub(crate) fn build_bounded(&self) -> Result<FontFallback> {
        self.index(4 * 1024 * 1024)
    }
    fn index(&self, mut remaining: usize) -> Result<FontFallback> {
        let mut events = Vec::new();
        for (i, mapping) in self.mappings.iter().enumerate() {
            remaining = remaining
                .checked_sub(mapping.record.ranges.len() * 2)
                .ok_or(Error::OUT_OF_MEMORY)?;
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
            remaining = remaining
                .checked_sub(active.len())
                .ok_or(Error::OUT_OF_MEMORY)?;
            by_start.insert(batch[0].0, active.iter().copied().collect());
        }
        Ok(FontFallback(Rc::new(Index {
            by_start,
            mappings: self.mappings.clone(),
            system: self.system,
            snapshot: self.snapshot.clone(),
        })))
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
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::downgrade(&self.0) as std::rc::Weak<dyn std::any::Any>
    }
    pub(crate) fn base(&self) -> FontCollection {
        self.0.snapshot.clone().unwrap_or_default()
    }
    pub fn system(collection: FontCollection) -> Self {
        Self(Rc::new(Index {
            snapshot: Some(collection),
            system: true,
            ..Default::default()
        }))
    }
    pub(crate) fn map_prefix(
        &self,
        base: &FontCollection,
        family: &str,
        attrs: FontAttributes,
        locale: &str,
        text: &[u16],
    ) -> (usize, Option<(FontCollection, FontFace)>, f32) {
        let primary = base.face(family, attrs).ok();
        let mut mapped: Option<(FontCollection, FontFace)> = None;
        let mut length = 0;
        let mut scale = 1.;
        let system = self.0.snapshot.as_ref().unwrap_or(base);
        for end in GraphemeClusterSegmenter::new().segment_utf16(text).skip(1) {
            let cluster = &text[length..end];
            let next = primary
                .as_ref()
                .filter(|face| face.covers(cluster))
                .map(|f| (f.clone(), 1., base))
                .or_else(|| self.candidate(family, attrs, locale, cluster))
                .or_else(|| {
                    self.0
                        .system
                        .then(|| {
                            system
                                .fallback(locale)
                                .find(|f| f.covers(cluster))
                                .map(|f| (f.clone(), 1., system))
                        })
                        .flatten()
                });
            if length == 0 {
                if let Some((face, new_scale, collection)) = next {
                    scale = new_scale;
                    mapped = Some((collection.clone(), face));
                }
            } else if mapped.as_ref().map(|(_, f)| (f.identity(), scale))
                != next.map(|(f, s, _)| (f.identity(), s))
            {
                break;
            }
            length = end;
        }
        (length, mapped, scale)
    }
    fn candidate(
        &self,
        family: &str,
        attrs: FontAttributes,
        locale: &str,
        cluster: &[u16],
    ) -> Option<(FontFace, f32, &FontCollection)> {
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
                    return Some((face.clone(), record.scale, &record.collection));
                }
            }
        }
        None
    }
}

impl TextFormat {
    fn map_cluster(
        &self,
        style: &TextStyle,
        font: Option<&super::layout::FontSelection>,
        cluster: &[u16],
    ) -> (Option<FontFace>, f32) {
        if style.face.covers(cluster) {
            return (Some(style.face.clone()), 1.);
        }
        if let Some(explicit) = &self.fallback {
            if let Some((face, scale, _)) = explicit.candidate(
                font.map_or(&self.family, |f| &f.family),
                font.map_or(self.attributes, |f| f.attributes),
                &style.locale,
                cluster,
            ) {
                return (Some(face), scale);
            }
            if !explicit.0.system {
                return (None, 1.);
            }
        }
        (
            self.fallback
                .as_ref()
                .and_then(|f| f.0.snapshot.as_ref())
                .unwrap_or_else(|| font.map_or(&self.collection, |f| &f.collection))
                .fallback(&style.locale)
                .find(|f| f.covers(cluster))
                .cloned(),
            1.,
        )
    }
    pub(super) fn resolve(
        &self,
        style: &TextStyle,
        font: &super::layout::FontSelection,
        cluster: &[u16],
    ) -> (FontFace, f32) {
        let (face, scale) = self.map_cluster(style, Some(font), cluster);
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
            let (face, scale) = self.map_cluster(&self.style, None, &text[mapped.length..end]);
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
