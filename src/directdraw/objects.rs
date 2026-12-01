use super::{Error, Rect, next_id};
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
#[derive(Clone)]
pub struct Palette(Rc<PaletteData>);
struct PaletteData {
    id: u64,
    entries: RefCell<Vec<PaletteEntry>>,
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
        Ok(Self(Rc::new(PaletteData {
            id: next_id(),
            entries: RefCell::new(entries.to_vec()),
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
        self.0
            .entries
            .borrow_mut()
            .get_mut(start..end)
            .ok_or(Error::InvalidParams)?
            .copy_from_slice(new);
        self.0.revision.set(self.revision().wrapping_add(1));
        Ok(())
    }
    pub(super) fn table(&self) -> std::cell::Ref<'_, Vec<PaletteEntry>> {
        self.0.entries.borrow()
    }
}
#[derive(Clone)]
pub struct Clipper(Rc<ClipData>);
struct ClipData {
    id: u64,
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
        Self(Rc::new(ClipData {
            id: next_id(),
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
