//! DirectWrite owns positioning. Only the target resolves host effects into brushes.
use super::*;
use crate::directwrite::{
    self as dw, Decoration, InlineObject, TextFormat, TextLayout, TextRenderer,
};

pub trait TextEffects {
    fn palette(&self) -> Option<u32> {
        None
    }

    fn svg_glyph_style(&self) -> Option<&SvgGlyphStyle> {
        None
    }
    fn snap_baseline(&self) -> bool {
        true
    }
    fn snap_color_bitmaps(&self) -> bool {
        true
    }

    fn brush(&mut self, _effect: u64) -> Option<Brush> {
        None
    }
    fn draw_inline(
        &mut self,
        _target: &mut RenderTarget,
        _origin: Point,
        _object: &InlineObject,
        _effect: Option<u64>,
    ) -> Result<()> {
        Err(Error::UNSUPPORTED)
    }
}

struct DefaultEffects(Option<u32>);
impl TextEffects for DefaultEffects {
    fn palette(&self) -> Option<u32> {
        self.0
    }
}

struct Painter<'a, T> {
    target: &'a mut RenderTarget,
    default: &'a Brush,
    effects: &'a mut T,
}

impl<T: TextEffects> Painter<'_, T> {
    fn brush(&mut self, token: Option<u64>) -> Brush {
        token
            .and_then(|id| self.effects.brush(id))
            .unwrap_or_else(|| self.default.clone())
    }
    fn check(&mut self) -> dw::Result<()> {
        if self.target.drawing() {
            Ok(())
        } else {
            Err(dw::Error::INVALID_ARGUMENT)
        }
    }
}

impl<T: TextEffects> TextRenderer for Painter<'_, T> {
    fn pixels_per_dip(&mut self) -> dw::Result<Option<f32>> {
        if !self.effects.snap_baseline() {
            return Ok(None);
        }
        let [_, xy, yx, yy, _, ty] = self.target.transform().0;
        Ok((xy == 0. && yx == 0. && ty == ty.round() && yy > 0.).then_some(yy))
    }
    fn draw_glyph_run(
        &mut self,
        origin: Point,
        run: &dw::GlyphRun,
        desc: &dw::RunDescription<'_>,
    ) -> dw::Result<()> {
        let brush = self.brush(desc.effect);
        let transform = self.target.state.transform;
        if desc.vertical {
            let [x, y] = origin;
            let direction = if desc.counter_clockwise { -1. } else { 1. };
            self.target.set_transform(
                Matrix([
                    0.,
                    direction,
                    -direction,
                    0.,
                    x + direction * y,
                    y - direction * x,
                ])
                .then(transform),
            );
        }
        if let Some(palette) = self.effects.palette() {
            self.target.draw_styled_color_glyph_run(
                origin,
                run,
                &brush,
                palette,
                self.effects.svg_glyph_style(),
                self.effects.snap_color_bitmaps(),
            );
        } else {
            self.target.draw_glyph_run(origin, run, &brush);
        }
        if desc.vertical {
            self.target.set_transform(transform);
        }
        self.check()
    }
    fn draw_decoration(&mut self, [x, y]: Point, decoration: &Decoration) -> dw::Result<()> {
        let brush = self.brush(decoration.effect);
        if decoration.vertical {
            let right = x - decoration.offset;
            self.target.fill_rectangle(
                [right - decoration.thickness, y, right, y + decoration.width],
                &brush,
            );
            return self.check();
        }
        let y = y + decoration.offset;
        self.target.fill_rectangle(
            [x, y, x + decoration.width, y + decoration.thickness],
            &brush,
        );
        self.check()
    }
    fn draw_inline_object(
        &mut self,
        origin: Point,
        object: &InlineObject,
        effect: Option<u64>,
    ) -> dw::Result<()> {
        self.effects
            .draw_inline(self.target, origin, object, effect)
            .map_err(|e| dw::Error(e.0))?;
        self.check()
    }
}

impl RenderTarget {
    pub fn draw_text_layout_with(
        &mut self,
        origin: Point,
        layout: &TextLayout,
        brush: &Brush,
        effects: &mut impl TextEffects,
    ) {
        if !self.drawing() {
            return;
        }
        if let Err(e) = layout.draw(
            origin,
            &mut Painter {
                target: self,
                default: brush,
                effects,
            },
        ) {
            self.fail(e.into());
        }
    }
    pub fn draw_text_layout(&mut self, origin: Point, layout: &TextLayout, brush: &Brush) {
        self.draw_text_layout_with(origin, layout, brush, &mut DefaultEffects(None))
    }
    pub fn draw_color_text_layout(
        &mut self,
        origin: Point,
        layout: &TextLayout,
        brush: &Brush,
        palette: u32,
    ) {
        self.draw_text_layout_with(origin, layout, brush, &mut DefaultEffects(Some(palette)))
    }
    pub fn draw_text(
        &mut self,
        factory: &dw::Factory,
        text: &[u16],
        format: &TextFormat,
        [l, t, r, b]: Rect,
        brush: &Brush,
    ) {
        if !self.active() {
            return;
        }
        match factory.text_layout(text, format, r - l, b - t) {
            Ok(layout) => self.draw_text_layout([l, t], &layout, brush),
            Err(e) => self.fail(e.into()),
        }
    }
}
