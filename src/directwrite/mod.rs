//! DirectWrite text and font objects. Ring3 supplies font bytes and invokes
//! application callbacks. Neither discovery nor measurement touches the browser.
mod collection;
mod container;
#[cfg(test)]
mod cost;
pub(crate) use container::MAX_FILE_BYTES;
mod set;
pub use set::{FontAxisRange, FontProperty, FontSet, FontSetBuilder, FontSource};
mod names;
pub use collection::{
    FamilyModel, Font, FontAttributes, FontCollection, FontFamily, FontStyle, LocalizedStrings,
};
mod factory;
pub use factory::{
    CollectionLoader, FACTORY_IID, Factories, Factory, FactoryType, FileLoader, FontEvent,
    FontStream,
};
mod analysis;
pub(crate) use analysis::bidi_levels;
pub use analysis::justification;
pub use analysis::{
    Baseline, GlyphProperties, MeasuringMode, NumberSubstitution, RunOptions, Script,
    ScriptProperties, ShapedRun, TextAnalyzer, TextCluster, Typography, analyze_text,
};
mod color;
mod images;
pub mod paint;
pub use color::{ColorGlyphRun, ColorLayer, FOREGROUND};
pub use images::{GlyphImage, GlyphImageFormat, GlyphImageId};
mod draw;
pub use draw::{Decoration, InlineObject, RunDescription, TextRenderer};
mod layout;
pub use layout::{
    Alignment, CharacterSpacing, ClusterMetrics, FontLineGapUsage, Hit, LineMetrics, LineSpacing,
    OverhangMetrics, TextFormat, TextLayout, TextMetrics, TextStyle, Trimming, VerticalFlow,
    Wrapping,
};
mod fallback;
pub use fallback::{FontFallback, FontFallbackBuilder, FontMapping, MappedCharacters};
mod gdi;
pub use gdi::{BitmapDc, BitmapRenderTarget, GdiHost};
mod face;
pub(crate) use face::WeakFontFile;
mod raster;
mod remote;
pub use face::{
    DesignMetrics, ExtendedMetrics, FontAxis, FontAxisValue, FontFace, FontFile, FontFragment,
    FontResource, MetricGrid,
};
pub use raster::{
    GlyphMask, GlyphRunAnalysis, OutlineSegment, RasterSettings, RenderingParams, TextureType,
};
pub(crate) use remote::RemoteFace;
pub use remote::{FontDownloads, RemoteFont, RemoteMetadata, RemoteSource};
pub use skrifa::outline::OutlineGlyphFormat;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(pub u32);
impl Error {
    pub const INVALID_ARGUMENT: Self = Self(0x8007_0057);
    pub const OUT_OF_MEMORY: Self = Self(0x8007_000e);
    pub const INSUFFICIENT_BUFFER: Self = Self(0x8007_007a);
    pub const NOT_IMPLEMENTED: Self = Self(0x8000_4001);
    pub const NO_INTERFACE: Self = Self(0x8000_4002);
    pub const FILE_FORMAT: Self = Self(0x8898_5000);
    pub const REMOTE_FONT: Self = Self(0x8898_500d);
    pub const DOWNLOAD_CANCELLED: Self = Self(0x8898_500e);
    pub const DOWNLOAD_FAILED: Self = Self(0x8898_500f);
    pub const TOO_MANY_DOWNLOADS: Self = Self(0x8898_5010);
    pub const NO_COLOR: Self = Self(0x8898_500c);
    pub const NO_FONT: Self = Self(0x8898_5002);
    pub const FILE_NOT_FOUND: Self = Self(0x8898_5003);
    pub const ALREADY_REGISTERED: Self = Self(0x8898_5006);
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlyphOffset {
    pub advance_offset: f32,
    pub ascender_offset: f32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Glyph {
    pub id: u16,
    pub advance: f32,
    pub offset: GlyphOffset,
}

impl Glyph {
    fn origin(self, x: &mut f32, y: f32, rtl: bool) -> Result<[f32; 2]> {
        if rtl {
            *x -= self.advance;
        }
        let dx = self.offset.advance_offset;
        let gx = *x + if rtl { -dx } else { dx };
        if !rtl {
            *x += self.advance;
        }
        let gy = y - self.offset.ascender_offset;
        if [gx, gy, *x].into_iter().all(f32::is_finite) {
            Ok([gx, gy])
        } else {
            Err(Error::INVALID_ARGUMENT)
        }
    }
}

/// Glyphs are in reading order. Odd bidi levels advance from the right.
#[derive(Clone, Debug)]
pub struct GlyphRun {
    pub face: FontFace,
    pub em_size: f32,
    pub bidi_level: u8,
    pub sideways: bool,
    pub glyphs: Vec<Glyph>,
}
