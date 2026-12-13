use super::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub range: Range<usize>,
    pub vertical: bool,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub bidi_level: u8,
    pub inline: bool,
    pub trimmed: bool,
}
impl Hit {
    pub fn point(&self, trailing: bool) -> [f32; 2] {
        let right = trailing ^ (self.bidi_level & 1 != 0);
        if self.vertical {
            [self.left, self.top + if right { self.height } else { 0. }]
        } else {
            [self.left + if right { self.width } else { 0. }, self.top]
        }
    }
}
impl Placed {
    fn hit(&self, id: usize) -> Hit {
        let mut hit = self.line.hits.get(id).cloned().unwrap_or_else(|| Hit {
            range: self.metrics.range.clone(),
            height: self.metrics.height,
            ..Default::default()
        });
        hit.left += self.metrics.left;
        hit.top += self.metrics.top;
        hit
    }
}

impl TextLayout {
    pub fn hit_test_position(&self, position: usize, trailing: bool) -> Result<([f32; 2], Hit)> {
        if position > self.text.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let index = self
            .lines
            .partition_point(|l| l.metrics.range.end <= position)
            .min(self.lines.len() - 1);
        let line = &self.lines[index];
        let order = &line.line.logical;
        let i = order.partition_point(|&i| line.line.hits[i].range.end <= position);
        let hit = line.hit(order.get(i).or_else(|| order.last()).copied().unwrap_or(0));
        let hit = self.map_hit(hit);
        Ok((hit.point(trailing || position == self.text.len()), hit))
    }

    /// Returns the nearest cluster, the logical trailing half, and containment.
    pub fn hit_test_point(&self, [x, y]: [f32; 2]) -> Result<(Hit, bool, bool)> {
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let [x, y] = self.logical([x, y]);
        let upward = self.format.vertical_flow.is_none() && self.format.bottom_to_top;
        let index = self
            .lines
            .partition_point(|l| {
                if upward {
                    l.metrics.top > y
                } else {
                    l.metrics.top + l.metrics.height <= y
                }
            })
            .min(self.lines.len() - 1);
        let line = &self.lines[index];
        let local = x - line.metrics.left;
        let pieces = &line.line.hits;
        let i = pieces
            .partition_point(|h| h.left + h.width <= local)
            .min(pieces.len().saturating_sub(1));
        let hit = line.hit(i);
        let trailing = (x >= hit.left + hit.width * 0.5) ^ (hit.bidi_level & 1 != 0);
        let inside =
            x >= hit.left && x < hit.left + hit.width && y >= hit.top && y < hit.top + hit.height;
        Ok((self.map_hit(hit), trailing, inside))
    }
    pub fn hit_test_range(&self, range: Range<usize>) -> Result<Vec<Hit>> {
        if range.start > range.end || range.end > self.text.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut out: Vec<Hit> = Vec::new();
        if range.is_empty() {
            return Ok(out);
        }
        let first = self
            .lines
            .partition_point(|l| l.metrics.range.end <= range.start);
        for line in self.lines[first..]
            .iter()
            .take_while(|l| l.metrics.range.start < range.end)
        {
            let before = out.len();
            for (i, c) in line.line.hits.iter().enumerate() {
                if c.range.start >= range.end || c.range.end <= range.start {
                    continue;
                }
                let hit = line.hit(i);
                if out.len() > before
                    && let Some(previous) = out.last_mut()
                    && !hit.inline
                    && !previous.inline
                    && hit.bidi_level == previous.bidi_level
                    && (hit.range.end == previous.range.start
                        || hit.range.start == previous.range.end)
                {
                    previous.range = previous.range.start.min(hit.range.start)
                        ..previous.range.end.max(hit.range.end);
                    previous.width = hit.left + hit.width - previous.left;
                } else {
                    out.push(hit);
                }
            }
        }
        Ok(out.into_iter().map(|h| self.map_hit(h)).collect())
    }
    /// Return the required count on both success and insufficient capacity.
    pub fn write_hits(
        &self,
        range: Range<usize>,
        out: &mut [Hit],
        required: &mut usize,
    ) -> Result<()> {
        let hits = self.hit_test_range(range)?;
        *required = hits.len();
        if out.len() < hits.len() {
            return Err(Error::INSUFFICIENT_BUFFER);
        }
        out[..hits.len()].clone_from_slice(&hits);
        Ok(())
    }
}
