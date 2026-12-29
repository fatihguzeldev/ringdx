//! Itemization and OpenType shaping retain UTF-16 code unit indices throughout.
mod bidi;
mod features;
pub mod justification;
mod script;
use super::{Error, FontFace, Glyph, GlyphOffset, GlyphRun, Result};
pub(crate) use bidi::levels as bidi_levels;
use harfrust::{Buffer, Direction, Feature, Language, ShapeOptions, ShaperFont, Tag};
use icu_segmenter::{GraphemeClusterSegmenter, LineSegmenter};
pub use script::{Baseline, ScriptProperties};
use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc};
use unicode_bidi::{Level, utf16::BidiInfo};
pub use unicode_script::Script;
use unicode_script::UnicodeScript;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum MeasuringMode {
    #[default]
    Natural,
    GdiClassic {
        pixels_per_dip: f32,
        transform: [f32; 4],
    },
    GdiNatural {
        pixels_per_dip: f32,
        transform: [f32; 4],
    },
}
impl MeasuringMode {
    pub(super) fn placement_scale(self) -> Result<Option<f32>> {
        let (pixels_per_dip, [xx, xy, yx, yy]) = match self {
            Self::Natural => return Ok(None),
            Self::GdiClassic {
                pixels_per_dip,
                transform,
            }
            | Self::GdiNatural {
                pixels_per_dip,
                transform,
            } => (pixels_per_dip, transform),
        };
        let scale = xx.hypot(xy) * pixels_per_dip;
        if !scale.is_finite() || scale <= 0. || !yx.is_finite() || !yy.is_finite() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Some(if matches!(self, Self::GdiNatural { .. }) {
            scale * 64.
        } else {
            scale
        }))
    }
}

pub(super) fn align(value: f32, grid: Option<f32>) -> Result<f32> {
    let value = grid.map_or(value, |s| (value * s).round() / s);
    if !value.is_finite() {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(value)
}

impl GlyphRun {
    /// Return run-space positions. Device scale only affects grid alignment.
    pub fn origins(&self, [mut x, y]: [f32; 2], mode: MeasuringMode) -> Result<Vec<[f32; 2]>> {
        let grid = mode.placement_scale()?;
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut origins = Vec::with_capacity(self.glyphs.len());
        for &glyph in &self.glyphs {
            let mut point = glyph.origin(&mut x, y, self.bidi_level & 1 != 0)?;
            point[0] = align(point[0], grid)?;
            origins.push(point);
        }
        Ok(origins)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NumberSubstitution {
    #[default]
    None,
    National,
    Contextual,
    User([u16; 10]),
}
impl NumberSubstitution {
    pub fn apply(self, text: &mut [u16], locale: &str, rtl: bool) -> Result<()> {
        if self == Self::None {
            return Ok(());
        }
        let digits = if let Self::User(digits) = self {
            if digits.iter().any(|u| (0xd800..=0xdfff).contains(u)) {
                return Err(Error::INVALID_ARGUMENT);
            }
            digits
        } else {
            let zero = match locale
                .split(['-', '_'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "ar" => 0x0660,
                "fa" | "ur" => 0x06f0,
                "bn" => 0x09e6,
                "th" => 0x0e50,
                _ => return Ok(()),
            };
            std::array::from_fn(|i| zero + i as u16)
        };
        let mut arabic = rtl;
        for unit in text {
            if let Some(c) = char::from_u32((*unit).into()) {
                if c.is_ascii_digit() {
                    if self != Self::Contextual || arabic {
                        *unit = digits[*unit as usize - 48];
                    }
                } else if self == Self::Contextual {
                    match unicode_bidi::bidi_class(c) {
                        unicode_bidi::BidiClass::AL => arabic = true,
                        unicode_bidi::BidiClass::L | unicode_bidi::BidiClass::R => arabic = false,
                        _ => (),
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct TextCluster {
    pub range: Range<usize>,
    pub script: Script,
    pub bidi_level: u8,
    pub break_after: bool,
    pub whitespace: bool,
    pub hard_break: bool,
    pub tab: bool,
}
pub(crate) fn scalars(text: &[u16]) -> impl Iterator<Item = char> + '_ {
    char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
}
/// A grapheme is indivisible for font fallback and bidi reordering. Common
/// punctuation inherits the previous script, or the next one at a line start.
pub fn analyze_text(text: &[u16], rtl: bool) -> Vec<TextCluster> {
    let bidi = BidiInfo::new(text, Some(if rtl { Level::rtl() } else { Level::ltr() }));
    let mut breaks = LineSegmenter::new_auto(Default::default())
        .segment_utf16(text)
        .peekable();
    let mut clusters = Vec::new();
    let mut start = 0;
    let mut previous = Script::Common;
    for end in GraphemeClusterSegmenter::new().segment_utf16(text).skip(1) {
        let chars = &text[start..end];
        let first = chars[0];
        let hard_break = matches!(first, 10..=13 | 0x85 | 0x2028 | 0x2029);
        let script = scalars(chars)
            .map(|c| c.script())
            .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
            .unwrap_or(previous);
        while breaks.next_if(|&p| p < end).is_some() {}
        clusters.push(TextCluster {
            range: start..end,
            script,
            bidi_level: bidi.levels[start].number(),
            break_after: hard_break || breaks.peek() == Some(&end),
            whitespace: scalars(chars).all(char::is_whitespace),
            hard_break,
            tab: first == 9,
        });
        previous = if hard_break { Script::Common } else { script };
        start = end;
    }
    let mut next = Script::Common;
    for cluster in clusters.iter_mut().rev() {
        if cluster.hard_break {
            next = Script::Common;
        } else if cluster.script == Script::Common {
            cluster.script = next;
        } else {
            next = cluster.script;
        }
    }
    clusters
}

#[derive(Default, Clone, Debug, Hash, PartialEq, Eq)]
pub struct Typography(Vec<([u8; 4], u32)>);
impl Typography {
    pub fn add(&mut self, tag: [u8; 4], parameter: u32) {
        self.0.push((tag, parameter));
    }
    pub fn set_pair_kerning(&mut self, enabled: bool) {
        self.0.retain(|(tag, _)| tag != b"kern");
        self.add(*b"kern", u32::from(enabled));
    }
    pub fn pair_kerning(&self) -> bool {
        self.0
            .iter()
            .rev()
            .find(|(tag, _)| tag == b"kern")
            .is_none_or(|(_, value)| *value != 0)
    }
    pub fn features(&self) -> &[([u8; 4], u32)] {
        &self.0
    }
}

#[derive(Clone, Debug)]
pub struct RunOptions<'a> {
    pub locale: &'a str,
    pub script: Script,
    pub bidi_level: u8,
    pub em_size: f32,
    pub typography: &'a Typography,
    pub measuring_mode: MeasuringMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GlyphProperties {
    pub justification: justification::Class,
    pub cluster_start: bool,
    pub zero_width: bool,
    pub diacritic: bool,
}

#[derive(Clone, Debug)]
pub struct ShapedRun {
    pub run: GlyphRun,
    pub cluster_map: Rc<[u32]>,
    pub properties: Rc<[GlyphProperties]>,
}
impl ShapedRun {
    /// Validate every capacity before changing any caller-visible array.
    pub fn write_glyphs(
        &self,
        clusters: &mut [u16],
        ids: &mut [u16],
        properties: &mut [GlyphProperties],
    ) -> Result<usize> {
        let count = self.run.glyphs.len();
        if count > u16::MAX as usize
            || clusters.len() < self.cluster_map.len()
            || ids.len() < count
            || properties.len() < count
        {
            return Err(Error::INSUFFICIENT_BUFFER);
        }
        for (dst, &src) in clusters.iter_mut().zip(self.cluster_map.iter()) {
            *dst = src as u16;
        }
        for (dst, src) in ids.iter_mut().zip(&self.run.glyphs) {
            *dst = src.id;
        }
        properties[..count].copy_from_slice(&self.properties);
        Ok(count)
    }
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    face: u64,
    text: Box<[u16]>,
    script: Script,
    rtl: bool,
    vertical: bool,
    locale: Box<str>,
    features: Typography,
}
struct Design {
    glyphs: Vec<(u16, harfrust::GlyphPosition)>,
    clusters: Rc<[u32]>,
    properties: Rc<[GlyphProperties]>,
}
#[derive(Default)]
struct Cache {
    records: HashMap<Key, Rc<Design>>,
    units: usize,
}

/// Plans contain design units, so size, grid fitting and the device transform
/// are applied after lookup. The face identity includes the source revision.
#[derive(Default, Clone)]
pub struct TextAnalyzer(Rc<RefCell<Cache>>);
impl TextAnalyzer {
    pub fn shape(
        &self,
        face: &FontFace,
        text: &[u16],
        options: RunOptions<'_>,
    ) -> Result<ShapedRun> {
        self.shape_axis(face, text, options, false)
    }
    /// Upright vertical text uses OpenType vertical metrics and substitutions.
    /// Glyph offsets are still in DirectWrite advance/ascender coordinates.
    pub fn shape_vertical(
        &self,
        face: &FontFace,
        text: &[u16],
        options: RunOptions<'_>,
    ) -> Result<ShapedRun> {
        self.shape_axis(face, text, options, true)
    }
    pub(super) fn shape_axis(
        &self,
        face: &FontFace,
        text: &[u16],
        options: RunOptions<'_>,
        vertical: bool,
    ) -> Result<ShapedRun> {
        if !options.em_size.is_finite()
            || options.em_size <= 0.
            || text.len() > u32::MAX as usize
            || options.locale.is_empty()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let grid = options.measuring_mode.placement_scale()?;
        let key = Key {
            face: face.identity(),
            text: text.into(),
            script: options.script,
            rtl: options.bidi_level & 1 != 0,
            vertical,
            locale: options.locale.into(),
            features: options.typography.clone(),
        };
        let design = self.design(face, key)?;
        let scale = options.em_size / f32::from(face.metrics().units_per_em);
        let fit = |value: f32| grid.map_or(value, |pixels| (value * pixels).round() / pixels);
        let direction = if options.bidi_level & 1 != 0 { -1. } else { 1. };
        let glyphs = design
            .glyphs
            .iter()
            .map(|&(id, p)| Glyph {
                id,
                advance: fit(if vertical {
                    -(p.y_advance as f32)
                } else {
                    p.x_advance as f32
                } * scale),
                offset: if vertical {
                    GlyphOffset {
                        advance_offset: fit(-(p.y_offset as f32) * scale),
                        ascender_offset: fit(p.x_offset as f32 * scale),
                    }
                } else {
                    GlyphOffset {
                        advance_offset: fit(direction * p.x_offset as f32 * scale),
                        ascender_offset: fit(p.y_offset as f32 * scale),
                    }
                },
            })
            .collect();
        Ok(ShapedRun {
            run: GlyphRun {
                face: face.clone(),
                em_size: options.em_size,
                bidi_level: options.bidi_level,
                sideways: vertical,
                glyphs,
            },
            cluster_map: design.clusters.clone(),
            properties: design.properties.clone(),
        })
    }
    fn design(&self, face: &FontFace, key: Key) -> Result<Rc<Design>> {
        if let Some(hit) = self.0.borrow().records.get(&key) {
            return Ok(hit.clone());
        }
        let mut buffer = Buffer::new();
        #[cfg(test)]
        crate::directwrite::cost::note(|counts| counts.shapes += 1);
        let script = Self::script_properties(key.script);
        if script.cursive {
            buffer
                .set_flags(buffer.flags() | harfrust::BufferFlags::PRODUCE_SAFE_TO_INSERT_TATWEEL);
        }
        buffer.push_utf16(&key.text, 0);
        buffer.set_language(Language::new(key.locale.as_bytes()));
        buffer.set_script(harfrust::Script::from_iso15924_tag(Tag::from_be_bytes(
            key.script.as_iso15924_tag().to_be_bytes(),
        )));
        buffer.set_direction(if key.vertical {
            Direction::TopToBottom
        } else if key.rtl {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        });
        let features = key
            .features
            .0
            .iter()
            .map(|(tag, n)| Feature::new(Tag::new(tag), *n, ..))
            .collect::<Vec<_>>();
        let font = ShaperFont::new(face.shaper());
        harfrust::shape(&font, &mut buffer, ShapeOptions::new().features(&features))
            .map_err(|_| Error::FILE_FORMAT)?;
        let infos = buffer.glyph_infos();
        let positions = buffer.glyph_positions();
        let mut glyphs = Vec::with_capacity(infos.len());
        let mut properties: Vec<GlyphProperties> = Vec::with_capacity(infos.len());
        let mut clusters = vec![0; key.text.len()];
        let mut start = 0;
        let mut previous = None;
        for i in 0..infos.len() {
            let j = if key.rtl && !key.vertical {
                infos.len() - 1 - i
            } else {
                i
            };
            let (info, pos) = (infos[j], positions[j]);
            let cluster = info.cluster as usize;
            let cluster_start = previous.is_none() || start != cluster;
            if cluster_start {
                if cluster > key.text.len() || cluster < start {
                    return Err(Error::FILE_FORMAT);
                }
                if let Some(p) = previous {
                    // HarfRust marks a safe insertion *before* this cluster.
                    // DirectWrite attaches the opportunity to the trailing
                    // edge of the preceding cluster in logical order.
                    if info.safe_to_insert_tatweel() {
                        properties[i - 1].justification = justification::Class::Kashida;
                    }
                    clusters[start..cluster].fill(p);
                }
                previous = Some(i as u32);
                start = cluster;
            }
            let zero_width = if key.vertical {
                pos.y_advance == 0
            } else {
                pos.x_advance == 0
            };
            let justification = if !cluster_start || zero_width {
                justification::Class::None
            } else if key
                .text
                .get(cluster)
                .is_some_and(|&c| matches!(c, 0x20 | 0x1680 | 0x2000..=0x200a | 0x3000))
            {
                if script.cursive {
                    justification::Class::ArabicSpace
                } else {
                    justification::Class::Space
                }
            } else if script.discrete {
                justification::Class::Character
            } else {
                justification::Class::None
            };
            properties.push(GlyphProperties {
                justification,
                cluster_start,
                zero_width,
                diacritic: zero_width && !cluster_start,
            });
            glyphs.push((
                u16::try_from(info.glyph_id).map_err(|_| Error::FILE_FORMAT)?,
                pos,
            ));
        }
        if let Some(p) = previous {
            clusters[start..].fill(p);
        }
        let design = Rc::new(Design {
            glyphs,
            clusters: clusters.into(),
            properties: properties.into(),
        });
        let mut cache = self.0.borrow_mut();
        const BUDGET: usize = 128 * 1024;
        let cost =
            key.text.len() + key.locale.len() + key.features.0.len() * 4 + design.glyphs.len() + 8;
        if cost <= BUDGET {
            if cache.units + cost > BUDGET {
                cache.records.clear();
                cache.units = 0;
            }
            cache.units += cost;
            cache.records.insert(key, design.clone());
        }
        Ok(design)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use font_test_data::{NOTOSERIF_AUTOHINT_SHAPING, TOFU};
    #[test]
    fn utf16_surrogates_mixed_scripts_and_line_breaks_remain_atomic() {
        let mut text = "a\u{0301}🙂سلامไทย\r\n".encode_utf16().collect::<Vec<_>>();
        text.push(0xd800);
        let clusters = analyze_text(&text, false);
        assert_eq!(clusters[0].range, 0..2);
        assert_eq!(clusters[1].range, 2..4);
        assert_eq!(clusters[2].bidi_level, 1);
        assert_eq!(clusters[2].script, Script::Arabic);
        let crlf = clusters.iter().find(|c| c.hard_break).unwrap();
        assert_eq!(crlf.range.len(), 2);
        let face = FontFace::from_bytes(TOFU, 0).unwrap();
        let shape = TextAnalyzer::default()
            .shape(
                &face,
                &text,
                RunOptions {
                    em_size: 14.,
                    locale: "tr-TR",
                    script: Script::Latin,
                    bidi_level: 0,
                    typography: &Typography::default(),
                    measuring_mode: MeasuringMode::Natural,
                },
            )
            .unwrap();
        assert_eq!(shape.cluster_map[2], shape.cluster_map[3]);
        assert_eq!(
            shape.run.glyphs.last().unwrap().id,
            face.glyph_index(char::REPLACEMENT_CHARACTER)
        );
        let mut digits = "A12 س34".encode_utf16().collect::<Vec<_>>();
        NumberSubstitution::Contextual
            .apply(&mut digits, "ar-EG", false)
            .unwrap();
        assert_eq!(String::from_utf16(&digits).unwrap(), "A12 س٣٤");
    }
    #[test]
    fn ligature_maps_are_reversible_and_same_design_reuses_across_em_sizes() {
        let face = FontFace::from_bytes(NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
        let analyzer = TextAnalyzer::default();
        let text = "Hfi".encode_utf16().collect::<Vec<_>>();
        let shape = |size, mode, features| {
            analyzer
                .shape(
                    &face,
                    &text,
                    RunOptions {
                        locale: "en-US",
                        script: Script::Latin,
                        bidi_level: 0,
                        em_size: size,
                        typography: features,
                        measuring_mode: mode,
                    },
                )
                .unwrap()
        };
        let defaults = Typography::default();
        let natural = shape(15., MeasuringMode::Natural, &defaults);
        let twice = shape(30., MeasuringMode::Natural, &defaults);
        assert!(Rc::ptr_eq(&natural.cluster_map, &twice.cluster_map));
        assert_eq!(
            natural.run.glyphs[0].advance * 2.,
            twice.run.glyphs[0].advance
        );
        assert!(natural.run.glyphs[0].advance > 0.);
        let classic = shape(
            15.,
            MeasuringMode::GdiClassic {
                pixels_per_dip: 1.,
                transform: [1., 0., 0., 1.],
            },
            &defaults,
        );
        assert_eq!(classic.run.glyphs[0].advance.fract(), 0.);
        let mut no_ligatures = Typography::default();
        no_ligatures.add(*b"liga", 0);
        let split = shape(15., MeasuringMode::Natural, &no_ligatures);
        assert_eq!(&*split.cluster_map, &[0, 1, 2]);
        assert_eq!(&*natural.cluster_map, &[0, 1, 1]);
        let mut ids = [77; 3];
        let mut map = [88; 3];
        let mut props = [GlyphProperties::default(); 3];
        assert_eq!(
            natural.write_glyphs(&mut map, &mut ids[..1], &mut props),
            Err(Error::INSUFFICIENT_BUFFER)
        );
        assert_eq!(map, [88; 3]);
        assert_eq!(natural.write_glyphs(&mut map, &mut ids, &mut props), Ok(2));
        assert_eq!(ids[0], face.glyph_index('H'));
        assert_eq!(ids[2], 77);
    }
}

#[test]
fn upright_shaping_separates_vertical_advances_from_horizontal_plans() {
    let face = FontFace::from_bytes(font_test_data::NOTO_SANS_JP_CFF, 0).unwrap();
    let analyzer = TextAnalyzer::default();
    let text: Vec<_> = "日。".encode_utf16().collect();
    let typography = Typography::default();
    let options = || RunOptions {
        locale: "ja",
        script: Script::Han,
        bidi_level: 0,
        em_size: 20.,
        typography: &typography,
        measuring_mode: MeasuringMode::Natural,
    };
    let normal = analyzer.shape(&face, &text, options()).unwrap();
    let upright = analyzer.shape_vertical(&face, &text, options()).unwrap();
    assert_eq!(&*normal.cluster_map, &*upright.cluster_map);
    assert!(upright.run.sideways && !normal.run.sideways);
    assert!(upright.run.glyphs.iter().all(|g| g.advance > 0.));
    assert_eq!(analyzer.0.borrow().records.len(), 2);
    assert!(upright.run.analyze([0.; 2], Default::default()).is_ok());
}

#[test]
fn language_specific_glyphs_and_axes_partition_design_plans_before_grid_fitting() {
    // Glyph order, advances and clusters are from the fixture's cmap, GSUB and hmtx,
    // cross-checked with HarfBuzz on the same bytes.
    let face = FontFace::from_bytes(
        include_bytes!("../../tests/support/fonts/probe.ttf").as_slice(),
        0,
    )
    .unwrap();
    let analyzer = TextAnalyzer::default();
    let defaults = Typography::default();
    let shape = |face: &FontFace, s: &str, locale, script, measuring_mode| {
        analyzer
            .shape(
                face,
                &s.encode_utf16().collect::<Vec<_>>(),
                RunOptions {
                    locale,
                    script,
                    measuring_mode,
                    em_size: 16.,
                    typography: &defaults,
                    bidi_level: 0,
                },
            )
            .unwrap()
    };
    let en = shape(&face, "i", "en", Script::Latin, MeasuringMode::Natural);
    let tr = shape(&face, "i", "tr", Script::Latin, MeasuringMode::Natural);
    assert_eq!((en.run.glyphs[0].id, tr.run.glyphs[0].id), (4, 22));
    assert!((en.run.glyphs[0].advance - 8.08).abs() <= 1. / 64.);
    assert!((tr.run.glyphs[0].advance - 8.368).abs() <= 1. / 64.);
    let gdi = shape(
        &face,
        "i",
        "tr",
        Script::Latin,
        MeasuringMode::GdiClassic {
            pixels_per_dip: 1.,
            transform: [1., 0., 0., 1.],
        },
    );
    assert_eq!(gdi.run.glyphs[0].advance, 8.);
    assert!(Rc::ptr_eq(&tr.cluster_map, &gdi.cluster_map));
    assert_eq!(analyzer.0.borrow().records.len(), 2);

    let regular = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let bold = regular.with_axes(&[(*b"wght", 800.)]).unwrap();
    let mut advances = [0.; 2];
    for (index, current) in [&regular, &bold].into_iter().enumerate() {
        let a = shape(current, "A", "en", Script::Latin, MeasuringMode::Natural);
        let b = shape(current, "A", "en", Script::Latin, MeasuringMode::Natural);
        assert!(Rc::ptr_eq(&a.cluster_map, &b.cluster_map));
        assert_eq!(a.run.glyphs[0].id, current.glyph_index('A'));
        assert_ne!(a.run.glyphs[0].id, 0);
        advances[index] = a.run.glyphs[0].advance;
    }
    assert_ne!(advances[0], advances[1]);
    assert_eq!(analyzer.0.borrow().records.len(), 4);

    let indic = shape(
        &face,
        "कि",
        "hi",
        Script::Devanagari,
        MeasuringMode::Natural,
    );
    assert_eq!(&*indic.cluster_map, &[0, 0]);
    assert_eq!(indic.run.glyphs.len(), 2);
    for (g, (id, advance)) in indic.run.glyphs.iter().zip([(6, 8.112), (5, 8.096)]) {
        assert_eq!(g.id, id);
        assert!((g.advance - advance).abs() <= 1. / 64.);
    }
    let emoji = shape(&face, "👩‍💻❤️", "en", Script::Common, MeasuringMode::Natural);
    assert_eq!(&*emoji.cluster_map, &[0, 0, 0, 0, 0, 1, 1]);
    assert_eq!(emoji.run.glyphs.len(), 2);
    for (g, (id, advance)) in emoji.run.glyphs.iter().zip([(23, 8.384), (24, 8.4)]) {
        assert_eq!(g.id, id);
        assert!((g.advance - advance).abs() <= 1. / 64.);
    }
    let text = "ภาษาไทยภาษาไทย".encode_utf16().collect::<Vec<_>>();
    let breaks = analyze_text(&text, false)
        .into_iter()
        .filter(|c| c.break_after)
        .map(|c| c.range.end)
        .collect::<Vec<_>>();
    assert_eq!(breaks, [4, 7, 11, 14]);
}
