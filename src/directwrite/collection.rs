//! A process publishes immutable manifest snapshots. Input order is the
//! system order. Paths have already been canonicalized by Ring3's file broker.
use super::{Error, FontAxisValue, FontFace, FontFile, Result};
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Debug, Default)]
pub struct LocalizedStrings(Rc<[(String, String)]>);
impl LocalizedStrings {
    pub fn new(values: Vec<(String, String)>) -> Result<Self> {
        if values.is_empty()
            || values
                .iter()
                .any(|(lang, s)| lang.contains('\0') || s.is_empty() || s.contains('\0'))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(values.into()))
    }
    pub fn entries(&self) -> &[(String, String)] {
        &self.0
    }
    pub fn find_locale(&self, locale: &str) -> Option<usize> {
        self.0
            .iter()
            .position(|(name, _)| locale.eq_ignore_ascii_case(name))
    }
    pub fn string(&self, index: usize, locale: bool) -> Result<&str> {
        let (lang, name) = self.0.get(index).ok_or(Error::INVALID_ARGUMENT)?;
        Ok(if locale { lang } else { name })
    }
    pub fn length(&self, index: usize, locale: bool) -> Result<usize> {
        Ok(self.string(index, locale)?.encode_utf16().count())
    }
    pub fn write(&self, index: usize, locale: bool, out: &mut [u16]) -> Result<()> {
        let text = self.string(index, locale)?;
        if self.length(index, locale)? >= out.len() {
            return Err(Error::INSUFFICIENT_BUFFER);
        }
        for (dst, src) in out.iter_mut().zip(text.encode_utf16().chain([0])) {
            *dst = src;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontStyle {
    #[default]
    Normal,
    Oblique,
    Italic,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontAttributes {
    pub weight: u16,
    pub stretch: u8,
    pub style: FontStyle,
}
impl Default for FontAttributes {
    fn default() -> Self {
        Self {
            weight: 400,
            stretch: 5,
            style: FontStyle::Normal,
        }
    }
}
impl FontAttributes {
    const WIDTHS: [f32; 9] = [50., 62.5, 75., 87.5, 100., 112.5, 125., 150., 200.];
    pub(super) fn width(self) -> f32 {
        Self::WIDTHS[self.stretch.clamp(1, 9) as usize - 1]
    }
    pub fn with_axes(mut self, axes: impl IntoIterator<Item = FontAxisValue>) -> Self {
        let mut italic = self.style == FontStyle::Italic;
        let mut slanted = self.style == FontStyle::Oblique;
        for (tag, value) in axes {
            match &tag {
                b"wght" => self.weight = value.round().clamp(1., 999.) as u16,
                b"wdth" => {
                    self.stretch = 1 + Self::WIDTHS
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            (**a - value).abs().total_cmp(&(**b - value).abs())
                        })
                        .unwrap()
                        .0 as u8
                }
                b"ital" => italic = value >= 0.5,
                b"slnt" => slanted = value != 0.,
                _ => {}
            }
        }
        self.style = if italic {
            FontStyle::Italic
        } else if slanted {
            FontStyle::Oblique
        } else {
            FontStyle::Normal
        };
        self
    }
    pub fn derived_axes(
        self,
        explicit: &[FontAxisValue],
        em_size: f32,
    ) -> Result<Vec<FontAxisValue>> {
        if !em_size.is_finite()
            || em_size < 0.
            || !(1..=999).contains(&self.weight)
            || !(1..=9).contains(&self.stretch)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let values = [
            (*b"wght", f32::from(self.weight)),
            (*b"wdth", self.width()),
            (
                *b"slnt",
                if self.style == FontStyle::Normal {
                    0.
                } else {
                    -12.
                },
            ),
            (
                *b"ital",
                if self.style == FontStyle::Italic {
                    1.
                } else {
                    0.
                },
            ),
            (*b"opsz", em_size * 0.75),
        ];
        Ok(values
            .into_iter()
            .filter(|(tag, _)| {
                (*tag != *b"opsz" || em_size != 0.) && !explicit.iter().any(|(key, _)| key == tag)
            })
            .collect())
    }
    pub(super) fn distance(self, other: Self) -> (u8, u8, u16) {
        let style = if self.style == other.style {
            0
        } else if self.style == FontStyle::Normal || other.style == FontStyle::Normal {
            2
        } else {
            1
        };
        (
            self.stretch.abs_diff(other.stretch),
            style,
            self.weight.abs_diff(other.weight),
        )
    }
}

#[derive(Clone, Debug)]
pub struct Font {
    pub family_names: LocalizedStrings,
    pub attributes: FontAttributes,
    pub face: FontFace,
    pub path: Option<String>,
    /// Per-locale priority. Lower ranks are tried first.
    pub fallback: Vec<(String, u32)>,
}
impl Font {
    pub fn new(family: &str, face: FontFace) -> Result<Self> {
        Ok(Self {
            family_names: LocalizedStrings::new(vec![("en-US".into(), family.into())])?,
            attributes: Default::default(),
            face,
            path: None,
            fallback: Vec::new(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FamilyModel {
    Typographic,
    #[default]
    WeightStretchStyle,
}

#[derive(Clone, Debug)]
pub struct FontFamily {
    rows: Vec<usize>,
    names: LocalizedStrings,
    fonts: Vec<Font>,
}
impl FontFamily {
    pub fn names(&self) -> &LocalizedStrings {
        &self.names
    }
    pub fn fonts(&self) -> &[Font] {
        &self.fonts
    }
    pub fn matching_fonts(&self, attributes: FontAttributes) -> Vec<&Font> {
        self.matching_order(attributes)
            .into_iter()
            .map(|index| &self.fonts[index])
            .collect()
    }
    pub(crate) fn matching_order(&self, attributes: FontAttributes) -> Vec<usize> {
        // The immutable snapshot owns every font, including its loader key.
        // Break ties in manifest order without stable sort's scratch space.
        let mut order: Vec<_> = (0..self.fonts.len()).collect();
        order.sort_unstable_by_key(|&i| (attributes.distance(self.fonts[i].attributes), i));
        order
    }
    pub fn first_match(&self, attributes: FontAttributes) -> &Font {
        self.fonts
            .iter()
            .min_by_key(|f| attributes.distance(f.attributes))
            .expect("families are nonempty")
    }
}

#[derive(Debug, Default)]
struct Snapshot {
    model: FamilyModel,
    alternate: std::cell::OnceCell<Result<FontCollection>>,
    families: Vec<FontFamily>,
    by_face: HashMap<u64, (usize, usize)>,
    by_name: HashMap<String, usize>,
    paths: HashMap<String, FontFace>,
    system: Vec<FontFace>,
    order: Vec<(usize, usize)>,
    set: std::cell::OnceCell<super::FontSet>,
    fallback: HashMap<String, Vec<(u32, FontFace)>>,
}

#[derive(Clone, Debug, Default)]
pub struct FontCollection(
    Rc<Snapshot>,
    pub(super) Option<Rc<super::factory::Generation>>,
);
impl FontCollection {
    pub fn new(records: Vec<Font>) -> Result<Self> {
        Self::build(records, FamilyModel::WeightStretchStyle)
    }
    pub(super) fn build(records: Vec<Font>, model: FamilyModel) -> Result<Self> {
        let mut s = Snapshot {
            model,
            ..Default::default()
        };
        for font in records {
            let attrs = font.attributes;
            if !(1..=999).contains(&attrs.weight) || !(1..=9).contains(&attrs.stretch) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let names = font.family_names.entries();
            if names.is_empty() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let family = s
                .by_name
                .get(&names[0].1.to_lowercase())
                .copied()
                .unwrap_or_else(|| {
                    s.families.push(FontFamily {
                        rows: Vec::new(),
                        names: font.family_names.clone(),
                        fonts: Vec::new(),
                    });
                    s.families.len() - 1
                });
            for (_, name) in names {
                s.by_name.entry(name.to_lowercase()).or_insert(family);
            }
            if let Some(path) = &font.path {
                s.paths
                    .entry(path.clone())
                    .or_insert_with(|| font.face.clone());
            }
            for (locale, rank) in &font.fallback {
                s.fallback
                    .entry(locale.to_ascii_lowercase())
                    .or_default()
                    .push((*rank, font.face.clone()));
            }
            s.by_face
                .entry(font.face.identity())
                .or_insert((family, s.families[family].fonts.len()));
            s.families[family].rows.push(s.order.len());
            s.order.push((family, s.families[family].fonts.len()));
            s.system.push(font.face.clone());
            s.families[family].fonts.push(font);
        }
        for list in s.fallback.values_mut() {
            list.sort_by_key(|&(rank, _)| rank);
        }
        Ok(Self(Rc::new(s), None))
    }
    pub fn font_set(&self) -> super::FontSet {
        let mut set = self
            .0
            .set
            .get_or_init(|| {
                super::FontSet::from_fonts(
                    self.0
                        .order
                        .iter()
                        .map(|&(i, j)| self.0.families[i].fonts[j].clone()),
                )
            })
            .clone();
        set.1 = self.1.clone();
        set
    }
    pub fn model(&self) -> FamilyModel {
        self.0.model
    }
    pub fn regroup(&self, model: FamilyModel) -> Result<Self> {
        if model == self.model() {
            return Ok(self.clone());
        }
        let mut collection = self
            .0
            .alternate
            .get_or_init(|| self.font_set().collection_model(model))
            .clone()?;
        collection.1 = self.1.clone();
        Ok(collection)
    }
    pub fn family_set(&self, index: usize) -> Result<super::FontSet> {
        let family = self.0.families.get(index).ok_or(Error::INVALID_ARGUMENT)?;
        self.font_set().select(&family.rows)
    }
    pub(super) fn from_set(
        set: super::FontSet,
        records: Vec<Font>,
        model: FamilyModel,
    ) -> Result<Self> {
        let collection = Self::build(records, model)?;
        let _ = collection.0.set.set(set);
        Ok(collection)
    }
    pub(crate) fn generation(&self) -> Option<&super::factory::Generation> {
        self.1.as_deref()
    }
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::downgrade(&self.0) as std::rc::Weak<dyn std::any::Any>
    }
    pub(crate) fn font_at(&self, index: usize) -> Option<(usize, &Font)> {
        let &(i, j) = self.0.order.get(index)?;
        Some((i, &self.0.families[i].fonts[j]))
    }
    pub(crate) fn font_for_face(&self, face: &FontFace) -> Option<(usize, &Font)> {
        let &(i, j) = self.0.by_face.get(&face.identity())?;
        Some((i, &self.0.families[i].fonts[j]))
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn families(&self) -> &[FontFamily] {
        &self.0.families
    }
    pub fn find_family_name(&self, name: &str) -> Option<usize> {
        #[cfg(test)]
        crate::directwrite::cost::note(|counts| counts.names += 1);
        // Short ASCII names dominate the repeated MapCharacters path. Keep
        // their folded key on the stack without changing Unicode case folding.
        let mut folded = [0; 128];
        if name.len() <= folded.len() && name.is_ascii() {
            let key = &mut folded[..name.len()];
            key.copy_from_slice(name.as_bytes());
            key.make_ascii_lowercase();
            return self
                .0
                .by_name
                .get(std::str::from_utf8(key).unwrap())
                .copied();
        }
        self.0.by_name.get(&name.to_lowercase()).copied()
    }
    pub fn font_file(&self, canonical_path: &str) -> Result<&FontFile> {
        self.0
            .paths
            .get(canonical_path)
            .map(FontFace::file)
            .ok_or(Error::FILE_NOT_FOUND)
    }
    pub(super) fn remote(
        &self,
        name: &str,
        attrs: FontAttributes,
    ) -> Option<Rc<dyn super::RemoteFace>> {
        let set = self.0.set.get()?;
        let family = &self.0.families[self.find_family_name(name)?];
        let (index, _) = family
            .fonts
            .iter()
            .enumerate()
            .min_by_key(|(_, f)| attrs.distance(f.attributes))?;
        set.remote(family.rows[index]).cloned()
    }
    pub fn face(&self, name: &str, attrs: FontAttributes) -> Result<FontFace> {
        let id = self.find_family_name(name).ok_or(Error::NO_FONT)?;
        Ok(self.0.families[id].first_match(attrs).face.clone())
    }
    pub(crate) fn fallback(&self, locale: &str) -> impl Iterator<Item = &FontFace> {
        let locale = locale.to_ascii_lowercase();
        let primary = locale.split(['-', '_']).next().unwrap_or("");
        let first = self.0.fallback.get(&locale);
        let second = (primary != locale)
            .then(|| self.0.fallback.get(primary))
            .flatten();
        first
            .into_iter()
            .chain(second)
            .flatten()
            .map(|(_, face)| face)
            .chain(self.0.system.iter())
    }
}
