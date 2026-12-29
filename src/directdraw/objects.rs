use super::{Error, Rect, next_id};
use crate::graphics::{Image, PixelFormat};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PaletteEntry {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub flags: u8,
}
impl PaletteEntry {
    pub(super) fn color(self, alpha: bool) -> [u8; 4] {
        [
            self.blue,
            self.green,
            self.red,
            if alpha { self.flags } else { 255 },
        ]
    }
}
#[derive(Clone)]
pub struct Palette(Rc<PaletteData>);
struct PaletteData {
    id: u64,
    entries: RefCell<Rc<[PaletteEntry]>>,
    colors: Image,
    caps: u32,
    revision: Cell<u64>,
}
impl Palette {
    pub fn new(caps: u32, entries: &[PaletteEntry]) -> Result<Self, Error> {
        let size = match caps & (1 | 4 | 0x100 | 0x200) {
            1 => 16,
            4 => 256,
            0x100 => 2,
            0x200 => 4,
            _ => return Err(Error::InvalidCaps),
        };
        if entries.len() != size {
            return Err(Error::InvalidParams);
        }
        let colors =
            Image::new(256, 1, PixelFormat::Argb8888).map_err(|_| Error::OutOfVideoMemory)?;
        Self::write_colors(&colors, 0, entries, caps & 0x400 != 0)?;
        Ok(Self(Rc::new(PaletteData {
            colors,
            id: next_id(),
            entries: RefCell::new(Rc::from(entries)),
            caps,
            revision: Cell::new(0),
        })))
    }
    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn caps(&self) -> u32 {
        self.0.caps
    }
    pub(super) fn has_alpha(&self) -> bool {
        self.caps() & 0x400 != 0
    }
    pub fn revision(&self) -> u64 {
        self.0.revision.get()
    }
    pub fn entries(&self, start: usize, count: usize) -> Result<Vec<PaletteEntry>, Error> {
        let end = start.checked_add(count).ok_or(Error::InvalidParams)?;
        Ok(self
            .0
            .entries
            .borrow()
            .get(start..end)
            .ok_or(Error::InvalidParams)?
            .to_vec())
    }
    pub fn set_entries(&self, start: usize, new: &[PaletteEntry]) -> Result<(), Error> {
        let end = start.checked_add(new.len()).ok_or(Error::InvalidParams)?;
        let mut table = self.0.entries.borrow_mut();
        if end > table.len() {
            return Err(Error::InvalidParams);
        }
        if table[start..end] == *new {
            return Ok(());
        }
        Self::write_colors(&self.0.colors, start, new, self.has_alpha())?;
        Rc::make_mut(&mut table)[start..end].copy_from_slice(new);
        self.0.revision.set(self.revision().wrapping_add(1));
        Ok(())
    }
    pub(crate) fn image(&self) -> &Image {
        &self.0.colors
    }
    fn write_colors(
        image: &Image,
        start: usize,
        entries: &[PaletteEntry],
        alpha: bool,
    ) -> Result<(), Error> {
        image
            .try_write(|pixels| {
                for (pixel, entry) in pixels[start * 4..].chunks_exact_mut(4).zip(entries) {
                    pixel.copy_from_slice(&entry.color(alpha));
                }
            })
            .map_err(|e| super::image_error(image, e))
    }
    pub fn snapshot(&self) -> Rc<[PaletteEntry]> {
        self.0.entries.borrow().clone()
    }
}
#[derive(Clone)]
pub struct Clipper(Rc<ClipData>);
struct ClipData {
    id: u64,
    creator: Option<u64>,
    rects: RefCell<Option<Vec<Rect>>>,
    window: Cell<Option<u64>>,
    changed: Cell<bool>,
}
impl Default for Clipper {
    fn default() -> Self {
        Self::new()
    }
}
impl Clipper {
    pub fn new() -> Self {
        Self::with_id(next_id(), None)
    }
    pub(super) fn with_id(id: u64, owner: Option<&super::DirectDraw>) -> Self {
        Self(Rc::new(ClipData {
            id,
            creator: owner.map(super::DirectDraw::id),
            rects: RefCell::new(None),
            window: Cell::new(None),
            changed: Cell::new(false),
        }))
    }
    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn window(&self) -> Option<u64> {
        self.0.window.get()
    }
    pub fn creator_id(&self) -> Option<u64> {
        self.0.creator
    }
    pub fn set_window(&self, window: Option<u64>) -> Result<(), Error> {
        if window == Some(0) {
            return Err(Error::InvalidParams);
        }
        self.0.window.set(window);
        *self.0.rects.borrow_mut() = None;
        self.0.changed.set(true);
        Ok(())
    }
    fn replace(&self, rects: Option<&[Rect]>) -> Result<(), Error> {
        if rects.is_some_and(|r| r.iter().any(|r| !r.valid())) {
            return Err(Error::InvalidRect);
        }
        *self.0.rects.borrow_mut() = rects.map(Vec::from);
        self.0.changed.set(true);
        Ok(())
    }
    pub fn set_clip_list(&self, rects: Option<&[Rect]>) -> Result<(), Error> {
        if self.window().is_some() {
            return Err(Error::ClipperUsingWindow);
        }
        self.replace(rects)
    }
    pub fn update_window_region(&self, window: u64, rects: &[Rect]) -> Result<(), Error> {
        if self.window() != Some(window) {
            return Err(Error::InvalidParams);
        }
        self.replace(Some(rects))
    }
    pub fn clip_list(&self, bounds: Option<Rect>) -> Result<Vec<Rect>, Error> {
        let region = self.0.rects.borrow();
        let rects = region.as_ref().ok_or(Error::NoClipList)?;
        Ok(rects
            .iter()
            .filter_map(|&r| match bounds {
                Some(b) => r.intersection(b),
                None => Some(r),
            })
            .collect())
    }
    pub fn is_changed(&self) -> bool {
        self.0.changed.replace(false)
    }
}
#[derive(Clone)]
pub enum PrivateData {
    Bytes(Vec<u8>),
    Object(Rc<dyn Any>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::*;

    #[test]
    fn iid_queries_retain_one_canonical_reference_per_success() {
        let dd = DirectDraw::new(Version::V1);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let surface = dd
            .create_surface(SurfaceDesc::offscreen(2, 2, PixelFormat::Index8))
            .unwrap();
        let palette = Palette::new(4, &[PaletteEntry::default(); 256]).unwrap();
        let clipper = dd.create_clipper(0, 0).unwrap();
        // Native GUID bytes from ddraw.h, deliberately independent of the encoder.
        let mut iid = [
            0x80, 0xdb, 0x14, 0x6c, 0x33, 0xa7, 0xce, 0x11, 0xa5, 0x21, 0, 0x20, 0xaf, 0x0b, 0xe5,
            0x60,
        ];
        macro_rules! check {
            ($object:ident, $storage:expr, $query:ident, $valid:expr) => {{
                let before = Rc::strong_count(&$storage);
                let alias = $object.$query($valid).unwrap();
                let unknown = alias.$query(IID_IUNKNOWN).unwrap();
                assert_eq!(unknown.id(), $object.id());
                assert_eq!(Rc::strong_count(&$storage), before + 2);
                let rejected = alias.$query([0xff; 16]);
                assert_eq!(rejected.err().unwrap().hresult() as u32, 0x8000_4002);
                assert_eq!(Rc::strong_count(&$storage), before + 2);
                drop(alias);
                assert_eq!(Rc::strong_count(&$storage), before + 1);
                drop(unknown);
                assert_eq!(Rc::strong_count(&$storage), before);
            }};
        }
        check!(dd, dd.inner, query_draw_interface, iid);
        iid[0] = 0x81;
        check!(surface, surface.inner, query_surface_interface, iid);
        iid[0] = 0x84;
        check!(palette, palette.0, query_interface, iid);
        iid[0] = 0x85;
        check!(clipper, clipper.0, query_interface, iid);
        for version in [Version::V2, Version::V3, Version::V4, Version::V7] {
            check!(dd, dd.inner, query_draw_interface, version.draw_iid());
            check!(
                surface,
                surface.inner,
                query_surface_interface,
                version.surface_iid()
            );
            assert_eq!(
                surface
                    .query_surface_interface(version.surface_iid())
                    .unwrap()
                    .version(),
                version
            );
        }
        assert_eq!(
            surface.query_surface_interface(iid).err(),
            Some(Error::NoInterface)
        );
        assert_eq!(palette.query_interface(iid).err(), Some(Error::NoInterface));
    }
}
