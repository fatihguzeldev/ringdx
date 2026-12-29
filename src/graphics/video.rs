//! An ordered, unprotected single-stream video operation. Images retain their
//! native allocation and pitch. A processor never turns these into CPU samples.
use super::{Image, PixelFormat, Rect, RenderError, TypedFormat as T};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoSupport {
    pub rgb: bool,
    pub nv12: bool,
    pub p010: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoField {
    #[default]
    Progressive,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoTransform {
    pub source: Rect,
    pub destination: Rect,
    pub field: VideoField,
    pub bt709: bool,
    pub limited: bool,
    pub alpha: f32,
    pub background: [f32; 4],
    pub frame: u64,
}

#[derive(Clone)]
pub struct VideoProcess {
    pub luma_or_rgb: Image,
    pub chroma: Option<Image>,
    pub output: Image,
    pub transform: VideoTransform,
}

impl VideoProcess {
    pub fn validate(&self, support: VideoSupport) -> Result<(), RenderError> {
        let t = self.transform;
        let luma = &self.luma_or_rgb;
        let output = &self.output;
        let valid = |image: &Image, rect: Rect| {
            image.sample_count() == 1
                && rect.right > rect.left
                && rect.bottom > rect.top
                && rect.right <= image.width()
                && rect.bottom <= image.height()
        };
        let rgb = |format| matches!(format, PixelFormat::Argb8888 | PixelFormat::Abgr8888);
        if !valid(luma, t.source)
            || !valid(output, t.destination)
            || luma.id() == output.id()
            || !(0.0..=1.0).contains(&t.alpha)
            || !t.background.into_iter().all(f32::is_finite)
            || t.field != VideoField::Progressive && (t.source.top | t.source.bottom) & 1 != 0
        {
            return Err(RenderError::InvalidCall);
        }
        let supported = if let Some(c) = &self.chroma {
            if c.id() == output.id()
                || c.sample_count() != 1
                || c.width().checked_mul(2) != Some(luma.width())
                || c.height().checked_mul(2) != Some(luma.height())
            {
                return Err(RenderError::InvalidCall);
            }
            match (luma.format(), c.format()) {
                (PixelFormat::Typed(T::R8Unorm), PixelFormat::Typed(T::Rg8Unorm)) => support.nv12,
                (PixelFormat::Typed(T::R16Uint), PixelFormat::Typed(T::Rg16Uint)) => support.p010,
                _ => false,
            }
        } else {
            rgb(luma.format()) && support.rgb
        };
        if !rgb(output.format()) || !supported {
            return Err(RenderError::Unsupported);
        }
        Ok(())
    }
}
