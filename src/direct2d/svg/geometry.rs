use super::*;
use crate::direct2d::geometry::{FillMode, Geometry, GeometrySink};
use svgtypes::{PathParser, PathSegment as S};

pub(super) fn length(text: &str, reference: f32) -> Result<f32> {
    length_value(
        text.parse::<svgtypes::Length>().map_err(|_| INVALID)?,
        reference,
    )
}
pub(super) fn length_value(length: svgtypes::Length, reference: f32) -> Result<f32> {
    use svgtypes::LengthUnit::*;
    let value = length.number as f32
        * match length.unit {
            Percent => reference / 100.,
            None | Px => 1.,
            Cm => 96. / 2.54,
            Mm => 96. / 25.4,
            In => 96.,
            Pt => 96. / 72.,
            Pc => 16.,
            Em => 16.,
            Ex => 8.,
        };
    value.is_finite().then_some(value).ok_or(INVALID)
}

pub(super) fn transform(value: Option<&str>) -> Result<Matrix> {
    let Some(value) = value else {
        return Ok(Matrix::IDENTITY);
    };
    let m = value.parse::<svgtypes::Transform>().map_err(|_| INVALID)?;
    let result = [m.a, m.b, m.c, m.d, m.e, m.f].map(|v| v as f32);
    result
        .iter()
        .all(|v| v.is_finite())
        .then_some(Matrix(result))
        .ok_or(INVALID)
}

impl Element {
    pub(super) fn length(&self, name: &str, reference: f32, default: f32) -> Result<f32> {
        self.attr(name)
            .map_or(Ok(default), |s| length(s, reference))
    }
    pub(super) fn viewbox(&self, viewport: Point) -> Result<(Point, Matrix)> {
        use svgtypes::Align::*;
        let Some(text) = self.attr("viewBox") else {
            return Ok((viewport, Matrix::IDENTITY));
        };
        let view = text.parse::<svgtypes::ViewBox>().map_err(|_| INVALID)?;
        let [x, y, w, h] = [view.x, view.y, view.w, view.h].map(|v| v as f32);
        if ![x, y, w, h].iter().all(|v| v.is_finite()) || w <= 0. || h <= 0. {
            return Err(INVALID);
        }
        let aspect = self
            .attr("preserveAspectRatio")
            .unwrap_or("xMidYMid meet")
            .parse::<svgtypes::AspectRatio>()
            .map_err(|_| INVALID)?;
        let mut factor = [viewport[0] / w, viewport[1] / h];
        let mut offset = [0.; 2];
        if aspect.align != None {
            let s = if aspect.slice {
                factor[0].max(factor[1])
            } else {
                factor[0].min(factor[1])
            };
            factor = [s; 2];
            let align = match aspect.align {
                XMinYMin | None => [0., 0.],
                XMinYMid => [0., 0.5],
                XMinYMax => [0., 1.],
                XMidYMin => [0.5, 0.],
                XMidYMid => [0.5, 0.5],
                XMidYMax => [0.5, 1.],
                XMaxYMin => [1., 0.],
                XMaxYMid => [1., 0.5],
                XMaxYMax => [1., 1.],
            };
            offset = [
                align[0] * (viewport[0] - s * w),
                align[1] * (viewport[1] - s * h),
            ];
        }
        Ok((
            [w, h],
            Matrix::translation([-x, -y])
                .then(Matrix::scale(factor))
                .then(Matrix::translation(offset)),
        ))
    }

    pub(super) fn shape(
        &self,
        factory: &Factory,
        [w, h]: Point,
        fill: FillMode,
        budget: &mut usize,
    ) -> Result<Option<Geometry>> {
        let x = |name| self.length(name, w, 0.);
        let y = |name| self.length(name, h, 0.);
        let shape = match self.name.as_str() {
            "rect" => {
                let (l, t, width, height) = (x("x")?, y("y")?, x("width")?, y("height")?);
                let rx = self.length("rx", w, y("ry")?)?;
                let ry = self.length("ry", h, rx)?;
                factory
                    .create_rounded_rectangle_geometry([l, t, l + width, t + height], [rx, ry])?
            }
            "circle" | "ellipse" => {
                let center = [x("cx")?, y("cy")?];
                let radius = if self.name == "circle" {
                    [self.length("r", w.hypot(h) / 2f32.sqrt(), 0.)?; 2]
                } else {
                    [x("rx")?, y("ry")?]
                };
                factory.create_ellipse_geometry(center, radius)?
            }
            "path" | "polygon" | "polyline" | "line" => {
                let shape = factory.create_path_geometry();
                let mut sink = shape.open()?;
                sink.set_fill_mode(fill);
                match self.name.as_str() {
                    "line" => {
                        sink.begin_figure([x("x1")?, y("y1")?], false);
                        sink.add_line([x("x2")?, y("y2")?]);
                        sink.end_figure(false);
                    }
                    "path" => path(&mut sink, self.attr("d").unwrap_or(""), budget)?,
                    _ => {
                        let mut points =
                            svgtypes::NumberListParser::from(self.attr("points").unwrap_or(""));
                        let mut first = true;
                        while let Some(a) = points.next() {
                            *budget = budget.checked_sub(1).ok_or(INVALID)?;
                            let point = [
                                a.map_err(|_| INVALID)? as f32,
                                points.next().ok_or(INVALID)?.map_err(|_| INVALID)? as f32,
                            ];
                            if first {
                                sink.begin_figure(point, true);
                                first = false
                            } else {
                                sink.add_line(point)
                            }
                        }
                        if !first {
                            sink.end_figure(self.name == "polygon")
                        }
                    }
                }
                sink.close()?;
                shape
            }
            _ => return Ok(None),
        };
        Ok(Some(shape))
    }
}

// Keep arcs as arcs so the geometry pipeline, not the markup parser, owns
// projection and bounded flattening. Smooth controls reflect only like segments.
pub(super) fn path(sink: &mut GeometrySink, text: &str, budget: &mut usize) -> Result<()> {
    let mut current = [0.; 2];
    let mut start = current;
    let mut active = false;
    let mut reflected: Option<(bool, Point)> = None;
    for segment in PathParser::from(text) {
        *budget = budget.checked_sub(1).ok_or(INVALID)?;
        let segment = segment.map_err(|_| INVALID)?;
        let offset = if segment.is_abs() { [0.; 2] } else { current };
        let p = |x: f64, y: f64| [x as f32 + offset[0], y as f32 + offset[1]];
        let previous = reflected.take();
        let reflect = |cubic: bool| match previous {
            Some((kind, [x, y])) if kind == cubic => [current[0] * 2. - x, current[1] * 2. - y],
            _ => current,
        };
        if !active && !matches!(segment, S::MoveTo { .. } | S::ClosePath { .. }) {
            sink.begin_figure(current, true);
            active = true;
        }
        current = match segment {
            S::MoveTo { x, y, .. } => {
                if active {
                    sink.end_figure(false)
                }
                start = p(x, y);
                sink.begin_figure(start, true);
                active = true;
                start
            }
            S::ClosePath { .. } => {
                if active {
                    sink.end_figure(true)
                }
                active = false;
                start
            }
            S::HorizontalLineTo { x, .. } => {
                let end = [p(x, 0.)[0], current[1]];
                sink.add_line(end);
                end
            }
            S::VerticalLineTo { y, .. } => {
                let end = [current[0], p(0., y)[1]];
                sink.add_line(end);
                end
            }
            S::LineTo { x, y, .. } => {
                sink.add_line(p(x, y));
                p(x, y)
            }
            S::CurveTo { x2, y2, x, y, .. } | S::SmoothCurveTo { x2, y2, x, y, .. } => {
                let a = if let S::CurveTo { x1, y1, .. } = segment {
                    p(x1, y1)
                } else {
                    reflect(true)
                };
                let b = p(x2, y2);
                sink.add_cubic(a, b, p(x, y));
                reflected = Some((true, b));
                p(x, y)
            }
            S::Quadratic { x, y, .. } | S::SmoothQuadratic { x, y, .. } => {
                let a = if let S::Quadratic { x1, y1, .. } = segment {
                    p(x1, y1)
                } else {
                    reflect(false)
                };
                sink.add_quadratic(a, p(x, y));
                reflected = Some((false, a));
                p(x, y)
            }
            S::EllipticalArc {
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
                ..
            } => {
                let end = p(x, y);
                if rx == 0. || ry == 0. {
                    sink.add_line(end)
                } else if end != current {
                    sink.add_arc(
                        end,
                        [rx.abs() as f32, ry.abs() as f32],
                        x_axis_rotation as f32,
                        sweep,
                        large_arc,
                    )
                }
                end
            }
        };
    }
    if active {
        sink.end_figure(false)
    }
    Ok(())
}
