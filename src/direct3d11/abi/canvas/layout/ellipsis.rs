//! An ellipsis owns its shaped run and metrics, independent of later edits to
//! the source format. Its identity can be published as an IDWriteInlineObject.
use super::*;

pub(in super::super::super) struct Ellipsis {
    pub(super) layout: dw::TextLayout,
    pub(super) metrics: [f32; 3],
}
impl Ellipsis {
    pub(super) fn new(factory: &dw::Factory, mut format: TextFormat) -> Result<Self> {
        format.trimming = None;
        format.alignment = Alignment::Leading;
        format.paragraph_alignment = Alignment::Leading;
        format.wrapping = Wrapping::NoWrap;
        format.vertical_flow = None;
        format.bottom_to_top = false;
        format.rtl = false;
        let mut layout = factory.text_layout(&[0x2026], &format, 0., 0.)?;
        let metrics = {
            let line = layout.lines().next().ok_or(dw::Error::NO_FONT)?;
            [line.width, line.height, line.baseline]
        };
        layout.reflow(&format, [metrics[0], metrics[1]])?;
        Ok(Self { layout, metrics })
    }
    pub(in super::super) fn call(
        &self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => {
                if a[1] == 0 {
                    return Err(POINTER);
                }
                let origin = [a.u32(2), a.u32(3)].map(f32::from_bits);
                let mut renderer = host.dwrite_renderer(a[0], a[1])?;
                let mut painter = InlinePainter {
                    renderer: &mut *renderer,
                    sideways: a[4] != 0,
                    rtl: a[5] != 0,
                    effect: (a[6] != 0).then_some(a[6]),
                };
                self.layout.draw(origin, &mut painter)?;
                Ok(0)
            }
            4 => {
                let [w, h, b] = self.metrics.map(f32::to_bits);
                memory::bytes(
                    host,
                    a[0],
                    [w, h, b, 1].map(u32::to_le_bytes).as_flattened(),
                )
            }
            5 => {
                let overhang = self.layout.overhang_metrics()?;
                memory::bytes(
                    host,
                    a[0],
                    [overhang.left, overhang.top, overhang.right, overhang.bottom]
                        .map(f32::to_le_bytes)
                        .as_flattened(),
                )
            }
            6 => pair(host, a[0], a[1], [0; 2]),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}

struct InlinePainter<'a> {
    renderer: &'a mut dyn dw::TextRenderer,
    sideways: bool,
    rtl: bool,
    effect: Option<u64>,
}
impl dw::TextRenderer for InlinePainter<'_> {
    fn pixels_per_dip(&mut self) -> dw::Result<Option<f32>> {
        self.renderer.pixels_per_dip()
    }
    fn draw_glyph_run(
        &mut self,
        origin: [f32; 2],
        run: &dw::GlyphRun,
        desc: &dw::RunDescription<'_>,
    ) -> dw::Result<()> {
        let desc = dw::RunDescription {
            effect: self.effect,
            ..*desc
        };
        if !self.sideways && !self.rtl {
            return self.renderer.draw_glyph_run(origin, run, &desc);
        }
        let mut run = run.clone();
        run.sideways = self.sideways;
        run.bidi_level = u8::from(self.rtl);
        self.renderer.draw_glyph_run(origin, &run, &desc)
    }
}
