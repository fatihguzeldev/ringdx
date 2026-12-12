use super::{Error, OutlineGlyphFormat, Result};
use read_fonts::{FileRef, TableProvider, model::Blob, types::Tag};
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
pub struct FontFile {
    bytes: Blob,
    revision: u64,
    faces: Rc<RefCell<HashMap<u32, Weak<Face>>>>,
}

impl FontFile {
    pub fn new(bytes: impl Into<Blob>, revision: u64) -> Self {
        Self {
            bytes: bytes.into(),
            revision,
            faces: Default::default(),
        }
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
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
            bytes: self.bytes.clone(),
            range: offset as usize..end as usize,
        })
    }
    pub fn face(&self, index: u32) -> Result<FontFace> {
        if let Some(face) = self.faces.borrow().get(&index).and_then(Weak::upgrade) {
            return Ok(FontFace(face));
        }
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
        let shaper = harfrust::Font::new(self.bytes.clone(), index).ok_or(Error::FILE_FORMAT)?;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let inner = Rc::new(Face {
            identity: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            file: self.clone(),
            index,
            format,
            metrics,
            shaper,
        });
        self.faces.borrow_mut().insert(index, Rc::downgrade(&inner));
        Ok(FontFace(inner))
    }
}

/// A table borrow pins the original snapshot, including after a provider refresh.
pub struct FontFragment {
    bytes: Blob,
    range: Range<usize>,
}
impl AsRef<[u8]> for FontFragment {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[self.range.clone()]
    }
}

struct Face {
    identity: u64,
    file: FontFile,
    index: u32,
    format: OutlineGlyphFormat,
    metrics: Metrics,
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
