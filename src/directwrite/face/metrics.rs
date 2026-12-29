//! Query optional OpenType metrics once per variation instance. GDI fitting
//! rounds on the device grid but returns values in the face's design units.
use super::*;
use read_fonts::{
    tables::{mvar::tags::*, os2::SelectionFlags},
    types::GlyphId,
};

#[derive(Default, Debug)]
pub struct ExtendedMetrics {
    pub subscript: [i16; 4],
    pub superscript: [i16; 4],
    pub typographic: bool,
    pub panose: [u8; 10],
    pub caret: [i16; 3],
    pub symbol: bool,
}

impl ExtendedMetrics {
    fn read(face: &FontFace) -> Self {
        #[cfg(test)]
        crate::directwrite::cost::note(|counts| counts.metrics += 1);
        let font = face.font_ref();
        let deltas = font
            .mvar()
            .ok()
            .and_then(|m| m.at(face.shaper().normalized_coords()));
        let metric = |v: i16, tag| {
            let shift = deltas
                .as_ref()
                .and_then(|m| m.get(tag))
                .map_or(0., |v| v.to_f64());
            (f64::from(v) + shift).round() as i16
        };
        let mut result = Self {
            symbol: font.charmap().is_symbol(),
            caret: font.hhea().map_or([1, 0, 0], |h| {
                [
                    metric(h.caret_slope_rise(), HCRS),
                    metric(h.caret_slope_run(), HCRN),
                    metric(h.caret_offset(), HCOF),
                ]
            }),
            ..Default::default()
        };
        if let Ok(os) = font.os2() {
            result.subscript = [
                metric(os.y_subscript_x_offset(), SBXO),
                metric(os.y_subscript_y_offset(), SBYO).saturating_neg(),
                metric(os.y_subscript_x_size(), SBXS),
                metric(os.y_subscript_y_size(), SBYS),
            ];
            result.superscript = [
                metric(os.y_superscript_x_offset(), SPXO),
                metric(os.y_superscript_y_offset(), SPYO),
                metric(os.y_superscript_x_size(), SPXS),
                metric(os.y_superscript_y_size(), SPYS),
            ];
            result.panose = os.panose_10().try_into().unwrap_or_default();
            result.typographic = os.fs_selection().contains(SelectionFlags::USE_TYPO_METRICS);
        }
        result
    }
}

#[derive(Default, Clone, Copy)]
pub struct MetricGrid(Option<[f64; 2]>);
impl MetricGrid {
    pub fn gdi(face: &FontFace, em: f32, ppdip: f32, m: [f32; 6], natural: bool) -> Result<Self> {
        let scale = f64::from(em) * f64::from(ppdip) / f64::from(face.metrics().units_per_em)
            * if natural { 64. } else { 1. };
        let axes = [m[0].hypot(m[1]), m[2].hypot(m[3])].map(|n| scale * f64::from(n));
        if em <= 0.
            || ppdip <= 0.
            || m.iter().any(|v| !v.is_finite())
            || axes.iter().any(|&v| v <= 0. || !v.is_finite())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(Some(axes)))
    }
    pub fn fit(self, v: f32, vertical: bool) -> i32 {
        let v = f64::from(v);
        self.0
            .map_or(v, |s| {
                let scale = s[usize::from(vertical)];
                (v * scale).round() / scale
            })
            .round() as i32
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DesignMetrics {
    pub left: i32,
    pub width: u32,
    pub right: i32,
    pub top: i32,
    pub height: u32,
    pub bottom: i32,
    pub origin_y: i32,
}

struct Vertical<'a> {
    metrics: Option<read_fonts::tables::vmtx::Vmtx<'a>>,
    variation: Option<read_fonts::tables::vvar::Vvar<'a>>,
    origin: Option<read_fonts::tables::vorg::Vorg<'a>>,
    face: &'a FontFace,
}
impl<'a> Vertical<'a> {
    fn new(face: &'a FontFace) -> Self {
        let font = face.font_ref();
        Self {
            metrics: font.vmtx().ok(),
            variation: font.vvar().ok(),
            origin: font.vorg().ok(),
            face,
        }
    }
    fn advance(&self, id: GlyphId) -> f32 {
        let m = self.face.metrics();
        let value = self
            .metrics
            .as_ref()
            .and_then(|v| v.advance(id))
            .map_or(m.ascent - m.descent, f32::from);
        let delta = self
            .variation
            .as_ref()
            .and_then(|v| v.advance_delta(id, self.face.shaper().normalized_coords()));
        value + delta.map_or(0., |v| v.to_f64() as f32)
    }
    fn origin(&self, id: GlyphId, y_max: f32) -> f32 {
        let coords = self.face.shaper().normalized_coords();
        if let Some(vorg) = &self.origin {
            let shift = self
                .variation
                .as_ref()
                .and_then(|v| v.v_origin_y_delta(id, coords));
            f32::from(vorg.vertical_origin_y(id)) + shift.map_or(0., |v| v.to_f64() as f32)
        } else if let Some(bearing) = self.metrics.as_ref().and_then(|v| v.side_bearing(id)) {
            let shift = self
                .variation
                .as_ref()
                .and_then(|v| v.tsb_delta(id, coords));
            y_max + f32::from(bearing) + shift.map_or(0., |v| v.to_f64() as f32)
        } else {
            self.face.metrics().ascent
        }
    }
}

impl FontFace {
    pub fn extended_metrics(&self) -> &ExtendedMetrics {
        self.0.extended.get_or_init(|| ExtendedMetrics::read(self))
    }
    pub fn vertical_advances(&self, ids: &[u16], out: &mut [f32]) -> Result<()> {
        self.validate_glyphs(ids, out.len())?;
        let vertical = Vertical::new(self);
        for (dst, &id) in out.iter_mut().zip(ids) {
            *dst = vertical.advance(GlyphId::new(id.into()));
        }
        Ok(())
    }
    pub fn glyph_metrics(
        &self,
        ids: &[u16],
        grid: MetricGrid,
        out: &mut [DesignMetrics],
    ) -> Result<()> {
        self.validate_glyphs(ids, out.len())?;
        let vertical = Vertical::new(self);
        let h = self
            .font_ref()
            .glyph_metrics(Size::unscaled(), self.location());
        for (dst, &id) in out.iter_mut().zip(ids) {
            let id = GlyphId::new(id.into());
            let bounds = h.bounds(id).unwrap_or_default();
            let (radius, shear) = if bounds.x_min < bounds.x_max && bounds.y_min < bounds.y_max {
                self.synthetic_ink(f32::from(self.metrics().units_per_em))
            } else {
                (0., 0.)
            };
            let left = grid.fit(
                h.left_side_bearing(id).unwrap_or(bounds.x_min) + shear * bounds.y_min - radius,
                false,
            );
            let width = grid
                .fit(h.advance_width(id).unwrap_or_default(), false)
                .max(0);
            let origin = grid.fit(vertical.origin(id, bounds.y_max), true);
            let height = grid.fit(vertical.advance(id), true).max(0);
            let top = origin.saturating_sub(grid.fit(bounds.y_max + radius, true));
            let ink_width =
                bounds.x_max - bounds.x_min + shear * (bounds.y_max - bounds.y_min) + 2. * radius;
            *dst = DesignMetrics {
                left,
                width: width as u32,
                right: width
                    .saturating_sub(left)
                    .saturating_sub(grid.fit(ink_width, false)),
                top,
                height: height as u32,
                bottom: height
                    .saturating_sub(origin)
                    .saturating_add(grid.fit(bounds.y_min - radius, true)),
                origin_y: origin,
            }
        }
        Ok(())
    }
    pub(super) fn validate_glyphs(&self, ids: &[u16], len: usize) -> Result<()> {
        if len < ids.len() {
            return Err(Error::INSUFFICIENT_BUFFER);
        }
        if ids
            .iter()
            .any(|&id| u32::from(id) >= self.metrics().glyph_count)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}
