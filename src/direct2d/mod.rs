//! Direct2D resource domains and drawing transactions. Guest memory, window
//! handles and threading are managed by the host. All coordinates start in DIPs.
use std::{cell::Cell, rc::Rc};

pub mod geometry;
pub mod gradient_mesh;
mod matrix;
pub mod metafile;
pub use matrix::{Matrix, Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub u32);
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub const INVALID_ARGUMENT: Self = Self(0x80070057);
    pub const OUT_OF_MEMORY: Self = Self(0x8007000e);
    pub const WRONG_STATE: Self = Self(0x88990001);
    pub const UNSUPPORTED: Self = Self(0x88990003);
    pub const RECREATE_TARGET: Self = Self(0x8899000c);
    pub const WRONG_FACTORY: Self = Self(0x88990012);
    pub const LAYER_ALREADY_IN_USE: Self = Self(0x88990013);
    pub const WRONG_RESOURCE_DOMAIN: Self = Self(0x88990015);
    pub const INCOMPATIBLE_BRUSH_TYPES: Self = Self(0x88990018);
    pub const RENDER_TARGET_HAS_LAYER_OR_CLIPRECT: Self = Self(0x88990017);
    pub const PUSH_POP_UNBALANCED: Self = Self(0x88990016);
    pub const UNSUPPORTED_PIXEL_FORMAT: Self = Self(0x88982f80);
    pub const BITMAP_CANNOT_DRAW: Self = Self(0x88990021);
    pub const BITMAP_BOUND_AS_TARGET: Self = Self(0x88990025);
    pub const DEVICE_LOST: Self = Self(0x88760868);
    pub const INVALID_TARGET: Self = Self(0x88990024);
    pub const INVALID_GRAPH: Self = Self(0x8899001e);
    pub const CYCLIC_GRAPH: Self = Self(0x88990020);
    pub const EFFECT_IS_NOT_REGISTERED: Self = Self(0x88990028);
    pub const INVALID_PROPERTY: Self = Self(0x88990029);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactoryType {
    SingleThreaded,
    MultiThreaded,
}

struct Domain {
    kind: FactoryType,
    dpi: Cell<Point>,
}

/// The host serializes calls for a multithreaded factory on its owning worker.
#[derive(Clone)]
pub struct Factory(Rc<Domain>);
pub(crate) fn valid_dpi(dpi: Point) -> bool {
    dpi.into_iter().all(|x| x.is_finite() && x > 0.)
}

impl Factory {
    pub fn new(kind: FactoryType, dpi: Point) -> Result<Self> {
        if !valid_dpi(dpi) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(Rc::new(Domain {
            kind,
            dpi: Cell::new(dpi),
        })))
    }
    pub fn kind(&self) -> FactoryType {
        self.0.kind
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn desktop_dpi(&self) -> Point {
        self.0.dpi.get()
    }
    pub fn reload_system_metrics(&self, dpi: Point) -> Result<()> {
        if !valid_dpi(dpi) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.dpi.set(dpi);
        Ok(())
    }
}

mod image_source;
pub use image_source::{DxgiImageProperties, ImageLoading, ImageSource, ImageTransform, ImageView};
mod wic;
pub use wic::{WicDescription, WicSource};
mod resources;
pub(crate) use resources::BitmapSurface;
pub use resources::{AlphaMode, Bitmap, Device, MappedBitmap, ReadbackBitmap, RenderingPriority};
mod color;
mod lookup;
pub use color::{ColorContext, ColorProfileSource, ColorSpace, Gamma1, SimpleColorProfile};
pub use lookup::LookupTable3D;
mod brush;
pub use brush::{
    Brush, Color, GradientExtend, GradientGamma, GradientInterpolation, GradientOptions,
    GradientStop, GradientStops, ImageBrushProperties, RadialGradient,
};
mod target;
pub use target::{
    Antialias, DrawError, DrawResult, DrawingState, Interpolation, Layer, LayerOptions,
    LayerParameters, PrimitiveBlend, RenderTarget, RenderingControls, StateBlock, TextAntialias,
    UnitMode,
};

mod layout;
mod shapes;
#[cfg(test)]
mod tests;
mod text;
pub use layout::TextEffects;
mod svg;
pub(crate) use svg::pod as svg_pod;
pub use svg::value::{Attribute as SvgAttribute, Paint as SvgPaint, PathData as SvgPathData};
pub(crate) use svg::value::{MAX_DASHES as SVG_MAX_DASHES, MAX_ITEMS as SVG_MAX_ITEMS};
pub use svg::{SvgDocument, SvgGlyphStyle};
mod realization;
pub use realization::GeometryRealization;
pub mod sprites;

pub use target::{BlendSource, Command, CommandList, CommandSink, StreamError};
pub mod effects;
pub mod ink;
