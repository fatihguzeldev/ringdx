mod descriptor;
pub use descriptor::PointerWidth;
mod blit;
mod dc;
mod display;
mod flags;
mod objects;
mod presentation;
mod surface;

pub use blit::{Blit, RasterOp};
pub use dc::DcLease;
pub use display::{CooperativeLevel, DisplayMode, ModeTestResult, ModeVote, ScanPosition};
pub use flags::{BlitEffects, FlipOptions, LockOptions, WaitPolicy};
pub use objects::{Clipper, Palette, PaletteEntry, PrivateData};
pub use presentation::{DisplayFrame, DisplayLayer, GammaRamp, OverlayZ};
pub use surface::{Access, Lock, Role, Surface, SurfaceDesc};

use crate::graphics::{Image, PixelFormat};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    V1,
    V2,
    V3,
    V4,
    V7,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    fn full(image: &Image) -> Self {
        Self::new(0, 0, image.width() as i32, image.height() as i32)
    }
    fn valid(self) -> bool {
        self.left < self.right && self.top < self.bottom
    }
    fn intersection(self, b: Self) -> Option<Self> {
        let r = Self::new(
            self.left.max(b.left),
            self.top.max(b.top),
            self.right.min(b.right),
            self.bottom.min(b.bottom),
        );
        r.valid().then_some(r)
    }
    fn inside(self, b: Self) -> bool {
        self.valid()
            && self.left >= b.left
            && self.top >= b.top
            && self.right <= b.right
            && self.bottom <= b.bottom
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoAlphaHardware,
    NoDepthHardware,
    NoRasterOp,
    InvalidParams,
    InvalidCaps,
    InvalidObject,
    InvalidMode,
    InvalidFormat,
    InvalidRect,
    NoCooperativeLevel,
    NoExclusiveMode,
    WrongMode,
    OutOfVideoMemory,
    ClipperUsingWindow,
    SurfaceBusy,
    SurfaceLost,
    WasStillDrawing,
    AlreadyPrimary,
    CantDuplicate,
    NotFound,
    NotFlippable,
    NotLocked,
    NotPageLocked,
    CantClip,
    NoClipList,
    NoColorKey,
    NoPalette,
    NoClipper,
    CannotAttach,
    AlreadyAttached,
    ReadbackRequired(u64),
    Unsupported,
    MoreData(usize),
    Expired,
    NotOverlay,
    VerticalBlank,
}

impl Error {
    pub fn hresult(self) -> i32 {
        let code = match self {
            Self::InvalidParams => return 0x8007_0057u32 as i32,
            Self::Unsupported => return 0x8000_4001u32 as i32,
            Self::NoAlphaHardware => 180,
            Self::NoDepthHardware => 340,
            Self::NoRasterOp => 280,
            Self::InvalidCaps => 100,
            Self::InvalidObject => 130,
            Self::InvalidMode => 120,
            Self::InvalidFormat => 145,
            Self::InvalidRect => 150,
            Self::NoCooperativeLevel => 212,
            Self::NoExclusiveMode => 225,
            Self::WrongMode => 587,
            Self::OutOfVideoMemory => 380,
            Self::SurfaceBusy => 430,
            Self::SurfaceLost => 450,
            Self::WasStillDrawing => 540,
            Self::AlreadyPrimary => 564,
            Self::CantDuplicate => 583,
            Self::NotFound => 255,
            Self::NotFlippable => 582,
            Self::NotLocked => 584,
            Self::NotPageLocked => 680,
            Self::ReadbackRequired(_) => 540,
            Self::CantClip => 574,
            Self::NoClipList => 205,
            Self::NoColorKey => 215,
            Self::NoPalette => 572,
            Self::NoClipper => 568,
            Self::ClipperUsingWindow => 567,
            Self::CannotAttach => 10,
            Self::AlreadyAttached => 410,
            Self::MoreData(_) => 690,
            Self::Expired => 691,
            Self::NotOverlay => 580,
            Self::VerticalBlank => 537,
        };
        (0x8876_0000u32 | code) as i32
    }
}

#[derive(Clone)]
pub struct DirectDraw {
    inner: Rc<Factory>,
    version: Version,
}

struct Factory {
    id: u64,
    surfaces: RefCell<Vec<Weak<surface::Record>>>,
    cooperative: Cell<Option<CooperativeLevel>>,
    active: Cell<bool>,
    mode: Cell<DisplayMode>,
    default_mode: DisplayMode,
    modes: Vec<DisplayMode>,
    mode_test: RefCell<Option<display::ModeTest>>,
    budget: u64,
    allocations: RefCell<Vec<(crate::graphics::WeakImage, u64)>>,
    overlays: RefCell<Vec<presentation::Overlay>>,
    gamma: RefCell<Rc<GammaRamp>>,
    present_count: Cell<u64>,
    dcs: RefCell<std::collections::HashMap<u64, dc::RegisteredDc>>,
}

impl DirectDraw {
    pub fn new(version: Version) -> Self {
        let default_mode = DisplayMode::new(640, 480, 32, 60);
        Self::with_modes(
            version,
            default_mode,
            display::default_modes(),
            256 * 1024 * 1024,
        )
        .expect("built-in DirectDraw mode catalog is valid")
    }
    pub fn with_modes(
        version: Version,
        default_mode: DisplayMode,
        mut modes: Vec<DisplayMode>,
        budget: u64,
    ) -> Result<Self, Error> {
        if !modes.contains(&default_mode) || modes.iter().any(|mode| !mode.valid()) {
            return Err(Error::InvalidMode);
        }
        modes.sort_by_key(|m| {
            (
                u64::from(m.width) * u64::from(m.height),
                m.width,
                m.height,
                m.bits,
                m.refresh,
            )
        });
        modes.dedup();
        Ok(Self {
            version,
            inner: Rc::new(Factory {
                id: next_id(),
                surfaces: RefCell::default(),
                cooperative: Cell::new(None),
                active: Cell::new(true),
                mode: Cell::new(default_mode),
                default_mode,
                modes,
                mode_test: RefCell::default(),
                budget,
                allocations: RefCell::default(),
                present_count: Cell::new(0),
                overlays: RefCell::default(),
                gamma: RefCell::new(Rc::new(presentation::identity_gamma())),
                dcs: RefCell::default(),
            }),
        })
    }
    pub fn id(&self) -> u64 {
        self.inner.id
    }
    pub fn version(&self) -> Version {
        self.version
    }
    pub fn query_interface(&self, version: Version) -> Self {
        Self {
            inner: self.inner.clone(),
            version,
        }
    }
    pub fn present_count(&self) -> u64 {
        self.inner.present_count.get()
    }
    pub fn available_video_memory(&self) -> (u64, u64) {
        let mut allocated = 0u64;
        self.inner
            .allocations
            .borrow_mut()
            .retain(|(weak, charge)| {
                if weak.upgrade().is_some() {
                    allocated = allocated.saturating_add(*charge);
                    true
                } else {
                    false
                }
            });
        (
            self.inner.budget,
            self.inner.budget.saturating_sub(allocated),
        )
    }
    fn live_surfaces(&self) -> Vec<Surface> {
        let mut live = Vec::new();
        self.inner.surfaces.borrow_mut().retain(|weak| {
            if let Some(inner) = weak.upgrade() {
                live.push(Surface {
                    inner,
                    version: self.surface_version(),
                });
                true
            } else {
                false
            }
        });
        live
    }
    fn surface_version(&self) -> Version {
        if self.version <= Version::V3 {
            Version::V1
        } else {
            self.version
        }
    }
    pub fn enumerate_surfaces(&self, mut visit: impl FnMut(Surface) -> bool) {
        for surface in self.live_surfaces() {
            if !visit(surface) {
                break;
            }
        }
    }
    pub fn enumerate_creatable(
        &self,
        desc: SurfaceDesc,
        mut visit: impl FnMut(Surface),
    ) -> Result<(), Error> {
        let surface = self.create_surface(desc)?;
        visit(surface);
        Ok(())
    }
    pub fn create_surface(&self, desc: SurfaceDesc) -> Result<Surface, Error> {
        Surface::create(self, desc)
    }
    pub fn duplicate_surface(&self, source: &Surface) -> Result<Surface, Error> {
        Surface::duplicate(self, source)
    }
    pub fn restore_all_surfaces(&self) -> Result<(), Error> {
        for s in self.live_surfaces() {
            if s.is_lost() {
                s.restore()?
            }
        }
        Ok(())
    }
}

fn depth_format(format: PixelFormat) -> bool {
    matches!(format, PixelFormat::Z16 | PixelFormat::Z24S8)
}

#[cfg(test)]
mod tests;

fn image_error(image: &Image, e: crate::graphics::ImageError) -> Error {
    use crate::graphics::ImageError;
    match e {
        ImageError::InvalidLayout => Error::InvalidParams,
        ImageError::OutOfMemory => Error::OutOfVideoMemory,
        ImageError::ReadbackRequired => Error::ReadbackRequired(image.id()),
        ImageError::Busy => Error::SurfaceBusy,
    }
}
