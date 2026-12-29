//! Font sets preserve insertion order, property overrides and physical source
//! identity. Subsets share the rows, including lazily materialized name records.
use super::*;
mod ranges;
pub use ranges::FontAxisRange;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

#[derive(Debug, Clone)]
pub struct FontProperty {
    pub id: u32,
    pub value: String,
    pub locale: String,
}
const PROPERTIES: usize = 13;

/// Installation provenance supplied by the host's font manifest. A path alone
/// doesn't tell us whether the font is installed per-user or per-machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FontSource {
    #[default]
    Unknown,
    PerMachine(String),
    PerUser(String),
    AppPackage(String),
    RemoteProvider(String),
}
impl FontSource {
    pub fn kind(&self) -> u32 {
        match self {
            Self::Unknown => 0,
            Self::PerMachine(_) => 1,
            Self::PerUser(_) => 2,
            Self::AppPackage(_) => 3,
            Self::RemoteProvider(_) => 4,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Self::Unknown => "",
            Self::PerMachine(name)
            | Self::PerUser(name)
            | Self::AppPackage(name)
            | Self::RemoteProvider(name) => name,
        }
    }
}

#[derive(Clone, Debug)]
struct Row {
    ranges: OnceCell<Result<Rc<[FontAxisRange]>>>,
    font: Font,
    source: FontSource,
    remote: Option<Rc<dyn RemoteFace>>,
    props: [OnceCell<Result<Option<LocalizedStrings>>>; PROPERTIES],
}

fn slot(id: u32) -> Result<usize> {
    id.checked_sub(1)
        .filter(|i| (*i as usize) < PROPERTIES)
        .map(|i| i as usize)
        .ok_or(Error::INVALID_ARGUMENT)
}

impl Row {
    fn new(font: Font) -> Self {
        Self {
            font,
            source: FontSource::Unknown,
            remote: None,
            ranges: Default::default(),
            props: Default::default(),
        }
    }
    fn property(&self, id: u32) -> Result<Option<LocalizedStrings>> {
        self.props[slot(id)?]
            .get_or_init(|| {
                let f = &self.font;
                let a = f.attributes;
                match id {
                    1 => Ok(Some(f.family_names.clone())),
                    2 => Ok(f
                        .informational_strings(13)?
                        .or_else(|| Some(f.family_names.clone()))),
                    3 => match f.face_names() {
                        Err(Error::NO_FONT) => Ok(None),
                        v => v.map(Some),
                    },
                    4..=8 => f.informational_strings([16, 11, 17, 20, 21][id as usize - 4]),
                    9 => Ok(None),
                    10..=12 => {
                        let value =
                            [a.weight, u16::from(a.stretch), a.style as u16][id as usize - 10];
                        LocalizedStrings::new(vec![(String::new(), value.to_string())]).map(Some)
                    }
                    13 => f.informational_strings(14),
                    _ => unreachable!(),
                }
            })
            .clone()
    }
    fn with_properties(face: FontFace, properties: Vec<FontProperty>) -> Result<Self> {
        let mut grouped: BTreeMap<u32, Vec<_>> = Default::default();
        for p in properties {
            slot(p.id)?;
            grouped.entry(p.id).or_default().push((p.locale, p.value));
        }
        let font = match face.font() {
            Err(Error::NO_FONT) => {
                let family = grouped
                    .get(&1)
                    .or_else(|| grouped.get(&2))
                    .ok_or(Error::NO_FONT)?;
                Font {
                    family_names: LocalizedStrings::new(family.clone())?,
                    attributes: face.attributes(),
                    face,
                    path: None,
                    fallback: Vec::new(),
                }
            }
            other => other?,
        };
        let mut row = Self::new(font);
        for (id, entries) in grouped {
            let values = LocalizedStrings::new(entries)?;
            let value = values.string(0, false)?;
            let invalid = || Error::INVALID_ARGUMENT;
            match id {
                1 => row.font.family_names = values.clone(),
                10 => {
                    row.font.attributes.weight = value
                        .parse()
                        .ok()
                        .filter(|v| (1..=999).contains(v))
                        .ok_or_else(invalid)?
                }
                11 => {
                    row.font.attributes.stretch = value
                        .parse()
                        .ok()
                        .filter(|v| (1..=9).contains(v))
                        .ok_or_else(invalid)?
                }
                12 => {
                    row.font.attributes.style = match value {
                        "0" => FontStyle::Normal,
                        "1" => FontStyle::Oblique,
                        "2" => FontStyle::Italic,
                        _ => return Err(invalid()),
                    }
                }
                _ => {}
            }
            let _ = row.props[slot(id)?].set(Ok(Some(values)));
        }
        Ok(row)
    }
}

#[derive(Default)]
pub struct FontSetBuilder(Vec<Rc<Row>>);
impl FontSetBuilder {
    pub fn add_manifest_font(&mut self, font: Font, source: FontSource) -> Result<()> {
        if source.name().contains('\0') {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut row = Row::new(font);
        row.source = source;
        self.0.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        self.0.push(Rc::new(row));
        Ok(())
    }
    pub(crate) fn add_remote(
        &mut self,
        reference: Rc<dyn RemoteFace>,
        fallback: FontFace,
        properties: Vec<FontProperty>,
    ) -> Result<()> {
        let family = properties
            .iter()
            .find(|p| p.id == 1)
            .or_else(|| properties.iter().find(|p| p.id == 2))
            .ok_or(Error::REMOTE_FONT)?;
        let names = LocalizedStrings::new(
            properties
                .iter()
                .filter(|p| p.id == family.id)
                .map(|p| (p.locale.clone(), p.value.clone()))
                .collect(),
        )?;
        let mut row = Row::with_properties(fallback, properties)?;
        row.font.family_names = names;
        row.remote = Some(reference);
        self.0.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        self.0.push(Rc::new(row));
        Ok(())
    }
    pub fn add_face(&mut self, face: FontFace, properties: Vec<FontProperty>) -> Result<()> {
        self.add_font(face, properties, Vec::new())
    }
    pub fn add_font(
        &mut self,
        face: FontFace,
        properties: Vec<FontProperty>,
        ranges: Vec<FontAxisRange>,
    ) -> Result<()> {
        for range in &ranges {
            range.validate()?;
        }
        let row = Row::with_properties(face, properties)?;
        if !ranges.is_empty() {
            let _ = row.ranges.set(Ok(ranges.into()));
        }
        self.0.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        self.0.push(Rc::new(row));
        Ok(())
    }
    pub fn add_set(&mut self, set: &FontSet) -> Result<()> {
        self.0
            .try_reserve(set.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.0.extend_from_slice(&set.0.rows);
        Ok(())
    }
    pub fn add_file(&mut self, file: &FontFile) -> Result<()> {
        let count = file.face_count()?;
        let mut pending = Vec::new();
        pending
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for i in 0..count {
            pending.push(Rc::new(Row::new(file.face(i)?.font()?)));
        }
        self.0
            .try_reserve(pending.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.0.append(&mut pending);
        Ok(())
    }
    pub fn snapshot(&self) -> Result<FontSet> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(self.0.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        rows.extend_from_slice(&self.0);
        Ok(FontSet::new(rows))
    }
}

type Index = HashMap<String, Vec<usize>>;
#[derive(Debug)]
struct Set {
    rows: Vec<Rc<Row>>,
    faces: OnceCell<HashMap<u64, usize>>,
    indexes: [OnceCell<Result<Index>>; PROPERTIES],
}

#[derive(Clone, Debug)]
pub struct FontSet(Rc<Set>, pub(super) Option<Rc<super::factory::Generation>>);
impl FontSet {
    pub(super) fn from_fonts(fonts: impl Iterator<Item = Font>) -> Self {
        Self::new(fonts.map(|f| Rc::new(Row::new(f))).collect())
    }
    fn new(rows: Vec<Rc<Row>>) -> Self {
        Self(
            Rc::new(Set {
                rows,
                faces: Default::default(),
                indexes: Default::default(),
            }),
            None,
        )
    }
    pub(crate) fn generation(&self) -> Option<&super::factory::Generation> {
        self.1.as_deref()
    }
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::downgrade(&self.0) as std::rc::Weak<dyn std::any::Any>
    }
    pub fn len(&self) -> usize {
        self.0.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.rows.is_empty()
    }
    pub(crate) fn remote(&self, index: usize) -> Option<&Rc<dyn RemoteFace>> {
        self.0.rows.get(index)?.remote.as_ref()
    }
    pub(crate) fn face(&self, index: usize) -> Result<FontFace> {
        match self.remote(index) {
            Some(remote) => remote.face(),
            None => Ok(self.font(index)?.face.clone()),
        }
    }
    pub fn font(&self, index: usize) -> Result<&Font> {
        self.0
            .rows
            .get(index)
            .map(|r| &r.font)
            .ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn source(&self, index: usize) -> Result<&FontSource> {
        self.0
            .rows
            .get(index)
            .map(|r| &r.source)
            .ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn find(&self, face: &FontFace) -> Option<usize> {
        self.0
            .faces
            .get_or_init(|| {
                let mut entries = HashMap::new();
                for (i, row) in self.0.rows.iter().enumerate() {
                    if row.remote.is_some() {
                        continue;
                    }
                    entries.entry(row.font.face.identity()).or_insert(i);
                }
                entries
            })
            .get(&face.identity())
            .copied()
    }
    pub fn property(&self, index: usize, id: u32) -> Result<Option<LocalizedStrings>> {
        self.0
            .rows
            .get(index)
            .ok_or(Error::INVALID_ARGUMENT)?
            .property(id)
    }
    pub fn values(&self, id: u32, preferred: Option<&str>) -> Result<Vec<(String, String)>> {
        slot(id)?;
        let mut values = Vec::new();
        let mut seen = HashSet::new();
        for row in &self.0.rows {
            let Some(strings) = row.property(id)? else {
                continue;
            };
            let entries = if let Some(locales) = preferred {
                let n = locales
                    .split(';')
                    .find_map(|locale| strings.find_locale(locale.trim()))
                    .unwrap_or(0);
                &strings.entries()[n..=n]
            } else {
                strings.entries()
            };
            for entry in entries {
                if seen.insert(entry.1.to_lowercase()) {
                    values.push(entry.clone())
                }
            }
        }
        Ok(values)
    }
    fn lookup(&self, id: u32, value: &str) -> Result<&[usize]> {
        let index = self.0.indexes[slot(id)?]
            .get_or_init(|| {
                let mut map = Index::new();
                for (i, row) in self.0.rows.iter().enumerate() {
                    let Some(strings) = row.property(id)? else {
                        continue;
                    };
                    for (_, value) in strings.entries() {
                        let list = map.entry(value.to_lowercase()).or_default();
                        if list.last() != Some(&i) {
                            list.push(i)
                        }
                    }
                }
                Ok(map)
            })
            .as_ref()
            .map_err(|e| *e)?;
        Ok(index.get(&value.to_lowercase()).map_or(&[], Vec::as_slice))
    }
    pub fn occurrences(&self, p: &FontProperty) -> Result<usize> {
        Ok(self.lookup(p.id, &p.value)?.len())
    }
    pub fn matching(&self, name: &str, attrs: FontAttributes) -> Result<Self> {
        let mut indices = self.lookup(1, name)?.to_vec();
        indices.sort_unstable_by_key(|&i| (attrs.distance(self.0.rows[i].font.attributes), i));
        Ok(Self::new(
            indices
                .into_iter()
                .map(|i| self.0.rows[i].clone())
                .collect(),
        ))
    }
    pub fn property_indices(&self, props: &[FontProperty], any: bool) -> Result<Vec<usize>> {
        let Some((first, rest)) = props.split_first() else {
            return Ok((0..self.len()).collect());
        };
        if any {
            let mut selected = vec![false; self.len()];
            for p in props {
                for &i in self.lookup(p.id, &p.value)? {
                    selected[i] = true;
                }
            }
            return Ok(selected
                .into_iter()
                .enumerate()
                .filter_map(|(i, yes)| yes.then_some(i))
                .collect());
        }
        let mut indices = self.lookup(first.id, &first.value)?.to_vec();
        for p in rest {
            let list = self.lookup(p.id, &p.value)?;
            indices.retain(|id| list.binary_search(id).is_ok());
        }
        Ok(indices)
    }
    pub fn filtered(&self, props: &[FontProperty]) -> Result<Self> {
        if props.is_empty() {
            return Ok(self.clone());
        }
        self.select(&self.property_indices(props, false)?)
    }
    pub fn select(&self, indices: &[usize]) -> Result<Self> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(indices.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for &i in indices {
            rows.push(self.0.rows.get(i).ok_or(Error::INVALID_ARGUMENT)?.clone());
        }
        Ok(Self::new(rows))
    }
    pub fn collection(&self) -> Result<FontCollection> {
        self.collection_model(FamilyModel::WeightStretchStyle)
    }
    pub fn collection_model(&self, model: FamilyModel) -> Result<FontCollection> {
        let mut records = Vec::new();
        records
            .try_reserve_exact(self.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for row in &self.0.rows {
            let mut font = row.font.clone();
            if model == FamilyModel::Typographic
                && (row.remote.is_none() || row.props[1].get().is_some())
                && let Some(names) = row.property(2)?
            {
                font.family_names = names;
            }
            records.push(font);
        }
        FontCollection::from_set(Self(self.0.clone(), None), records, model)
    }
}

#[test]
fn immutable_sets_keep_override_names_and_order_across_snapshot_and_filtering() {
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let mut builder = FontSetBuilder::default();
    let prop = |id, value: &str| FontProperty {
        id,
        value: value.into(),
        locale: "en-US".into(),
    };
    builder
        .add_face(face.clone(), vec![prop(1, "Shared"), prop(10, "600")])
        .unwrap();
    let first = builder.snapshot().unwrap();
    builder
        .add_face(face.clone(), vec![prop(1, "SHARED"), prop(10, "400")])
        .unwrap();
    let all = builder.snapshot().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(all.find(&face), Some(0));
    assert_eq!(all.values(1, None).unwrap().len(), 1);
    assert_eq!(
        all.matching("shared", Default::default())
            .unwrap()
            .font(0)
            .unwrap()
            .attributes
            .weight,
        400
    );
    let selected = all.filtered(&[prop(1, "shared"), prop(10, "600")]).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected.font(0).unwrap().attributes.weight, 600);
    let collection = all.collection().unwrap();
    assert_eq!(collection.find_family_name("Shared"), Some(0));
    assert_eq!(
        collection
            .font_set()
            .property(1, 1)
            .unwrap()
            .unwrap()
            .string(0, false)
            .unwrap(),
        "SHARED"
    );
}

#[test]
fn typographic_families_share_physical_rows_with_weight_stretch_style_collections() {
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let mut builder = FontSetBuilder::default();
    let prop = |id, value: &str| FontProperty {
        id,
        value: value.into(),
        locale: "en".into(),
    };
    for (family, typo) in [("Regular", "Alpha"), ("Other", "Beta"), ("Narrow", "Alpha")] {
        builder
            .add_face(face.clone(), vec![prop(1, family), prop(2, typo)])
            .unwrap();
    }
    let set = builder.snapshot().unwrap();
    let by_width = set.collection().unwrap();
    let by_design = by_width.regroup(FamilyModel::Typographic).unwrap();
    assert!(by_design.same_object(&by_width.regroup(FamilyModel::Typographic).unwrap()));
    assert_eq!(by_width.families().len(), 3);
    assert_eq!(by_design.families().len(), 2);
    let family = by_design
        .family_set(by_design.find_family_name("alpha").unwrap())
        .unwrap();
    assert_eq!(family.len(), 2);
    assert_eq!(
        family
            .property(1, 1)
            .unwrap()
            .unwrap()
            .string(0, false)
            .unwrap(),
        "Narrow"
    );
    assert_eq!(by_width.find_family_name("alpha"), None);
}
