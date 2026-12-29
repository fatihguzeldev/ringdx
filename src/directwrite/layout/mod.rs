//! Layout keeps text and style intervals separately from prepared paragraphs.
//! Editing an interval rebuilds its paragraphs and repositions subsequent lines.
use super::*;
use std::{ops::Range, rc::Rc};
mod vertical;
pub use vertical::VerticalFlow;
mod spacing;
pub use spacing::{CharacterSpacing, FontLineGapUsage, LineSpacing};
mod ink;
pub use ink::OverhangMetrics;
mod hit;
mod prepare;
pub use hit::Hit;
pub use prepare::ClusterMetrics;
use prepare::{Line, Paragraph};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Leading,
    Trailing,
    Center,
    Justified,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wrapping {
    #[default]
    Wrap,
    NoWrap,
    EmergencyBreak,
    WholeWord,
    Character,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trimming {
    Character(InlineObject),
    Word(InlineObject),
}
impl Trimming {
    fn sign(self) -> InlineObject {
        match self {
            Self::Character(s) | Self::Word(s) => s,
        }
    }
}
#[derive(Clone, Debug)]
pub struct TextStyle {
    pub face: FontFace,
    pub em_size: f32,
    pub locale: Rc<str>,
    pub typography: Typography,
    /// Requested tag order survives fallback even if a selected face ignores a tag.
    pub font_axes: Rc<[FontAxisValue]>,
    pub spacing: CharacterSpacing,
    pub underline: bool,
    pub strikethrough: bool,
    pub effect: Option<u64>,
    pub inline_object: Option<InlineObject>,
}
impl TextStyle {
    fn validate(&self) -> Result<()> {
        if !self.em_size.is_finite()
            || self.em_size <= 0.
            || self.locale.is_empty()
            || self.font_axes.iter().any(|(_, v)| !v.is_finite())
            || !self.spacing.valid()
            || self.inline_object.is_some_and(|x| !x.valid())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct TextFormat {
    pub style: TextStyle,
    pub collection: FontCollection,
    pub fallback: Option<FontFallback>,
    pub family: Rc<str>,
    pub attributes: FontAttributes,
    pub rtl: bool,
    pub vertical_flow: Option<VerticalFlow>,
    /// Vertical reading direction for columns, or line flow for horizontal rows.
    pub bottom_to_top: bool,
    pub stacked: bool,
    pub alignment: Alignment,
    pub paragraph_alignment: Alignment,
    pub wrapping: Wrapping,
    pub last_line_wrapping: bool,
    pub optical_alignment: bool,
    pub automatic_optical_size: bool,
    pub tab_stop: f32,
    pub line_spacing: LineSpacing,
    pub leading_before: f32,
    pub font_line_gap_usage: FontLineGapUsage,
    pub trimming: Option<Trimming>,
    /// Keep the suffix beginning at the specified delimiter counted from the end.
    pub trimming_delimiter: Option<(char, u32)>,
    pub measuring_mode: MeasuringMode,
    pub number_substitution: NumberSubstitution,
}
impl TextFormat {
    fn validate_bounds(&self, width: f32, height: f32) -> Result<()> {
        self.style.validate()?;
        self.line_spacing.validate()?;
        if ![width, height]
            .into_iter()
            .all(|d| d.is_finite() && d >= 0.)
            || !(0. ..=1.).contains(&self.leading_before)
            || self.paragraph_alignment == Alignment::Justified
            || !self.tab_stop.is_finite()
            || self.tab_stop <= 0.
            || self.trimming.is_some_and(|s| !s.sign().valid())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub fn new(face: FontFace, em_size: f32, locale: &str) -> Result<Self> {
        let style = TextStyle {
            face,
            em_size,
            locale: locale.into(),
            typography: Default::default(),
            font_axes: Default::default(),
            spacing: Default::default(),
            underline: false,
            strikethrough: false,
            effect: None,
            inline_object: None,
        };
        style.validate()?;
        Ok(Self {
            style,
            collection: Default::default(),
            fallback: None,
            family: "".into(),
            attributes: Default::default(),
            rtl: false,
            vertical_flow: None,
            bottom_to_top: false,
            stacked: false,
            alignment: Default::default(),
            paragraph_alignment: Default::default(),
            wrapping: Default::default(),
            last_line_wrapping: true,
            optical_alignment: false,
            automatic_optical_size: false,
            tab_stop: 4. * em_size,
            line_spacing: Default::default(),
            leading_before: 0.,
            font_line_gap_usage: Default::default(),
            trimming: None,
            trimming_delimiter: None,
            measuring_mode: Default::default(),
            number_substitution: Default::default(),
        })
    }
}
impl Factory {
    pub fn text_format(
        &self,
        family: &str,
        attributes: FontAttributes,
        em_size: f32,
        locale: &str,
    ) -> Result<TextFormat> {
        self.text_format_for_model(
            FamilyModel::WeightStretchStyle,
            family,
            attributes,
            em_size,
            locale,
        )
    }
    pub fn text_format_for_model(
        &self,
        model: FamilyModel,
        family: &str,
        attributes: FontAttributes,
        em_size: f32,
        locale: &str,
    ) -> Result<TextFormat> {
        let collection = self.system_collection().regroup(model)?;
        let face = collection.face(family, attributes).or_else(|_| {
            collection
                .fallback(locale)
                .next()
                .cloned()
                .ok_or(Error::NO_FONT)
        })?;
        Ok(TextFormat {
            collection,
            family: family.into(),
            attributes,
            ..TextFormat::new(face, em_size, locale)?
        })
    }
    pub fn text_layout(
        &self,
        text: &[u16],
        format: &TextFormat,
        width: f32,
        height: f32,
    ) -> Result<TextLayout> {
        TextLayout::new(self.text_analyzer(), text, format, width, height)
    }
}
#[derive(Clone, Debug)]
pub struct LineMetrics {
    pub range: Range<usize>,
    pub trailing_whitespace_length: usize,
    pub newline_length: usize,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub width_including_trailing_whitespace: f32,
    pub baseline: f32,
    pub height: f32,
    pub trimmed: bool,
    pub leading_before: f32,
    pub leading_after: f32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub width_including_trailing_whitespace: f32,
    pub height: f32,
    pub line_count: usize,
}
/// The requested family and attributes can differ from the closest face.
/// Retain both so further edits and explicit fallback use the request.
#[derive(Clone)]
pub(crate) struct FontSelection {
    remote: Option<(Rc<dyn RemoteFace>, Option<FontFace>, u64)>,
    pub collection: FontCollection,
    pub family: Rc<str>,
    pub attributes: FontAttributes,
}
impl FontSelection {
    fn select_remote(&mut self) {
        self.remote = self
            .collection
            .remote(&self.family, self.attributes)
            .and_then(|r| {
                let meta = r.source().metadata().ok()?;
                let face = r.face().ok();
                if face.is_none() {
                    // Shaping needs the complete validated font. The queue subtracts
                    // already local fragments and merges requests before admission.
                    let _ = r.downloads().enqueue(r.source(), 0, meta.size);
                }
                Some((r, face, meta.validator))
            });
    }
    pub(super) fn preferred(&self) -> Option<&FontFace> {
        self.remote.as_ref()?.1.as_ref()
    }
}
#[derive(Clone)]
struct Interval {
    font: Rc<FontSelection>,
    range: Range<usize>,
    style: Rc<TextStyle>,
}
#[derive(Clone)]
struct Placed {
    metrics: LineMetrics,
    line: Rc<Line>,
}
#[derive(Clone)]
pub struct TextLayout {
    analyzer: TextAnalyzer,
    text: Rc<[u16]>,
    format: TextFormat,
    width: f32,
    height: f32,
    styles: Vec<Interval>,
    paragraphs: Vec<Rc<Paragraph>>,
    lines: Vec<Placed>,
    metrics: TextMetrics,
    ink: std::cell::OnceCell<Result<OverhangMetrics>>,
}

impl TextLayout {
    fn new(
        analyzer: TextAnalyzer,
        text: &[u16],
        format: &TextFormat,
        width: f32,
        height: f32,
    ) -> Result<Self> {
        format.validate_bounds(width, height)?;
        let [width, height] = format.axes([width, height]);
        let mut layout = Self {
            analyzer,
            text: text.into(),
            format: format.clone(),
            width,
            height,
            styles: vec![Interval {
                font: Rc::new(FontSelection {
                    remote: None,
                    collection: format.collection.clone(),
                    family: format.family.clone(),
                    attributes: format.attributes,
                }),
                range: 0..text.len(),
                style: Rc::new(format.style.clone()),
            }],
            paragraphs: Vec::new(),
            lines: Vec::new(),
            metrics: TextMetrics::default(),
            ink: Default::default(),
        };
        if !text.is_empty() {
            Rc::make_mut(&mut layout.styles[0].font).select_remote();
        }
        let mut start = 0;
        let mut i = 0;
        while i < text.len() {
            let unit = text[i];
            i += 1;
            if matches!(unit, 10..=13 | 0x85 | 0x2028 | 0x2029) {
                if unit == 13 && text.get(i) == Some(&10) {
                    i += 1;
                }
                layout.paragraphs.push(Rc::new(layout.prepare(start..i)?));
                start = i;
            }
        }
        layout
            .paragraphs
            .push(Rc::new(layout.prepare(start..text.len())?));
        layout.position()?;
        Ok(layout)
    }
    /// Publish a new layout snapshot only when selected remote coverage
    /// changed. Captured runs and layouts already being drawn keep their face.
    pub(crate) fn refreshed(&self) -> Result<Option<Self>> {
        let mut next = None;
        for interval in &self.styles {
            let Some((reference, face, validator)) = &interval.font.remote else {
                continue;
            };
            let source = reference.source();
            if source.metadata().is_ok_and(|m| m.validator == *validator)
                && (source.locality()? == 2) == face.is_some()
            {
                continue;
            }
            let layout = next.get_or_insert_with(|| self.clone());
            layout.edit_font(interval.range.clone(), |_| {})?;
        }
        Ok(next)
    }
    pub(crate) fn attachments(&self) -> impl Iterator<Item = u64> + '_ {
        self.styles.iter().flat_map(|interval| {
            let style = &interval.style;
            style
                .effect
                .into_iter()
                .chain(style.inline_object.map(|o| o.id))
        })
    }

    pub fn text(&self) -> &[u16] {
        &self.text
    }
    pub fn metrics(&self) -> TextMetrics {
        let mut m = self.metrics;
        if self.format.vertical_flow.is_some() {
            std::mem::swap(&mut m.width, &mut m.height);
            m.width_including_trailing_whitespace = m.width;
        }
        m
    }
    pub fn lines(&self) -> impl ExactSizeIterator<Item = &LineMetrics> {
        self.lines.iter().map(|l| &l.metrics)
    }
    fn interval(&self, position: usize) -> &Interval {
        &self.styles[self
            .styles
            .partition_point(|i| i.range.end <= position)
            .min(self.styles.len() - 1)]
    }
    pub fn style_at(&self, position: usize) -> Result<(&TextStyle, Range<usize>)> {
        if position > self.text.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let interval = self.interval(position);
        Ok((&interval.style, interval.range.clone()))
    }
    pub(crate) fn font_at(&self, position: usize) -> Result<(&FontSelection, Range<usize>)> {
        let (_, range) = self.style_at(position)?;
        Ok((&self.interval(position).font, range))
    }
    pub(crate) fn edit_font(
        &mut self,
        range: Range<usize>,
        edit: impl Fn(&mut FontSelection),
    ) -> Result<()> {
        self.edit_intervals(range, |old| {
            let mut font = (*old.font).clone();
            edit(&mut font);
            font.select_remote();
            let mut style = (*old.style).clone();
            style.face = font
                .collection
                .face(&font.family, font.attributes)
                .or_else(|_| {
                    font.collection
                        .fallback(&style.locale)
                        .next()
                        .cloned()
                        .ok_or(Error::NO_FONT)
                })?;
            Ok((Rc::new(style), Rc::new(font)))
        })
    }
    pub fn set_font_axis_values(
        &mut self,
        range: Range<usize>,
        axes: Rc<[FontAxisValue]>,
    ) -> Result<()> {
        self.edit_style(range, |old| {
            Rc::new(TextStyle {
                font_axes: axes.clone(),
                ..old.clone()
            })
        })
    }
    pub fn font_axis_values(&self, position: usize) -> Result<(&[FontAxisValue], Range<usize>)> {
        let (style, mut range) = self.style_at(position)?;
        let index = self
            .styles
            .partition_point(|s| s.range.end <= position)
            .min(self.styles.len() - 1);
        for other in self.styles[..index]
            .iter()
            .rev()
            .take_while(|s| s.style.font_axes == style.font_axes)
        {
            range.start = other.range.start;
        }
        for other in self.styles[index + 1..]
            .iter()
            .take_while(|s| s.style.font_axes == style.font_axes)
        {
            range.end = other.range.end;
        }
        Ok((&style.font_axes, range))
    }

    pub fn set_style(&mut self, range: Range<usize>, style: TextStyle) -> Result<()> {
        style.validate()?;
        let style = Rc::new(style);
        self.edit_style(range, |_| style.clone())
    }
    pub(crate) fn edit_style(
        &mut self,
        range: Range<usize>,
        mut edit: impl FnMut(&TextStyle) -> Rc<TextStyle>,
    ) -> Result<()> {
        self.edit_intervals(range, |old| Ok((edit(&old.style), old.font.clone())))
    }
    fn edit_intervals(
        &mut self,
        range: Range<usize>,
        mut edit: impl FnMut(&Interval) -> Result<(Rc<TextStyle>, Rc<FontSelection>)>,
    ) -> Result<()> {
        if range.start > range.end || range.end > self.text.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if range.is_empty() {
            return Ok(());
        }
        let mut next = self.clone();
        let first = self.styles.partition_point(|s| s.range.end <= range.start);
        let end = self.styles.partition_point(|s| s.range.start < range.end);
        let old_first = &self.styles[first];
        let old_last = &self.styles[end - 1];
        let mut replacement = Vec::with_capacity(3);
        if old_first.range.start < range.start {
            replacement.push(Interval {
                range: old_first.range.start..range.start,
                ..old_first.clone()
            });
        }
        for previous in &self.styles[first..end] {
            let (style, font) = edit(previous)?;
            style.validate()?;
            let stop = previous.range.end.min(range.end);
            if let Some(last) = replacement.last_mut()
                && Rc::ptr_eq(&last.style, &style)
                && Rc::ptr_eq(&last.font, &font)
            {
                last.range.end = stop;
            } else {
                replacement.push(Interval {
                    range: previous.range.start.max(range.start)..stop,
                    style,
                    font,
                });
            }
        }
        if old_last.range.end > range.end {
            replacement.push(Interval {
                range: range.end..old_last.range.end,
                ..old_last.clone()
            });
        }
        next.styles.splice(first..end, replacement);
        let begin = next
            .paragraphs
            .partition_point(|p| p.range.end <= range.start);
        for i in begin..next.paragraphs.len() {
            let p = next.paragraphs[i].range.clone();
            if p.start >= range.end {
                break;
            }
            next.paragraphs[i] = Rc::new(next.prepare(p)?);
        }
        next.position()?;
        *self = next;
        Ok(())
    }
    pub fn max_bidi_depth(&self) -> u32 {
        self.lines
            .iter()
            .flat_map(|placed| placed.line.hits.iter())
            .map(|h| u32::from(h.bidi_level) + 1)
            .max()
            .unwrap_or(1)
    }

    pub fn format(&self) -> &TextFormat {
        &self.format
    }

    pub fn bounds(&self) -> [f32; 2] {
        self.format.axes([self.width, self.height])
    }

    /// Refresh mutable inline objects without changing the text or range styles.
    /// Failed callbacks must leave the original measurements intact.
    pub fn invalidate_layout(
        &mut self,
        mut measure: impl FnMut(u64) -> Result<Option<[f32; 3]>>,
    ) -> Result<()> {
        let mut next = self.clone();
        let mut measured = std::collections::HashMap::new();
        let mut refresh = |object: &mut InlineObject| -> Result<()> {
            if object.id == 0 {
                return Ok(());
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = measured.entry(object.id) {
                entry.insert(measure(object.id)?);
            }
            if let Some([width, height, baseline]) = measured[&object.id] {
                *object = InlineObject {
                    id: object.id,
                    width,
                    height,
                    baseline,
                };
                if !object.valid() {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Ok(())
        };
        if let Some(Trimming::Character(sign) | Trimming::Word(sign)) = &mut next.format.trimming {
            refresh(sign)?
        }
        for interval in &mut next.styles {
            if interval.style.inline_object.is_some() {
                refresh(
                    Rc::make_mut(&mut interval.style)
                        .inline_object
                        .as_mut()
                        .unwrap(),
                )?;
            }
        }
        next.reflow(&next.format.clone(), next.bounds())?;
        *self = next;
        Ok(())
    }

    /// Paragraph-level edits preserve range styling. Publish only after every
    /// affected paragraph has been successfully reshaped.
    pub(crate) fn reflow(&mut self, format: &TextFormat, [width, height]: [f32; 2]) -> Result<()> {
        format.validate_bounds(width, height)?;
        let mut next = self.clone();
        [next.width, next.height] = format.axes([width, height]);
        next.format = format.clone();
        for i in 0..next.paragraphs.len() {
            let range = next.paragraphs[i].range.clone();
            next.paragraphs[i] = Rc::new(next.prepare(range)?);
        }
        next.position()?;
        *self = next;
        Ok(())
    }

    pub fn draw(
        &self,
        origin: [f32; 2],
        renderer: &mut (impl TextRenderer + ?Sized),
    ) -> Result<()> {
        if !origin.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let dpi = renderer.pixels_per_dip()?;
        if dpi.is_some_and(|v| !v.is_finite() || v <= 0.) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let vertical = self.format.vertical_flow.is_some();
        let map = |x, y| {
            let [u, v] = self.map_point([x, y]);
            let mut point = [origin[0] + u, origin[1] + v];
            let cross = usize::from(!vertical);
            if let Some(d) = dpi {
                point[cross] = (point[cross] * d).round() / d;
            }
            point
        };
        for placed in &self.lines {
            let metrics = &placed.metrics;
            let y = metrics.top + metrics.baseline;
            for span in &placed.line.spans {
                let x = metrics.left + span.left;
                let style = &span.style;
                if let Some(object) = span.inline {
                    renderer.draw_inline_object(
                        map(x, y - object.baseline),
                        &object,
                        style.effect,
                    )?;
                } else if let Some(run) = &span.run {
                    let counter_clockwise = vertical && self.format.bottom_to_top && !run.sideways;
                    let reverse = (run.bidi_level & 1 != 0) ^ counter_clockwise;
                    renderer.draw_glyph_run(
                        map(if reverse { x + span.width } else { x }, y),
                        run,
                        &RunDescription {
                            vertical,
                            counter_clockwise,
                            text: &self.text[span.range.clone()],
                            text_position: span.range.start,
                            cluster_map: &span.map,
                            locale: &style.locale,
                            effect: style.effect,
                            measuring_mode: self.format.measuring_mode,
                        },
                    )?;
                    let design = run.face.metrics();
                    let scale = run.em_size / f32::from(design.units_per_em);
                    for (strike, enabled, decoration) in [
                        (false, style.underline, design.underline),
                        (true, style.strikethrough, design.strikeout),
                    ] {
                        if enabled {
                            let offset = decoration.map_or(
                                if strike {
                                    -run.em_size * 0.3
                                } else {
                                    run.em_size * 0.1
                                },
                                |d| -d.offset * scale,
                            );
                            let thickness =
                                decoration.map_or(run.em_size / 16., |d| d.thickness * scale);
                            renderer.draw_decoration(
                                map(x, y),
                                &Decoration {
                                    vertical,
                                    width: span.width,
                                    offset,
                                    thickness,
                                    strikethrough: strike,
                                    effect: style.effect,
                                },
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
