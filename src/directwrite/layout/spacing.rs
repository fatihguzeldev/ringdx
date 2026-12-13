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
        self.apply_to(&mut shaped.run.glyphs, &shaped.properties)
    }
    pub(crate) fn apply_to(
        &self,
        glyphs: &mut [Glyph],
        properties: &[GlyphProperties],
    ) -> Result<()> {
        if !self.valid() || glyphs.len() != properties.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if *self == Self::default() {
            return Ok(());
        }
        let mut start = 0;
        while start < glyphs.len() {
            let mut end = start + 1;
            while end < glyphs.len() && !properties[end].cluster_start {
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
                if !g.offset.advance_offset.is_finite() {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            cluster[index].advance += delta;
            if !cluster[index].advance.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontLineGapUsage {
    #[default]
    Default,
    Disabled,
    Enabled,
}

/// Spacing is applied after the largest run and inline metrics are known.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineSpacing {
    #[default]
    Default,
    Uniform {
        height: f32,
        baseline: f32,
    },
    Proportional {
        height: f32,
        baseline: f32,
    },
}

impl LineSpacing {
    pub(crate) fn validate(self) -> Result<()> {
        match self {
            Self::Default => Ok(()),
            Self::Uniform { height, baseline } | Self::Proportional { height, baseline }
                if height > 0. && height.is_finite() && baseline >= 0. && baseline.is_finite() =>
            {
                Ok(())
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn resolve(
        self,
        natural_height: f32,
        natural_baseline: f32,
        leading_before: f32,
    ) -> (f32, f32) {
        match self {
            Self::Default => (natural_height, natural_baseline),
            Self::Uniform { height, baseline } => (height, baseline),
            Self::Proportional { height, baseline } => {
                // After scaling the baseline, distribute the remaining
                // leading. The legacy setter puts all of it below the line.
                let h = height * natural_height;
                let b = baseline * natural_baseline;
                let extra = h - b - (natural_height - natural_baseline);
                (h, b + leading_before * extra)
            }
        }
    }
}
