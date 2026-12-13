use super::*;
use lyon_tessellation::geom::{Angle, ArcFlags, CubicBezierSegment, Point as P, SvgArc, Vector};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointDescription {
    pub point: Point,
    pub unit_tangent: Point,
    pub end_segment: u32,
    pub end_figure: u32,
    pub length_to_end_segment: f32,
}

pub(super) struct Polyline {
    // An all-line figure already has a one-to-one point/segment mapping.
    segment_starts: Vec<usize>,
    pub points: Vec<Point>,
    pub flags: Vec<SegmentFlags>,
    pub closed: bool,
    pub filled: bool,
}

pub(super) struct Cached {
    tolerance: f32,
    lines: Rc<[Polyline]>,
}

fn project(m: Matrix, p: P<f64>) -> P<f64> {
    let [a, b, c, d, e, f] = m.0.map(f64::from);
    P::new(p.x * a + p.y * c + e, p.x * b + p.y * d + f)
}

fn as_point(p: P<f64>) -> Result<Point> {
    let point = [p.x as f32, p.y as f32];
    finite(point)
        .then_some(point)
        .ok_or(Error::INVALID_ARGUMENT)
}

impl Polyline {
    fn push(&mut self, p: P<f64>, flags: SegmentFlags) -> Result<()> {
        let p = as_point(p)?;
        self.points
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.flags
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.points.push(p);
        self.flags.push(flags);
        Ok(())
    }

    fn cubic(
        &mut self,
        c: CubicBezierSegment<f64>,
        flags: SegmentFlags,
        tolerance: f64,
        depth: u8,
    ) -> Result<()> {
        let chord = c.to - c.from;
        let len2 = chord.square_length();
        let near = |p: P<f64>| {
            let t = if len2 == 0. {
                0.
            } else {
                ((p - c.from).dot(chord) / len2).clamp(0., 1.)
            };
            (p - (c.from + chord * t)).square_length() <= tolerance * tolerance
        };
        if near(c.ctrl1) && near(c.ctrl2) {
            return self.push(c.to, flags);
        }
        // A malicious finite transform/tolerance must not create an unbounded tree.
        if depth >= 20 {
            return Err(Error::OUT_OF_MEMORY);
        }
        let (a, b) = c.split(0.5);
        self.cubic(a, flags, tolerance, depth + 1)?;
        self.cubic(b, flags, tolerance, depth + 1)
    }

    fn build(figure: &Figure, tolerance: f64) -> Result<Self> {
        let transform = figure.transform;
        let p = |[x, y]: Point| P::new(f64::from(x), f64::from(y));
        let tx = |p| project(transform, p);
        let mut from = p(figure.start);
        let curved = figure
            .segments
            .iter()
            .any(|(_, s)| !matches!(s, Segment::Line(_)));
        let mut segment_starts = Vec::new();
        if curved {
            segment_starts
                .try_reserve_exact(figure.segments.len() + usize::from(figure.closed))
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let mut line = Self {
            segment_starts,
            points: vec![as_point(tx(from))?],
            flags: Vec::new(),
            closed: figure.closed,
            filled: figure.filled,
        };
        for &(flags, segment) in figure.segments.iter() {
            if curved {
                line.segment_starts.push(line.points.len() - 1);
            }
            from = match segment {
                Segment::Line(end) => {
                    line.push(tx(p(end)), flags)?;
                    p(end)
                }
                Segment::Quadratic(control, end) => {
                    let to = p(end);
                    let cp = p(control);
                    line.cubic(
                        CubicBezierSegment {
                            from: tx(from),
                            ctrl1: tx(from + (cp - from) * (2. / 3.)),
                            ctrl2: tx(to + (cp - to) * (2. / 3.)),
                            to: tx(to),
                        },
                        flags,
                        tolerance,
                        0,
                    )?;
                    to
                }
                Segment::Cubic(a, b, end) => {
                    line.cubic(
                        CubicBezierSegment {
                            from: tx(from),
                            ctrl1: tx(p(a)),
                            ctrl2: tx(p(b)),
                            to: tx(p(end)),
                        },
                        flags,
                        tolerance,
                        0,
                    )?;
                    p(end)
                }
                Segment::Arc {
                    end,
                    radii,
                    rotation,
                    clockwise,
                    large,
                } => {
                    let arc = SvgArc {
                        from,
                        to: p(end),
                        radii: Vector::new(f64::from(radii[0]), f64::from(radii[1])),
                        x_rotation: Angle::degrees(f64::from(rotation)),
                        flags: ArcFlags {
                            large_arc: large,
                            sweep: clockwise,
                        },
                    };
                    if arc.is_straight_line() {
                        line.push(tx(arc.to), flags)?;
                        from = arc.to;
                        continue;
                    }
                    let arc = arc.to_arc();
                    // Budget arc-to-cubic error separately from chord error.
                    // Quarter turns lose measurable area on fine-tolerance queries.
                    let [a, b, c, d, _, _] = transform.0.map(f64::from);
                    let radius = arc.radii.x.max(arc.radii.y) * (a.hypot(b) + c.hypot(d));
                    let angle = (tolerance / (0.002 * radius))
                        .powf(1. / 6.)
                        .min(std::f64::consts::FRAC_PI_4);
                    let parts = (arc.sweep_angle.radians.abs() / angle).ceil().max(1.);
                    if parts > 65_536. {
                        return Err(Error::OUT_OF_MEMORY);
                    }
                    for i in 0..parts as u32 {
                        let part = arc.split_range(f64::from(i) / parts..f64::from(i + 1) / parts);
                        let mut result = Ok(());
                        part.for_each_cubic_bezier(&mut |c| {
                            if result.is_ok() {
                                result = line.cubic(
                                    CubicBezierSegment {
                                        from: tx(c.from),
                                        ctrl1: tx(c.ctrl1),
                                        ctrl2: tx(c.ctrl2),
                                        to: tx(c.to),
                                    },
                                    flags,
                                    tolerance * 0.5,
                                    0,
                                );
                            }
                        });
                        result?;
                    }
                    *line.points.last_mut().unwrap() = as_point(tx(p(end)))?;
                    p(end)
                }
            }
        }
        if figure.closed {
            if curved {
                line.segment_starts.push(line.points.len() - 1);
            }
            line.push(tx(p(figure.start)), SegmentFlags::default())?;
        }
        Ok(line)
    }
}

impl Geometry {
    pub(super) fn flattened(&self, tolerance: f32) -> Result<Rc<[Polyline]>> {
        if !tolerance.is_finite() || tolerance <= 0. {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(saved) = &*self.0.flattened.borrow()
            && saved.tolerance == tolerance
        {
            return Ok(saved.lines.clone());
        }
        let lines: Rc<[Polyline]> = self
            .figures()?
            .iter()
            .map(|f| Polyline::build(f, f64::from(tolerance)))
            .collect::<Result<Vec<_>>>()?
            .into();
        self.0.flattened.replace(Some(Cached {
            tolerance,
            lines: lines.clone(),
        }));
        Ok(lines)
    }

    pub fn bounds(&self, tolerance: f32) -> Result<Rect> {
        let lines = self.flattened(tolerance)?;
        Ok(bounds(lines.iter().flat_map(|l| l.points.iter().copied())))
    }

    pub fn simplify(&self, tolerance: f32) -> Result<Self> {
        let simplified = self.factory().create_path_geometry();
        let mut sink = simplified.open()?;
        sink.set_fill_mode(self.fill_mode()?);
        for line in self.flattened(tolerance)?.iter() {
            sink.begin_figure(line.points[0], line.filled);
            for (&end, &flags) in line.points[1..]
                .iter()
                .zip(&line.flags)
                .take(line.flags.len() - usize::from(line.closed))
            {
                sink.set_segment_flags(flags);
                sink.add_line(end);
            }
            sink.end_figure(line.closed);
        }
        sink.close()?;
        Ok(simplified)
    }

    pub fn length(&self, tolerance: f32) -> Result<f32> {
        let lines = self.flattened(tolerance)?;
        let total = lines
            .iter()
            .flat_map(|line| line.points.windows(2))
            .map(length)
            .sum::<f64>();
        Ok(total as f32)
    }

    pub fn point_at_length(&self, distance: f32, tolerance: f32) -> Result<(Point, Point)> {
        if !distance.is_finite() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let description = self.point_and_segment_at_length(distance, 0, tolerance)?;
        Ok((description.point, description.unit_tangent))
    }

    /// Walk from a global segment index, measuring distance to the start
    /// of the resulting segment from the requested starting segment.
    pub fn point_and_segment_at_length(
        &self,
        distance: f32,
        start_segment: u32,
        tolerance: f32,
    ) -> Result<PointDescription> {
        let start = start_segment as usize;
        let mut first = 0;
        let mut remaining = f64::from(distance.max(0.));
        let mut walked = 0.;
        let mut result = PointDescription {
            point: [f32::NAN; 2],
            unit_tangent: [f32::NAN; 2],
            end_segment: start_segment,
            end_figure: 0,
            length_to_end_segment: 0.,
        };
        for (figure, line) in self.flattened(tolerance)?.iter().enumerate() {
            let starts = &line.segment_starts;
            let count = if starts.is_empty() {
                line.points.len() - 1
            } else {
                starts.len()
            };
            for segment in start.saturating_sub(first)..count {
                let from = starts.get(segment).copied().unwrap_or(segment);
                let to = if starts.is_empty() {
                    segment + 1
                } else {
                    starts
                        .get(segment + 1)
                        .copied()
                        .unwrap_or(line.points.len() - 1)
                };
                let prefix = walked;
                for edge in line.points[from..=to].windows(2) {
                    let len = length(edge);
                    if len == 0. {
                        continue;
                    }
                    let d = [0, 1].map(|i| (f64::from(edge[1][i]) - f64::from(edge[0][i])) / len);
                    result = PointDescription {
                        point: edge[1],
                        unit_tangent: d.map(|x| x as f32),
                        end_segment: (first + segment) as u32,
                        end_figure: figure as u32,
                        length_to_end_segment: prefix as f32,
                    };
                    if remaining <= len {
                        result.point =
                            [0, 1].map(|i| (f64::from(edge[0][i]) + d[i] * remaining) as f32);
                        return Ok(result);
                    }
                    walked += len;
                    remaining -= len;
                }
            }
            first += count;
        }
        if start >= first && (first != 0 || start != 0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(result)
    }
}

pub(super) fn length(edge: &[Point]) -> f64 {
    let [x, y] = [0, 1].map(|i| f64::from(edge[1][i]) - f64::from(edge[0][i]));
    x.hypot(y)
}

pub(super) fn bounds(points: impl Iterator<Item = Point>) -> Rect {
    points
        .map(|[x, y]| [x, y, x, y])
        .reduce(|[l, t, r, b], [x, y, _, _]| [l.min(x), t.min(y), r.max(x), b.max(y)])
        .unwrap_or_default()
}
