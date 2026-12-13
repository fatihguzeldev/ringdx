//! Mutable attribute values use SVG syntax at the document boundary, so
//! markup and object edits enter the same renderer and serialization path.
use super::*;
use crate::direct2d::geometry::{FillMode, Geometry};
use std::fmt::Write;

pub(crate) const MAX_DASHES: usize = 128;
pub(crate) const MAX_ITEMS: usize = 65_536;
const COMMANDS: &[u8] = b"ZMmLlCcQqAaHhVvSsTt";
const WIDTHS: [usize; 19] = [0, 2, 2, 2, 2, 6, 6, 4, 4, 7, 7, 1, 1, 1, 1, 4, 4, 2, 2];

#[derive(Clone)]
pub struct Paint {
    pub kind: u32,
    pub color: Color,
    pub id: String,
}
impl Paint {
    fn parse(text: &str) -> Result<Self> {
        let (id, value) = if let Some(rest) = text.strip_prefix("url(#") {
            let (id, tail) = rest.split_once(')').ok_or(INVALID)?;
            (Some(id), tail.trim())
        } else {
            (None, text)
        };
        let mut color = [0., 0., 0., 1.];
        let kind = match value {
            "" if id.is_some() => 3,
            "none" => {
                if id.is_some() {
                    4
                } else {
                    0
                }
            }
            "currentColor" => {
                if id.is_some() {
                    6
                } else {
                    2
                }
            }
            _ => {
                color = pod::parse_color(value)?;
                if id.is_some() { 5 } else { 1 }
            }
        };
        Ok(Self {
            kind,
            color,
            id: id.unwrap_or_default().into(),
        })
    }
    fn text(&self) -> Result<String> {
        if self.id.len() > 4096
            || self
                .id
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '#'))
            || !xml_text(&self.id)
            || !self.color.into_iter().all(f32::is_finite)
        {
            return Err(INVALID);
        }
        let value = match self.kind {
            0 | 4 => "none".to_owned(),
            1 | 5 => pod::format_color(self.color)?,
            2 | 6 => "currentColor".to_owned(),
            3 => String::new(),
            _ => return Err(INVALID),
        };
        Ok(if self.kind >= 3 {
            format!(
                "url(#{}){sep}{value}",
                self.id,
                sep = if value.is_empty() { "" } else { " " }
            )
        } else {
            value
        })
    }
}

#[derive(Clone, Default)]
pub struct PathData {
    pub segments: Vec<f32>,
    pub commands: Vec<u32>,
}
impl PathData {
    fn parse(text: &str) -> Result<Self> {
        use svgtypes::PathSegment::*;
        let mut path = Self::default();
        for seg in svgtypes::PathParser::from(text) {
            if path.commands.len() >= MAX_ITEMS {
                return Err(INVALID);
            }
            let seg = seg.map_err(|_| INVALID)?;
            let code = match seg.command() {
                b'z' => 0,
                c => COMMANDS.iter().position(|&b| b == c).ok_or(INVALID)? as u32,
            };
            path.commands.push(code);
            let values: &[f64] = match seg {
                MoveTo { x, y, .. } | LineTo { x, y, .. } | SmoothQuadratic { x, y, .. } => &[x, y],
                HorizontalLineTo { x, .. } => &[x],
                VerticalLineTo { y, .. } => &[y],
                CurveTo {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                    ..
                } => &[x1, y1, x2, y2, x, y],
                SmoothCurveTo { x2, y2, x, y, .. } => &[x2, y2, x, y],
                Quadratic { x1, y1, x, y, .. } => &[x1, y1, x, y],
                EllipticalArc {
                    rx,
                    ry,
                    x_axis_rotation,
                    large_arc,
                    sweep,
                    x,
                    y,
                    ..
                } => &[
                    rx,
                    ry,
                    x_axis_rotation,
                    large_arc as u8 as f64,
                    sweep as u8 as f64,
                    x,
                    y,
                ],
                ClosePath { .. } => &[],
            };
            if path.segments.len() + values.len() > MAX_ITEMS * 7 {
                return Err(INVALID);
            }
            for &v in values {
                let f = v as f32;
                if !f.is_finite() {
                    return Err(INVALID);
                }
                path.segments.push(f);
            }
        }
        Ok(path)
    }

    // Data and commands can be edited independently. Only complete commands
    // are rendered while the arrays are being extended in separate calls.
    fn text(&self, strict: bool) -> Result<String> {
        let mut text = String::new();
        let mut data = self.segments.as_slice();
        if self.commands.len() > MAX_ITEMS
            || data.len() > MAX_ITEMS * 7
            || !data.iter().all(|x| x.is_finite())
            || self.commands.iter().any(|&c| c as usize >= COMMANDS.len())
        {
            return Err(INVALID);
        }
        for &command in &self.commands {
            let index = command as usize;
            let Some((values, rest)) = data.split_at_checked(WIDTHS[index]) else {
                if strict {
                    return Err(INVALID);
                }
                break;
            };
            if matches!(command, 9 | 10) && !values[3..5].iter().all(|v| matches!(*v, 0. | 1.)) {
                return Err(INVALID);
            }
            data = rest;
            text.push(COMMANDS[index] as char);
            for v in values {
                write!(text, " {v}").unwrap();
            }
            if text.len() > MAX_BYTES {
                return Err(INVALID);
            }
        }
        if strict && !data.is_empty() {
            return Err(INVALID);
        }
        Ok(text)
    }
    pub fn geometry(&self, factory: &Factory, fill: FillMode) -> Result<Geometry> {
        let geometry = factory.create_path_geometry();
        let mut sink = geometry.open()?;
        sink.set_fill_mode(fill);
        let mut budget = MAX_ITEMS;
        geometry::path(&mut sink, &self.text(true)?, &mut budget)?;
        sink.close()?;
        Ok(geometry)
    }
}

#[derive(Clone)]
pub enum Attribute {
    Paint(Paint),
    Points(Vec<Point>),
    Dashes(Vec<(f32, bool)>),
    Path(PathData),
}
impl Attribute {
    pub fn accepts(&self, name: &str) -> bool {
        matches!(
            (self, name),
            (Self::Paint(_), "fill" | "stroke")
                | (Self::Points(_), "points")
                | (Self::Dashes(_), "stroke-dasharray")
                | (Self::Path(_), "d")
        )
    }
    pub fn parse(name: &str, text: &str) -> Result<Self> {
        Ok(match name {
            "fill" | "stroke" => Self::Paint(Paint::parse(text)?),
            "d" => Self::Path(PathData::parse(text)?),
            "points" => {
                let mut iter = svgtypes::NumberListParser::from(text);
                let mut points = Vec::new();
                while let Some(x) = iter.next() {
                    if points.len() >= MAX_ITEMS {
                        return Err(INVALID);
                    }
                    let point = [
                        x.map_err(|_| INVALID)? as f32,
                        iter.next().ok_or(INVALID)?.map_err(|_| INVALID)? as f32,
                    ];
                    if !point.into_iter().all(f32::is_finite) {
                        return Err(INVALID);
                    }
                    points.push(point);
                }
                Self::Points(points)
            }
            "stroke-dasharray" => {
                let mut dashes = Vec::new();
                if text != "none" {
                    for item in svgtypes::LengthListParser::from(text) {
                        let item = item.map_err(|_| INVALID)?;
                        let n = geometry::length_value(item, 100.)?;
                        if n < 0. || dashes.len() >= MAX_DASHES {
                            return Err(INVALID);
                        }
                        dashes.push((n, item.unit == svgtypes::LengthUnit::Percent));
                    }
                }
                Self::Dashes(dashes)
            }
            _ => return Err(INVALID),
        })
    }
    pub fn text(&self) -> Result<String> {
        let mut text = String::new();
        match self {
            Self::Paint(p) => return p.text(),
            Self::Path(path) => return path.text(false),
            Self::Points(points) => {
                if points.len() > MAX_ITEMS {
                    return Err(INVALID);
                }
                for &[x, y] in points {
                    if !x.is_finite() || !y.is_finite() {
                        return Err(INVALID);
                    }
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    write!(text, "{x},{y}").unwrap();
                    if text.len() > MAX_BYTES {
                        return Err(INVALID);
                    }
                }
            }
            Self::Dashes(dashes) => {
                if dashes.len() > MAX_DASHES {
                    return Err(INVALID);
                }
                if dashes.is_empty() {
                    return Ok("none".into());
                }
                for &(x, percent) in dashes {
                    if !x.is_finite() || x < 0. {
                        return Err(INVALID);
                    }
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    write!(text, "{x}").unwrap();
                    if percent {
                        text.push('%');
                    }
                }
            }
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_path_data_preserves_absolute_relative_and_implicit_commands() {
        let a = Attribute::parse(
            "d",
            "M1 2 3 4l5 6H9v-1C1 2 3 4 5 6s7 8 9 10Q1 2 3 4t-1 2a3 4 90 0 1 5 6z",
        )
        .unwrap();
        let Attribute::Path(path) = &a else { panic!() };
        assert_eq!(path.commands, [1, 3, 4, 11, 14, 5, 16, 7, 18, 10, 0]);
        let Attribute::Path(copy) = Attribute::parse("d", &a.text().unwrap()).unwrap() else {
            panic!()
        };
        assert_eq!(path.segments, copy.segments);
        assert_eq!(path.commands, copy.commands);
        let (_, device, _) = crate::direct2d::tests::setup();
        let factory = device.factory();
        let g = path.geometry(factory, FillMode::Winding).unwrap();
        assert_eq!(g.fill_mode(), Ok(FillMode::Winding));
        assert!(g.segment_count().unwrap() >= 9);
        let mut bad = path.clone();
        bad.segments.pop();
        assert!(bad.geometry(factory, FillMode::Alternate).is_err());
        bad.commands.push(19);
        assert!(Attribute::Path(bad).text().is_err());
    }
    #[test]
    fn object_values_resolve_only_local_servers_and_apply_color_fallbacks() {
        let (mut gpu, device, mut target) = crate::direct2d::tests::setup();
        let mut doc = device
            .create_svg_document(br#"<svg><rect width="6" height="6"/></svg>"#, [8., 8.])
            .unwrap();
        let attribute = Attribute::parse("fill", "url(#missing) red").unwrap();
        let text = attribute.text().unwrap();
        doc.set_presentation_attribute(1, "fill", &text).unwrap();
        target.begin_draw();
        target.draw_svg_document(&doc);
        target.end_draw(&mut gpu).unwrap();
        assert_eq!(gpu.frames[0].quads[0].color, [1., 0., 0., 1.]);
        assert!(Attribute::parse("fill", "url(http://example.org)").is_err());
        assert!(Attribute::parse("points", "1 2 3").is_err());
        assert!(Attribute::parse("stroke-dasharray", "2 -1").is_err());
        let points = Attribute::parse("points", "1 2 3 4").unwrap();
        assert_eq!(points.text().unwrap(), "1,2 3,4");
        let dashes = Attribute::parse("stroke-dasharray", "1 25% 1in 72pt").unwrap();
        assert_eq!(dashes.text().unwrap(), "1 25% 96 96");
    }
}
