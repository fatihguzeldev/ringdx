use super::*;
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct CharacterSpacing {
    pub leading: f32,
    pub trailing: f32,
    pub minimum_advance: f32,
}
impl CharacterSpacing {
    pub(super) fn valid(self) -> bool {
        self.minimum_advance >= 0.
            && [self.leading, self.trailing, self.minimum_advance]
                .into_iter()
                .all(f32::is_finite)
    }
    pub(super) fn apply(&self, shaped: &mut ShapedRun) -> Result<()> {
        if *self == Self::default() {
            return Ok(());
        }
        let glyphs = &mut shaped.run.glyphs;
        let mut start = 0;
        while start < glyphs.len() {
            let mut end = start + 1;
            while end < glyphs.len() && !shaped.properties[end].cluster_start {
                end += 1;
            }
            let cluster = &mut glyphs[start..end];
            let width = cluster.iter().map(|g| g.advance).sum::<f32>();
            let expanded = width + self.leading + self.trailing;
            let extra = (self.minimum_advance - expanded).max(0.);
            let offset = self.leading + extra * 0.5;
            if !expanded.is_finite() || !extra.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            // The leading offset moves the base and all attached marks. Place
            // the change in advance on the final non-mark glyph only.
            let index = cluster.iter().rposition(|g| g.advance != 0.).unwrap_or(0);
            let delta = expanded + extra - width;
            for (i, g) in cluster.iter_mut().enumerate() {
                g.offset.advance_offset += offset - if i > index { delta } else { 0. };
            }
            cluster[index].advance += delta;
            start = end;
        }
        Ok(())
    }
}
impl TextLayout {
    pub fn set_character_spacing(
        &mut self,
        range: Range<usize>,
        spacing: CharacterSpacing,
    ) -> Result<()> {
        if !spacing.valid() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.edit_style(range, |old| {
            Rc::new(TextStyle {
                spacing,
                ..old.clone()
            })
        })
    }
    pub fn character_spacing(&self, position: usize) -> Result<(CharacterSpacing, Range<usize>)> {
        let (style, range) = self.style_at(position)?;
        Ok((style.spacing, range))
    }
    pub fn set_pair_kerning(&mut self, range: Range<usize>, enabled: bool) -> Result<()> {
        self.edit_style(range, |old| {
            let mut style = old.clone();
            style.typography.set_pair_kerning(enabled);
            Rc::new(style)
        })
    }
    pub fn pair_kerning(&self, position: usize) -> Result<(bool, Range<usize>)> {
        let (style, range) = self.style_at(position)?;
        Ok((style.typography.pair_kerning(), range))
    }
}
