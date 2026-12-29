//! A fallback snapshot resolves family names once. The interval index keeps
//! declaration order even when mappings overlap.
use super::{
    Error, FontAttributes, FontCollection, FontFace, FontFamily, Result, TextFormat, TextStyle,
    analysis::scalars,
};
use icu_segmenter::GraphemeClusterSegmenter;
use std::{collections::BTreeSet, ops::RangeInclusive, rc::Rc};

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
    // The index is immutable and produced in sorted order. End offsets
    // delimit every candidate list in a single contiguous vector.
    by_start: Vec<(u32, usize)>,
    candidates: Vec<usize>,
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
    fn reserve(&mut self, additional: usize) -> Result<()> {
        if additional > 65536usize.saturating_sub(self.mappings.len()) {
            return Err(Error::OUT_OF_MEMORY);
        }
        self.mappings
            .try_reserve(additional)
            .map_err(|_| Error::OUT_OF_MEMORY)
    }
    pub fn add_mapping(&mut self, mut record: FontMapping) -> Result<()> {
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
        self.reserve(1)?;
        let mut families = Vec::new();
        for name in std::mem::take(&mut record.families) {
            if let Some(id) = record.collection.find_family_name(&name) {
                families.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                families.push(id);
            }
        }
        self.mappings.push(Rc::new(Mapping { record, families }));
        Ok(())
    }
    pub fn include_system_fallback(&mut self) {
        self.system = true;
    }
    pub(crate) fn checked_append(&mut self, fallback: &FontFallback) -> Result<()> {
        self.reserve(fallback.0.mappings.len())?;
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
        let count = self
            .mappings
            .iter()
            .try_fold(0usize, |count, mapping| {
                count.checked_add(mapping.record.ranges.len() * 2)
            })
            .ok_or(Error::OUT_OF_MEMORY)?;
        remaining = remaining.checked_sub(count).ok_or(Error::OUT_OF_MEMORY)?;
        let mut events = Vec::new();
        events
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for (i, mapping) in self.mappings.iter().enumerate() {
            for range in &mapping.record.ranges {
                events.push((*range.start(), false, i));
                events.push((range.end() + 1, true, i));
            }
        }
        events.sort_unstable_by_key(|&(p, remove, _)| (p, !remove));
        let mut active = BTreeSet::new();
        let mut by_start = Vec::new();
        let mut candidates = Vec::new();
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
            candidates
                .try_reserve(active.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            candidates.extend(active.iter().copied());
            by_start.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            by_start.push((batch[0].0, candidates.len()));
        }
        let mut mappings = Vec::new();
        mappings
            .try_reserve_exact(self.mappings.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        mappings.extend(self.mappings.iter().cloned());
        Ok(FontFallback(Rc::new(Index {
            by_start,
            candidates,
            mappings,
            system: self.system,
            snapshot: self.snapshot.clone(),
        })))
    }
}

impl FontFace {
    fn covers(&self, text: &[u16], locale: &str) -> bool {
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
        // An emoji ZWJ sequence can have complete scalar coverage even in
        // a face without the substitution for the requested pictograph.
        if text.contains(&0x200d) {
            use icu_properties::{CodePointSetData, props::ExtendedPictographic};
            let pictographs = CodePointSetData::new::<ExtendedPictographic>();
            if scalars(text)
                .filter(|&c| pictographs.contains(c))
                .nth(1)
                .is_some()
            {
                let mut buffer = harfrust::Buffer::new();
                buffer.push_utf16(text, 0);
                buffer.set_language(harfrust::Language::new(locale.as_bytes()));
                buffer.guess_segment_properties();
                buffer.set_flags(harfrust::BufferFlags::REMOVE_DEFAULT_IGNORABLES);
                let font = harfrust::ShaperFont::new(self.shaper());
                return harfrust::shape(&font, &mut buffer, harfrust::ShapeOptions::new()).is_ok()
                    && matches!(buffer.glyph_infos(), [glyph] if glyph.glyph_id != 0);
            }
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
                .filter(|face| face.covers(cluster, locale))
                .map(|f| (f.clone(), 1., base))
                .or_else(|| self.candidate(family, attrs, locale, cluster))
                .or_else(|| {
                    self.0
                        .system
                        .then(|| {
                            system
                                .fallback(locale)
                                .find(|f| f.covers(cluster, locale))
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
        let starts = &self.0.by_start;
        let count = starts.partition_point(|&(start, _)| {
            #[cfg(test)]
            super::cost::note(|counts| counts.comparisons += 1);
            start <= code
        });
        let (_, end) = *starts[..count].last()?;
        let begin = if count > 1 { starts[count - 2].1 } else { 0 };
        for &id in &self.0.candidates[begin..end] {
            #[cfg(test)]
            crate::directwrite::cost::note(|counts| counts.candidates += 1);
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
                if face.covers(cluster, locale) {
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
        if style.face.covers(cluster, &style.locale) {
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
                .find(|f| f.covers(cluster, &style.locale))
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
        if let Some(face) = font
            .preferred()
            .filter(|face| face.covers(cluster, &style.locale))
        {
            return (face.clone(), style.em_size);
        }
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

#[test]
fn fallback_index_bounds_overlap_expansion_and_both_mapping_paths() {
    let mapping = || FontMapping {
        collection: FontCollection::default(),
        families: vec!["Family".into()],
        ranges: vec![1..=2, 3..=4],
        locale: None,
        base_family: None,
        scale: 1.,
    };
    let mut builder = FontFallbackBuilder::default();
    builder.add_mapping(mapping()).unwrap();
    let single = builder.build_bounded().unwrap();
    assert_eq!(&single.0.by_start, &[(1, 1), (3, 2), (5, 2)]);
    assert_eq!(builder.index(5).unwrap_err(), Error::OUT_OF_MEMORY);
    builder.mappings.resize(65536, builder.mappings[0].clone());
    assert_eq!(builder.checked_append(&single), Err(Error::OUT_OF_MEMORY));
    assert_eq!(builder.add_mapping(mapping()), Err(Error::OUT_OF_MEMORY));
}

#[test]
fn joined_emoji_requires_substitution_before_a_family_claims_the_cluster() {
    use super::{Font, FontFile};
    let data = include_bytes!("../../tests/support/fonts/probe.ttf");
    let complete = FontFile::new(data.as_slice(), 0).face(0).unwrap();
    let mut parts = data.to_vec();
    // Drop the substitution table, retaining every scalar and variation mapping.
    let tag = parts[12..]
        .chunks_exact_mut(16)
        .find(|r| &r[..4] == b"GSUB")
        .unwrap();
    tag[..4].copy_from_slice(b"GTAB");
    let parts = FontFace::from_bytes(parts, 0).unwrap();
    for ch in ['👩', '💻', '❤'] {
        assert_ne!(parts.glyph_index(ch), 0);
        assert_eq!(parts.glyph_index(ch), complete.glyph_index(ch));
    }
    let fonts = FontCollection::new(vec![
        Font::new("Parts", parts.clone()).unwrap(),
        Font::new("Joined", complete.clone()).unwrap(),
    ])
    .unwrap();
    let mut builder = FontFallbackBuilder::default();
    builder
        .add_mapping(FontMapping {
            collection: fonts.clone(),
            families: vec!["Parts".into(), "Joined".into()],
            ranges: vec![0..=0x10ffff],
            locale: None,
            base_family: None,
            scale: 1.25,
        })
        .unwrap();
    let fallback = builder.build();
    let mut format = TextFormat::new(parts.clone(), 16., "en-US").unwrap();
    format.fallback = Some(fallback.clone());
    for (s, length, face, scale) in [
        ("👩‍💻A", 5, &complete, 1.25),
        ("👩💻", 4, &parts, 1.),
        ("❤\u{fe0f}", 2, &parts, 1.),
    ] {
        let text = s.encode_utf16().collect::<Vec<_>>();
        let mapped = format.map_characters(&text);
        assert_eq!((mapped.length, mapped.scale), (length, scale), "{s}");
        assert!(mapped.face.unwrap().same_object(face));
        let (len, hit, factor) =
            fallback.map_prefix(&fonts, "Parts", Default::default(), "en-US", &text);
        assert_eq!((len, factor), (length, scale));
        assert!(hit.unwrap().1.same_object(face));
    }
    for s in ["❤\u{fe0e}", "💻‍👩"] {
        let text = s.encode_utf16().collect::<Vec<_>>();
        let missing = format.map_characters(&text);
        assert!(missing.face.is_none());
        assert_eq!((missing.length, missing.scale), (text.len(), 1.));
    }
}
