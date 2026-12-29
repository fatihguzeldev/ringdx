mod kerning;
mod metrics;
mod resource;
mod vertical;
use super::{Error, OutlineGlyphFormat, Result};
pub use metrics::{DesignMetrics, ExtendedMetrics, MetricGrid};
use read_fonts::{FileRef, TableProvider, model::Blob, types::Tag};
pub use resource::FontResource;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    metrics::Metrics,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct FontFile(Rc<File>);

#[derive(Default)]
pub(crate) struct WeakFontFile(Weak<File>);
impl WeakFontFile {
    pub(crate) fn get(&self) -> Option<FontFile> {
        self.0.upgrade().map(FontFile)
    }
}

pub type FontAxisValue = ([u8; 4], f32);
type InstanceKey = (u32, u32, Vec<u32>);

struct File {
    bytes: Blob,
    revision: u64,
    source: Source,
    faces: RefCell<HashMap<u32, Weak<Face>>>,
    instances: RefCell<HashMap<InstanceKey, Weak<Face>>>,
}

enum Source {
    Snapshot([u8; 8]),
    Custom(Rc<dyn super::FileLoader>, Vec<u8>),
}

impl FontFile {
    pub fn new(bytes: impl Into<Blob>, revision: u64) -> Self {
        Self(Rc::new(File {
            bytes: bytes.into(),
            revision,
            source: Source::Snapshot(next_id().to_le_bytes()),
            faces: Default::default(),
            instances: Default::default(),
        }))
    }

    pub(crate) fn with_loader(&self, loader: Rc<dyn super::FileLoader>, key: Vec<u8>) -> Self {
        Self::custom(self.0.bytes.clone(), self.revision(), loader, key)
    }

    pub(crate) fn downgrade(&self) -> WeakFontFile {
        WeakFontFile(Rc::downgrade(&self.0))
    }

    pub(crate) fn custom(
        bytes: impl Into<Blob>,
        revision: u64,
        loader: Rc<dyn super::FileLoader>,
        key: Vec<u8>,
    ) -> Self {
        Self(Rc::new(File {
            bytes: bytes.into(),
            revision,
            source: Source::Custom(loader, key),
            faces: Default::default(),
            instances: Default::default(),
        }))
    }
    pub fn reference_key(&self) -> &[u8] {
        match &self.0.source {
            Source::Snapshot(key) => key,
            Source::Custom(_, key) => key,
        }
    }
    pub fn loader(&self) -> Option<&Rc<dyn super::FileLoader>> {
        match &self.0.source {
            Source::Snapshot(_) => None,
            Source::Custom(loader, _) => Some(loader),
        }
    }
    pub(super) fn resource_key(&self, index: u32) -> (usize, u32) {
        (Rc::as_ptr(&self.0) as usize, index)
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub(crate) fn weak_native(&self) -> Weak<dyn std::any::Any> {
        Rc::downgrade(&self.0) as Weak<dyn std::any::Any>
    }
    pub fn revision(&self) -> u64 {
        self.0.revision
    }
    pub fn bytes(&self) -> &[u8] {
        &self.0.bytes
    }
    pub fn face_count(&self) -> Result<u32> {
        Ok(
            match FileRef::new(self.bytes()).map_err(|_| Error::FILE_FORMAT)? {
                FileRef::Font(_) => 1,
                FileRef::Collection(c) => c.len(),
            },
        )
    }
    pub fn fragment(&self, offset: u64, size: u64) -> Result<FontFragment> {
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= self.bytes().len() as u64)
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(FontFragment {
            bytes: self.0.bytes.clone(),
            range: offset as usize..end as usize,
        })
    }
    pub fn face(&self, index: u32) -> Result<FontFace> {
        if let Some(face) = self.0.faces.borrow().get(&index).and_then(Weak::upgrade) {
            return Ok(FontFace(face));
        }
        #[cfg(test)]
        crate::directwrite::cost::note(|counts| counts.faces += 1);
        let font = FontRef::from_index(self.bytes(), index).map_err(|_| Error::FILE_FORMAT)?;
        for table in font.table_directory().table_records() {
            self.fragment(table.offset().into(), table.length().into())
                .map_err(|_| Error::FILE_FORMAT)?;
        }
        font.head().map_err(|_| Error::FILE_FORMAT)?;
        font.maxp().map_err(|_| Error::FILE_FORMAT)?;
        font.cmap().map_err(|_| Error::FILE_FORMAT)?;
        font.hmtx().map_err(|_| Error::FILE_FORMAT)?;
        let format = font.outline_glyphs().format().ok_or(Error::FILE_FORMAT)?;
        let metrics = font.metrics(Size::unscaled(), LocationRef::default());
        if metrics.units_per_em == 0 || metrics.glyph_count == 0 || metrics.glyph_count > 65536 {
            return Err(Error::FILE_FORMAT);
        }
        let shaper = harfrust::Font::new(self.0.bytes.clone(), index).ok_or(Error::FILE_FORMAT)?;
        let inner = Rc::new(Face {
            identity: next_id(),
            simulations: 0,
            file: self.clone(),
            index,
            format,
            metrics,
            pair_tables: Default::default(),
            axes: Default::default(),
            resource: Default::default(),
            coordinates: Vec::new(),
            colors: Default::default(),
            vertical: Default::default(),
            latin: Default::default(),
            extended: Default::default(),
            shaper,
        });
        self.0
            .faces
            .borrow_mut()
            .insert(index, Rc::downgrade(&inner));
        Ok(FontFace(inner))
    }
}

/// A table borrow pins the original snapshot, including after a provider refresh.
pub struct FontFragment {
    bytes: Blob,
    range: Range<usize>,
}
impl FontFragment {
    pub(super) fn offset(&self) -> u32 {
        // A font snapshot is bounded by the sfnt 32-bit table offsets.
        self.range.start as u32
    }
}
impl AsRef<[u8]> for FontFragment {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[self.range.clone()]
    }
}

fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontAxis {
    pub tag: [u8; 4],
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub hidden: bool,
}
struct Face {
    identity: u64,
    simulations: u32,
    file: FontFile,
    index: u32,
    format: OutlineGlyphFormat,
    metrics: Metrics,
    vertical: std::cell::OnceCell<Result<Option<Vec<u16>>>>,
    pair_tables: Rc<std::cell::OnceCell<Result<usize>>>,
    axes: Rc<std::cell::OnceCell<Vec<FontAxis>>>,
    resource: Rc<std::cell::OnceCell<Result<Rc<resource::Metadata>>>>,
    coordinates: Vec<FontAxisValue>,
    colors: std::cell::OnceCell<Result<super::color::Colors>>,
    extended: std::cell::OnceCell<ExtendedMetrics>,
    latin: std::cell::OnceCell<Result<Box<[u16; 256]>>>,
    shaper: harfrust::Font,
}
#[derive(Clone)]
pub struct FontFace(Rc<Face>);
impl std::fmt::Debug for FontFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontFace")
            .field("index", &self.index())
            .field("revision", &self.file().revision())
            .field("format", &self.format())
            .finish_non_exhaustive()
    }
}
impl FontFace {
    pub(super) fn latin_glyphs(&self) -> Result<&[u16; 256]> {
        self.0
            .latin
            .get_or_init(|| self.simple_latin_table())
            .as_deref()
            .map_err(|e| *e)
    }
    pub(super) fn colors(&self) -> Result<&super::color::Colors> {
        self.0
            .colors
            .get_or_init(|| super::color::Colors::read(self))
            .as_ref()
            .map_err(|e| *e)
    }
    pub fn from_bytes(bytes: impl Into<Blob>, index: u32) -> Result<Self> {
        FontFile::new(bytes, 0).face(index)
    }
    pub fn identity(&self) -> u64 {
        self.0.identity
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn file(&self) -> &FontFile {
        &self.0.file
    }
    pub fn bytes(&self) -> &[u8] {
        self.file().bytes()
    }
    pub fn index(&self) -> u32 {
        self.0.index
    }
    pub fn format(&self) -> OutlineGlyphFormat {
        self.0.format
    }
    pub fn metrics(&self) -> Metrics {
        self.0.metrics
    }
    pub fn axes(&self) -> Vec<FontAxis> {
        self.axis_metadata().to_vec()
    }
    pub fn axis_metadata(&self) -> &[FontAxis] {
        self.0.axes.get_or_init(|| {
            self.font_ref()
                .axes()
                .iter()
                .map(|axis| FontAxis {
                    tag: axis.tag().to_be_bytes(),
                    min: axis.min_value(),
                    max: axis.max_value(),
                    default: axis.default_value(),
                    hidden: axis.is_hidden(),
                })
                .collect()
        })
    }
    pub fn axis_coordinates(&self) -> impl ExactSizeIterator<Item = FontAxisValue> + '_ {
        self.axis_metadata()
            .iter()
            .enumerate()
            .map(|(index, axis)| {
                self.0
                    .coordinates
                    .get(index)
                    .copied()
                    .unwrap_or((axis.tag, axis.default))
            })
    }
    pub fn with_axes(&self, settings: &[FontAxisValue]) -> Result<Self> {
        let axes = self.axis_metadata();
        if settings
            .iter()
            .any(|(tag, value)| !value.is_finite() || !axes.iter().any(|axis| axis.tag == *tag))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.instantiate(settings)
    }
    pub(crate) fn layout_instance(
        &self,
        settings: &[FontAxisValue],
        optical: Option<f32>,
    ) -> Result<Self> {
        if (settings.is_empty() && optical.is_none()) || self.axis_metadata().is_empty() {
            return Ok(self.clone());
        }
        // The variation builder ignores unsupported axes and uses the last
        // value per tag. Explicit range values have priority over automatic opsz.
        let mut values = self.0.coordinates.clone();
        if let Some(points) = optical {
            values.push((*b"opsz", points));
        }
        values.extend_from_slice(settings);
        self.instantiate(&values)
    }
    pub fn simulations(&self) -> u32 {
        self.0.simulations
    }
    // The synthetic stroke and shear are in glyph space, before the run
    // rotation or world transform. Advances remain those of the base font.
    pub(super) fn synthetic_ink(&self, em: f32) -> (f32, f32) {
        let radius = if self.simulations() & 1 != 0 {
            em / 48.
        } else {
            0.
        };
        let shear = if self.simulations() & 2 != 0 { 0.2 } else { 0. };
        (radius, shear)
    }
    pub fn with_simulations(&self, simulations: u32) -> Result<Self> {
        if simulations == self.simulations() {
            return Ok(self.clone());
        }
        self.instance(&self.0.coordinates, simulations)
    }
    fn instantiate(&self, settings: &[FontAxisValue]) -> Result<Self> {
        self.instance(settings, self.simulations())
    }
    fn instance(&self, settings: &[FontAxisValue], simulations: u32) -> Result<Self> {
        if simulations & !3 != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }

        let mut coordinates = Vec::new();
        for axis in self.axis_metadata() {
            if ![axis.min, axis.max, axis.default]
                .iter()
                .all(|v| v.is_finite())
                || axis.min > axis.max
            {
                return Err(Error::FILE_FORMAT);
            }
            let value = settings
                .iter()
                .rev()
                .find(|(tag, _)| *tag == axis.tag)
                .map_or(axis.default, |(_, v)| *v);
            coordinates.push((axis.tag, value.clamp(axis.min, axis.max)));
        }
        // Design values remain observable through GetFontAxisValues even
        // when they round to the same normalized 2.14 shaping coordinates.
        if simulations == self.simulations()
            && self.axis_coordinates().eq(coordinates.iter().copied())
        {
            return Ok(self.clone());
        }
        if simulations == 0
            && coordinates
                .iter()
                .zip(self.axis_metadata())
                .all(|((_, v), axis)| *v == axis.default)
        {
            return self.file().face(self.index());
        }
        let key = (
            self.index(),
            simulations,
            coordinates
                .iter()
                .map(|(_, v)| v.to_bits())
                .collect::<Vec<_>>(),
        );
        let mut instances = self.file().0.instances.borrow_mut();
        if let Some(known) = instances.get(&key).and_then(Weak::upgrade) {
            return Ok(Self(known));
        }
        let shaper = self
            .shaper()
            .instance_builder()
            .variations(coordinates.iter().map(|(t, v)| (Tag::new(t), *v)))
            .build();
        let metrics = self.font_ref().metrics(
            Size::unscaled(),
            LocationRef::new(shaper.normalized_coords()),
        );
        let face = Rc::new(Face {
            identity: next_id(),
            simulations,
            file: self.file().clone(),
            index: self.index(),
            format: self.format(),
            metrics,
            pair_tables: self.0.pair_tables.clone(),
            axes: self.0.axes.clone(),
            resource: self.0.resource.clone(),
            coordinates,
            colors: Default::default(),
            shaper,
            vertical: Default::default(),
            latin: Default::default(),
            extended: Default::default(),
        });
        if instances.len() >= 256 {
            instances.retain(|_, face| face.strong_count() != 0);
        }
        if instances.len() < 256 {
            instances.insert(key, Rc::downgrade(&face));
        }
        Ok(Self(face))
    }
    pub fn unicode_ranges(&self) -> Vec<std::ops::RangeInclusive<u32>> {
        let mut ranges: Vec<std::ops::RangeInclusive<u32>> = Vec::new();
        for (ch, id) in self.font_ref().charmap().mappings() {
            if id.to_u32() == 0 {
                continue;
            }
            if let Some(prev) = ranges.last_mut()
                && prev.end().checked_add(1) == Some(ch)
            {
                *prev = *prev.start()..=ch;
            } else {
                ranges.push(ch..=ch);
            }
        }
        ranges
    }
    pub(super) fn location(&self) -> LocationRef<'_> {
        LocationRef::new(self.shaper().normalized_coords())
    }
    pub fn design_advances(&self, ids: &[u16], out: &mut [f32]) -> Result<()> {
        self.validate_glyphs(ids, out.len())?;
        let metrics = self
            .font_ref()
            .glyph_metrics(Size::unscaled(), self.location());
        for (dst, &id) in out.iter_mut().zip(ids) {
            *dst = metrics
                .advance_width(skrifa::GlyphId::new(u32::from(id)))
                .unwrap_or_default();
        }
        Ok(())
    }
    pub fn font_ref(&self) -> FontRef<'_> {
        FontRef::from_index(self.bytes(), self.index()).expect("validated immutable face")
    }
    pub(super) fn shaper(&self) -> &harfrust::Font {
        &self.0.shaper
    }
    pub fn glyph_index(&self, c: char) -> u16 {
        self.0
            .shaper
            .charmap()
            .map_unicode(c)
            .map_or(0, |id| id.to_u32() as u16)
    }
    pub fn table(&self, tag: [u8; 4]) -> Option<FontFragment> {
        let font = self.font_ref();
        let record = font
            .table_directory()
            .table_records()
            .iter()
            .find(|r| r.tag() == Tag::new(&tag))?;
        self.file()
            .fragment(record.offset().into(), record.length().into())
            .ok()
    }
}

#[test]
fn damaged_tables_fail_before_face_publication_and_pins_keep_the_snapshot() {
    use font_test_data::{NOTO_SANS_JP_CFF, VAZIRMATN_VAR};
    let mut bad = VAZIRMATN_VAR.to_vec();
    bad[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        FontFace::from_bytes(bad, 0).unwrap_err(),
        Error::FILE_FORMAT
    );
    let file = FontFile::new(VAZIRMATN_VAR, 7);
    assert_eq!(file.face_count(), Ok(1));
    assert_eq!(
        file.fragment(u64::MAX, 2).err(),
        Some(Error::INVALID_ARGUMENT)
    );
    assert!(file.face(1).is_err());
    let face = file.face(0).unwrap();
    assert_eq!(face.format(), OutlineGlyphFormat::Glyf);
    assert!(face.table(*b"NoNe").is_none());
    let head = face.table(*b"head").unwrap();
    let em = face.metrics().units_per_em;
    drop((file, face));
    assert_eq!(
        u16::from_be_bytes(head.as_ref()[18..20].try_into().unwrap()),
        em
    );
    let cff = FontFace::from_bytes(NOTO_SANS_JP_CFF, 0).unwrap();
    assert_eq!(cff.format(), OutlineGlyphFormat::Cff);
}

#[test]
fn variation_instances_share_bytes_but_keep_metrics_and_outline_keys_separate() {
    let regular = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let axis = regular
        .axes()
        .into_iter()
        .find(|a| a.tag == *b"wght")
        .unwrap();
    let medium = regular.with_axes(&[(axis.tag, 650.)]).unwrap();
    let near = medium.with_axes(&[(axis.tag, 650.001)]).unwrap();
    assert_eq!(
        medium.shaper().normalized_coords(),
        near.shaper().normalized_coords()
    );
    assert!(!medium.same_instance(&near));
    assert!(
        near.font_axis_values()
            .unwrap()
            .contains(&(axis.tag, 650.001))
    );
    assert!(
        regular
            .with_axes(&[(axis.tag, 650.001)])
            .unwrap()
            .same_object(&near)
    );
    let bold = regular.with_axes(&[(axis.tag, axis.max)]).unwrap();
    assert_ne!(regular.identity(), bold.identity());
    assert!(bold.same_object(&regular.with_axes(&[(axis.tag, axis.max + 500.)]).unwrap()));
    assert!(regular.same_object(&bold.with_axes(&[]).unwrap()));
    assert_eq!(
        bold.axis_coordinates()
            .find(|(tag, _)| *tag == axis.tag)
            .unwrap()
            .1,
        axis.max
    );
    assert_eq!(regular.bytes().as_ptr(), bold.bytes().as_ptr());
    let id = regular.glyph_index('A');
    assert!(
        regular
            .unicode_ranges()
            .iter()
            .any(|r| r.contains(&u32::from('A')))
    );
    let mut advances = [0.; 1];
    bold.design_advances(&[id], &mut advances).unwrap();
    assert!(advances[0] > 0.);
    assert_ne!(
        regular.rasterize(id, 40., [0.; 2]).unwrap().alpha,
        bold.rasterize(id, 40., [0.; 2]).unwrap().alpha
    );
    assert_eq!(
        regular.with_axes(&[(*b"wght", f32::NAN)]).unwrap_err(),
        Error::INVALID_ARGUMENT
    );
    assert_eq!(
        regular.rasterize(id, f32::MAX, [0.; 2]).unwrap_err(),
        Error::INVALID_ARGUMENT
    );
}
