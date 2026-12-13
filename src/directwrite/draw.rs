use super::{GlyphRun, MeasuringMode, Result};

pub struct RunDescription<'a> {
    pub vertical: bool,
    /// Rotated Latin runs read upward. Upright runs remain oriented normally.
    pub counter_clockwise: bool,
    pub text: &'a [u16],
    pub text_position: usize,
    pub cluster_map: &'a [u32],
    pub locale: &'a str,
    pub effect: Option<u64>,
    pub measuring_mode: MeasuringMode,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decoration {
    pub vertical: bool,
    pub width: f32,
    pub offset: f32,
    pub thickness: f32,
    pub strikethrough: bool,
    pub effect: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineObject {
    pub id: u64,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
}
impl InlineObject {
    pub(super) fn valid(self) -> bool {
        [self.width, self.height, self.baseline]
            .iter()
            .all(|&n| n.is_finite() && n >= 0.)
            && self.baseline <= self.height
    }
}
/// The caller owns effect and inline object handles. No renderer or borrowed
/// guest pointers survive a callback. A failing callback terminates the draw.
pub trait TextRenderer {
    fn pixels_per_dip(&mut self) -> Result<Option<f32>> {
        Ok(None)
    }
    fn draw_glyph_run(
        &mut self,
        baseline: [f32; 2],
        run: &GlyphRun,
        description: &RunDescription<'_>,
    ) -> Result<()>;
    fn draw_decoration(&mut self, _baseline: [f32; 2], _decoration: &Decoration) -> Result<()> {
        Ok(())
    }
    fn draw_inline_object(
        &mut self,
        _origin: [f32; 2],
        _object: &InlineObject,
        _effect: Option<u64>,
    ) -> Result<()> {
        Ok(())
    }
}
