//! Ink extents follow the same positions as Draw, independent of clipping,
//! pixel snapping and the logical widths used for hit testing.
use super::*;
use skrifa::{GlyphId, MetadataProvider, instance::Size};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OverhangMetrics {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Default)]
struct Ink(Option<[f32; 4]>);
impl Ink {
    fn include(&mut self, [left, top, right, bottom]: [f32; 4]) {
        if left >= right || top >= bottom {
            return;
        }
        self.0 = Some(match self.0 {
            Some([l, t, r, b]) => [l.min(left), t.min(top), r.max(right), b.max(bottom)],
            None => [left, top, right, bottom],
        })
    }
}
impl TextRenderer for Ink {
    fn draw_glyph_run(
        &mut self,
        [mut x, y]: [f32; 2],
        run: &GlyphRun,
        desc: &RunDescription<'_>,
    ) -> Result<()> {
        let origin = [x, y];
        let font = run.face.font_ref();
        let metrics = font.glyph_metrics(Size::new(run.em_size), run.face.location());
        let rtl = run.bidi_level & 1 != 0;
        for glyph in &run.glyphs {
            if rtl {
                x -= glyph.advance;
            }
            let advance = glyph.offset.advance_offset;
            let u = x + if rtl { -advance } else { advance };
            let v = y - glyph.offset.ascender_offset;
            if !rtl {
                x += glyph.advance;
            }
            if let Some(b) = metrics.bounds(GlyphId::new(glyph.id.into())) {
                let transform = |mut x: f32, mut y: f32| {
                    if run.sideways {
                        (x, y) = (y, -x);
                    }
                    if desc.counter_clockwise {
                        [
                            origin[0] + (v + y - origin[1]),
                            origin[1] - (u + x - origin[0]),
                        ]
                    } else if desc.vertical {
                        [
                            origin[0] - (v + y - origin[1]),
                            origin[1] + u + x - origin[0],
                        ]
                    } else {
                        [u + x, v + y]
                    }
                };
                let [l, t] = transform(b.x_min, -b.y_max);
                let [r, b] = transform(b.x_max, -b.y_min);
                self.include([l.min(r), t.min(b), l.max(r), t.max(b)]);
            }
        }
        Ok(())
    }
    fn draw_decoration(&mut self, [x, y]: [f32; 2], d: &Decoration) -> Result<()> {
        if d.vertical {
            self.include([x - d.offset - d.thickness, y, x - d.offset, y + d.width]);
        } else {
            self.include([x, y + d.offset, x + d.width, y + d.offset + d.thickness]);
        }
        Ok(())
    }
    fn draw_inline_object(
        &mut self,
        [x, y]: [f32; 2],
        obj: &InlineObject,
        _: Option<u64>,
    ) -> Result<()> {
        self.include([x, y, x + obj.width, y + obj.height]);
        Ok(())
    }
}

impl TextLayout {
    pub fn overhang_metrics(&self) -> Result<OverhangMetrics> {
        *self.ink.get_or_init(|| {
            let mut ink = Ink::default();
            self.draw([0.; 2], &mut ink)?;
            Ok(ink
                .0
                .map_or_else(OverhangMetrics::default, |[l, t, r, b]| OverhangMetrics {
                    left: -l,
                    top: -t,
                    right: r - self.bounds()[0],
                    bottom: b - self.bounds()[1],
                }))
        })
    }
}
