use super::*;
use unicode_bidi::{Level, utf16::BidiInfo};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClusterMetrics {
    pub width: f32,
    pub length: usize,
    pub wrap_after: bool,
    pub whitespace: bool,
    pub newline: bool,
    pub soft_hyphen: bool,
    pub rtl: bool,
}
pub(super) struct Paragraph {
    pub range: Range<usize>,
    lines: Vec<Rc<Line>>,
    pieces: Vec<Piece>,
}
struct Source {
    script: Script,
    elongation: Option<Glyph>,
    style: Rc<TextStyle>,
    shaped: Option<ShapedRun>,
}
#[derive(Clone)]
struct Piece {
    source: Rc<Source>,
    range: Range<usize>,
    glyphs: Range<usize>,
    width: f32,
    level: u8,
    whitespace: bool,
    break_after: bool,
    tab: bool,
    newline: bool,
    inline: Option<InlineObject>,
    trimmed: bool,
}
pub(super) struct Span {
    pub style: Rc<TextStyle>,
    pub range: Range<usize>,
    pub left: f32,
    pub width: f32,
    pub run: Option<GlyphRun>,
    pub map: Vec<u32>,
    pub inline: Option<InlineObject>,
}
pub(super) struct Line {
    pieces: Range<usize>,
    pub(super) metrics: LineMetrics,
    pub spans: Vec<Span>,
    pub hits: Vec<Hit>,
    pub logical: Vec<usize>,
}

struct Group<'a> {
    info: &'a TextCluster,
    upright: bool,
    style: Rc<TextStyle>,
    face: FontFace,
    em_size: f32,
}
impl Group<'_> {
    fn separate(&self) -> bool {
        self.info.hard_break || self.info.tab || self.style.inline_object.is_some()
    }
    fn joins(&self, next: &Self) -> bool {
        if self.style.inline_object.is_some() {
            return self.style.inline_object == next.style.inline_object
                && !self.info.hard_break
                && !next.info.hard_break;
        }
        !self.separate()
            && !next.separate()
            && self.upright == next.upright
            && self.info.script == next.info.script
            && self.info.bidi_level == next.info.bidi_level
            && Rc::ptr_eq(&self.style, &next.style)
            && self.em_size == next.em_size
            && self.face.same_object(&next.face)
    }
}

impl TextLayout {
    /// Return shaped clusters in logical UTF-16 order, independently from
    /// reordering, line trimming, and decorations applied during drawing.
    pub fn clusters(&self) -> impl Iterator<Item = ClusterMetrics> + '_ {
        self.paragraphs
            .iter()
            .flat_map(|p| p.pieces.iter())
            .map(|piece| ClusterMetrics {
                width: piece.width,
                length: piece.range.len(),
                wrap_after: piece.break_after,
                whitespace: piece.whitespace,
                newline: piece.newline,
                soft_hyphen: self.text[piece.range.start] == 0xad,
                rtl: piece.level & 1 != 0,
            })
    }
    pub fn minimum_width(&self) -> f32 {
        let (mut total, mut minimum) = (0f32, 0f32);
        for cluster in self.clusters() {
            total += cluster.width;
            if !cluster.whitespace {
                minimum = minimum.max(total);
            }
            if cluster.wrap_after {
                total = 0.;
            }
        }
        minimum
    }
    fn itemize(&self, range: Range<usize>) -> Result<Vec<Piece>> {
        let offset = range.start;
        let mut text = self.text[range].to_vec();
        self.format.number_substitution.apply(
            &mut text,
            &self.format.style.locale,
            self.format.rtl,
        )?;
        let clusters = analyze_text(&text, self.format.rtl);
        let groups = clusters
            .iter()
            .map(|info| {
                let interval = self.interval(offset + info.range.start);
                let style = interval.style.clone();
                let (face, em_size) =
                    self.format
                        .resolve(&style, &interval.font, &text[info.range.clone()]);
                Group {
                    upright: self.format.upright(&text[info.range.clone()]),
                    info,
                    style,
                    face,
                    em_size,
                }
            })
            .collect::<Vec<_>>();
        let mut pieces = Vec::with_capacity(groups.len());
        let mut i = 0;
        while i < groups.len() {
            let g = &groups[i];
            let mut end = i + 1;
            while end < groups.len() && g.joins(&groups[end]) {
                end += 1;
            }
            let start = g.info.range.start;
            let finish = groups[end - 1].info.range.end;
            let level = g.info.bidi_level;
            let style = g.style.clone();
            let face = g.face.layout_instance(
                &style.font_axes,
                self.format
                    .automatic_optical_size
                    .then_some(g.em_size * 0.75),
            )?;
            let shaped = if g.separate() {
                None
            } else {
                let mut shaped = self.analyzer.shape_axis(
                    &face,
                    &text[start..finish],
                    RunOptions {
                        em_size: g.em_size,
                        locale: &style.locale,
                        typography: &style.typography,
                        script: g.info.script,
                        bidi_level: level,
                        measuring_mode: self.format.measuring_mode,
                    },
                    g.upright,
                )?;
                style.spacing.apply(&mut shaped)?;
                Some(shaped)
            };
            let source = Rc::new(Source {
                script: g.info.script,
                elongation: if self.format.alignment == Alignment::Justified
                    && !g.upright
                    && shaped.is_some()
                {
                    self.analyzer
                        .elongation(Some(&face), g.info.script, g.em_size)?
                } else {
                    None
                },
                style: style.clone(),
                shaped,
            });
            while i < end {
                let current = &clusters[i];
                let inline = style.inline_object.filter(|_| !current.hard_break);
                let mut j = if inline.is_some() { end } else { i + 1 };
                let mut glyphs = 0..0;
                let mut width = inline.map_or(0., |o| o.width);
                if let Some(shaped) = &source.shaped {
                    let base = shaped.cluster_map[current.range.start - start];
                    while j < end && shaped.cluster_map[clusters[j].range.start - start] == base {
                        j += 1;
                    }
                    let stop = if j == end {
                        shaped.run.glyphs.len()
                    } else {
                        shaped.cluster_map[clusters[j].range.start - start] as usize
                    };
                    glyphs = base as usize..stop;
                    width = shaped.run.glyphs[glyphs.clone()]
                        .iter()
                        .map(|g| g.advance)
                        .sum();
                }
                let tail = &clusters[j - 1];
                pieces.push(Piece {
                    source: source.clone(),
                    range: offset + current.range.start..offset + tail.range.end,
                    glyphs,
                    width,
                    level,
                    whitespace: current.whitespace && inline.is_none(),
                    break_after: tail.break_after,
                    tab: current.tab && inline.is_none(),
                    newline: current.hard_break,
                    inline,
                    trimmed: false,
                });
                i = j;
            }
        }
        Ok(pieces)
    }

    pub(super) fn prepare(&self, range: Range<usize>) -> Result<Paragraph> {
        let mut pieces = self.itemize(range.clone())?;
        let mut lines = Vec::new();
        let mode = self.format.wrapping;
        let mut start = 0;
        loop {
            let mut width = 0.;
            let mut end = start;
            let mut legal = start;
            while end < pieces.len() {
                let piece = &mut pieces[end];
                if piece.tab {
                    piece.width = self.format.tab_stop - width % self.format.tab_stop;
                }
                let next = width + piece.width;
                if mode != Wrapping::NoWrap && next > self.width && end > start && !piece.whitespace
                {
                    if legal > start {
                        end = legal;
                        break;
                    }
                    if mode != Wrapping::WholeWord {
                        break;
                    }
                }
                width = next;
                end += 1;
                if piece.break_after || mode == Wrapping::Character {
                    legal = end;
                }
            }
            let justify = self.format.alignment == Alignment::Justified && end < pieces.len();
            let slice = &mut pieces[start..end];
            if justify {
                self.justify_line(slice)?;
            }
            lines.push(Rc::new(self.line(
                slice,
                start..end,
                range.start,
                None,
                false,
            )?));
            if end == pieces.len() {
                break;
            }
            start = end;
        }
        Ok(Paragraph {
            range,
            lines,
            pieces,
        })
    }

    fn justify_line(&self, pieces: &mut [Piece]) -> Result<()> {
        let Some(last) = pieces.iter().rposition(|p| !p.whitespace) else {
            return Ok(());
        };
        let pieces = &mut pieces[..=last];
        let widths: Vec<_> = pieces.iter().map(|p| p.width).collect();
        if widths.iter().sum::<f32>() >= self.width {
            return Ok(());
        }
        let mut opportunities = Vec::new();
        let mut previous = None;
        opportunities
            .try_reserve_exact(pieces.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for (i, piece) in pieces.iter().enumerate() {
            let source = &piece.source;
            let Some(shaped) = &source.shaped else {
                opportunities.push(Default::default());
                continue;
            };
            let props = match previous {
                Some((script, props)) if source.script == script => props,
                _ => {
                    let props = TextAnalyzer::script_properties(source.script);
                    previous = Some((source.script, props));
                    props
                }
            };
            let properties = &shaped.properties[piece.glyphs.clone()];
            let class = properties
                .iter()
                .rev()
                .find(|p| p.justification != justification::Class::None)
                .map_or(justification::Class::None, |p| p.justification);
            opportunities.push(justification::Opportunity::cluster(
                class,
                props,
                shaped.run.em_size,
                source.elongation,
                i == last,
            ));
        }
        let adjusted = justification::distribute(self.width, &widths, &opportunities)?;
        for (piece, advance) in pieces.iter_mut().zip(adjusted) {
            piece.width = advance;
        }
        Ok(())
    }

    fn line(
        &self,
        raw: &[Piece],
        indices: Range<usize>,
        empty: usize,
        hidden: Option<usize>,
        final_visible: bool,
    ) -> Result<Line> {
        let mut pieces = raw.to_vec();
        // A height-limited layout may join previously wrapped rows. The
        // replacement final line uses natural cluster widths before trimming.
        if final_visible && self.format.alignment == Alignment::Justified {
            for piece in &mut pieces {
                if let Some(run) = &piece.source.shaped {
                    piece.width = run.run.glyphs[piece.glyphs.clone()]
                        .iter()
                        .map(|g| g.advance)
                        .sum();
                }
            }
        }
        let mut total = pieces.iter().map(|p| p.width).sum::<f32>();
        let mut trimmed = false;
        if let Some(trim) = self.format.trimming
            && (hidden.is_some() || total > self.width)
            && let Some(last) = raw.last()
        {
            let sign = trim.sign();
            // Reserve the entire path suffix before trimming the prefix. Split
            // only at cluster boundaries and keep the suffix's original hits.
            let suffix = if hidden.is_none()
                && let Some((delimiter, count)) = self.format.trimming_delimiter
                && count > 0
            {
                let mut encoded = [0; 2];
                let needle = delimiter.encode_utf16(&mut encoded);
                let mut remaining = count;
                let mut needed = sign.width;
                let mut split = pieces.len();
                for (i, piece) in pieces.iter().enumerate().rev() {
                    needed += piece.width;
                    if needed > self.width {
                        break;
                    }
                    if self.text[piece.range.clone()].starts_with(needle) {
                        remaining -= 1;
                        if remaining == 0 {
                            split = i;
                            break;
                        }
                    }
                }
                pieces.split_off(split)
            } else {
                Vec::new()
            };
            while let Some(end) = pieces.last() {
                if !end.newline
                    && total + sign.width <= self.width
                    && (!matches!(trim, Trimming::Word(_)) || end.break_after)
                {
                    break;
                }
                total -= end.width;
                pieces.pop();
            }
            let start = pieces.last().map_or(raw[0].range.start, |p| p.range.end);
            let mut mark = last.clone();
            mark.range = start
                ..suffix.first().map_or_else(
                    || hidden.unwrap_or(last.range.end),
                    |piece| piece.range.start,
                );
            mark.inline = Some(sign);
            mark.width = sign.width;
            mark.newline = false;
            mark.whitespace = false;
            mark.trimmed = true;
            mark.level = u8::from(self.format.rtl);
            total += sign.width;
            pieces.push(mark);
            pieces.extend(suffix);
            trimmed = true;
        }
        let range = pieces.first().map_or(empty..empty, |p| {
            p.range.start..pieces.last().unwrap().range.end
        });
        let newline_length = pieces
            .last()
            .filter(|p| p.newline)
            .map_or(0, |p| p.range.len());
        let mut trailing_whitespace_length = 0;
        let mut width = total;
        for piece in pieces.iter_mut().rev().take_while(|p| p.whitespace) {
            trailing_whitespace_length += piece.range.len();
            width -= piece.width;
            piece.level = u8::from(self.format.rtl);
        }
        let mut baseline = 0f32;
        let mut descender = 0f32;
        let include = |face: &FontFace, em: f32| {
            let m = face.metrics();
            let scale = em / f32::from(m.units_per_em);
            let gap = if self.format.font_line_gap_usage == FontLineGapUsage::Disabled {
                0.
            } else {
                m.leading
            };
            (m.ascent * scale, (-m.descent + gap).max(0.) * scale)
        };
        if pieces.is_empty() {
            let style = &self.format.style;
            let face = style.face.layout_instance(
                &style.font_axes,
                self.format
                    .automatic_optical_size
                    .then_some(style.em_size * 0.75),
            )?;
            (baseline, descender) = include(&face, style.em_size);
        }
        for piece in &pieces {
            let source = &piece.source;
            let (a, d) = if let Some(o) = piece.inline {
                (o.baseline, o.height - o.baseline)
            } else {
                let face = source
                    .shaped
                    .as_ref()
                    .map_or(&source.style.face, |s| &s.run.face);
                include(
                    face,
                    source
                        .shaped
                        .as_ref()
                        .map_or(source.style.em_size, |s| s.run.em_size),
                )
            };
            baseline = baseline.max(a);
            descender = descender.max(d);
        }
        let height = baseline + descender;
        if self.format.vertical_flow.is_some() {
            baseline = height * 0.5;
        }
        let natural_baseline = baseline;
        let natural_height = height;
        let (height, baseline) =
            self.format
                .line_spacing
                .resolve(height, baseline, self.format.leading_before);
        let leading_before = baseline - natural_baseline;
        let leading_after = height - natural_height - leading_before;
        let remaining = self.width - width;
        let left = match (self.format.alignment, self.format.rtl) {
            (Alignment::Center, _) => remaining * 0.5,
            (Alignment::Leading | Alignment::Justified, true) | (Alignment::Trailing, false) => {
                remaining
            }
            _ => 0.,
        } - if self.format.rtl { total - width } else { 0. };
        let upward = self.format.vertical_flow.is_some() && self.format.bottom_to_top;
        let left = if upward {
            self.width - left - total
        } else {
            left
        };
        let metrics = LineMetrics {
            range,
            newline_length,
            trailing_whitespace_length,
            width: width.max(0.),
            width_including_trailing_whitespace: total,
            baseline,
            height,
            left,
            top: 0.,
            trimmed,
            leading_before,
            leading_after,
        };
        let levels = pieces
            .iter()
            .map(|p| Level::new(p.level).unwrap())
            .collect::<Vec<_>>();
        let mut visual = BidiInfo::reorder_visual(&levels);
        if upward {
            visual.reverse();
        }
        let mut hits = Vec::with_capacity(pieces.len());
        let mut logical = vec![0; pieces.len()];
        let mut spans = Vec::new();
        let mut x = 0.;
        for (i, &index) in visual.iter().enumerate() {
            let piece = &pieces[index];
            hits.push(Hit {
                vertical: false,
                range: piece.range.clone(),
                left: x,
                top: 0.,
                width: piece.width,
                height,
                bidi_level: piece.level ^ u8::from(upward),
                inline: piece.inline.is_some(),
                trimmed: piece.trimmed,
            });
            logical[index] = i;
            x += piece.width;
        }
        let mut i = 0;
        while i < visual.len() {
            let first = &pieces[visual[i]];
            let mut end = i + 1;
            while end < visual.len()
                && first.inline.is_none()
                && pieces[visual[end]].inline.is_none()
                && Rc::ptr_eq(&first.source, &pieces[visual[end]].source)
                && pieces[visual[end]].level == first.level
            {
                end += 1;
            }
            let last = visual[end - 1];
            let group = &pieces[visual[i].min(last)..=visual[i].max(last)];
            let left = hits[i].left;
            let width = hits[end - 1].left + hits[end - 1].width - left;
            let range = group[0].range.start..group.last().unwrap().range.end;
            let mut map = Vec::new();
            let run = first
                .source
                .shaped
                .as_ref()
                .filter(|_| first.inline.is_none())
                .map(|shaped| -> Result<GlyphRun> {
                    let glyph_range = group[0].glyphs.start..group.last().unwrap().glyphs.end;
                    map.try_reserve_exact(range.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    let mut glyphs = Vec::new();
                    glyphs
                        .try_reserve_exact(glyph_range.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    if self.format.alignment == Alignment::Justified {
                        append_justified(group, shaped, &mut glyphs, &mut map)?;
                    } else {
                        for piece in group {
                            map.extend(std::iter::repeat_n(
                                (piece.glyphs.start - glyph_range.start) as u32,
                                piece.range.len(),
                            ));
                        }
                        glyphs.extend_from_slice(&shaped.run.glyphs[glyph_range]);
                    }
                    // Upright outlines keep their orientation when the pen moves
                    // upward. The offset from the top of each cell stays fixed.
                    let bidi_level = first.level ^ u8::from(upward && shaped.run.sideways);

                    if shaped.run.sideways && bidi_level & 1 != 0 {
                        for glyph in &mut glyphs {
                            glyph.offset.advance_offset *= -1.;
                        }
                    }
                    Ok(GlyphRun {
                        face: shaped.run.face.clone(),
                        glyphs,
                        em_size: shaped.run.em_size,
                        bidi_level,
                        sideways: shaped.run.sideways,
                    })
                })
                .transpose()?;
            spans.push(Span {
                run,
                inline: first.inline.filter(|o| !first.trimmed || o.id != 0),
                map,
                left,
                width,
                range,
                style: first.source.style.clone(),
            });
            i = end;
        }
        Ok(Line {
            metrics,
            pieces: indices,
            spans,
            hits,
            logical,
        })
    }

    pub(super) fn position(&mut self) -> Result<()> {
        self.ink.take();
        let mut lines: Vec<Placed> = Vec::new();
        let mut total = 0.;
        let mut iter = self
            .paragraphs
            .iter()
            .flat_map(|p| p.lines.iter().map(move |l| (p, l)))
            .peekable();
        while let Some((paragraph, line)) = iter.next() {
            let next = total + line.metrics.height;
            let last = iter
                .peek()
                .is_some_and(|(_, l)| next + l.metrics.height > self.height);
            let hide = self.format.trimming.is_some() && last;
            let join = last
                && !self.format.last_line_wrapping
                && total < self.height
                && line.pieces.end < paragraph.pieces.len();
            let line = if hide || join {
                let mut pieces = line.pieces.clone();
                if join {
                    // Keep explicit paragraph breaks even if the last visible
                    // line can no longer wrap within its available height.
                    pieces.end = paragraph.pieces.len();
                    while iter.peek().is_some_and(|(p, _)| Rc::ptr_eq(p, paragraph)) {
                        iter.next();
                    }
                }
                Rc::new(self.line(
                    &paragraph.pieces[pieces.clone()],
                    pieces,
                    paragraph.range.start,
                    hide.then_some(self.text.len()),
                    true,
                )?)
            } else {
                line.clone()
            };
            let mut metrics = line.metrics.clone();
            if self.format.optical_alignment {
                metrics.left = self.optical_origin(&line);
            }
            metrics.top = total;
            total += metrics.height;
            if !total.is_finite() || !metrics.baseline.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            lines.push(Placed { metrics, line });
            if hide {
                break;
            }
        }
        let shift = match self.format.paragraph_alignment {
            Alignment::Leading | Alignment::Justified => 0.,
            Alignment::Trailing => self.height - total,
            Alignment::Center => (self.height - total) * 0.5,
        };
        let mut metrics = TextMetrics {
            height: total,
            line_count: lines.len(),
            ..Default::default()
        };
        for placed in &mut lines {
            placed.metrics.top += shift;
            if self.format.vertical_flow.is_none() && self.format.bottom_to_top {
                placed.metrics.top = self.height - placed.metrics.top - placed.metrics.height;
            }
            if !(placed.metrics.top + placed.metrics.baseline).is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            metrics.width = metrics.width.max(placed.metrics.width);
            metrics.width_including_trailing_whitespace = metrics
                .width_including_trailing_whitespace
                .max(placed.metrics.width_including_trailing_whitespace);
        }
        self.metrics = metrics;
        self.lines = lines;
        Ok(())
    }
}

fn append_justified(
    group: &[Piece],
    shaped: &ShapedRun,
    glyphs: &mut Vec<Glyph>,
    map: &mut Vec<u32>,
) -> Result<()> {
    for piece in group {
        map.extend(std::iter::repeat_n(glyphs.len() as u32, piece.range.len()));
        let original = &shaped.run.glyphs[piece.glyphs.clone()];
        if original.is_empty() {
            continue;
        }
        let delta = piece.width - original.iter().map(|g| g.advance).sum::<f32>();
        let extra = piece.source.elongation;
        let class = shaped.properties[piece.glyphs.end - 1].justification;
        let count = justification::insert_count(class, extra, delta)? as usize;
        if count > 65535usize.saturating_sub(glyphs.len()) {
            return Err(Error::OUT_OF_MEMORY);
        }
        glyphs
            .try_reserve(original.len() + count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        glyphs.extend_from_slice(original);
        let last = glyphs.last_mut().unwrap();
        last.advance += delta;
        if let Some(g) = extra
            && count != 0
        {
            last.advance -= g.advance * count as f32;
            glyphs.extend(std::iter::repeat_n(g, count));
        }
    }
    Ok(())
}
