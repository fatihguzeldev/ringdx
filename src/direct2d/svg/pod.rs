//! Conversions for D2D1_SVG_ATTRIBUTE_POD_TYPE. The parsed SVG value is
//! independent of pointer width, packing and guest output validation.
use super::*;
#[derive(Clone, Copy)]
pub(crate) enum PodType {
    Float,
    Color,
    Keyword(&'static [&'static str]),
    Matrix,
    Aspect,
    ViewBox,
    Length,
}
pub(crate) enum Pod {
    Float(f32),
    Color(Color),
    Keyword(u32),
    Matrix(Matrix),
    Aspect {
        defer: bool,
        align: u32,
        slice: bool,
    },
    ViewBox([f32; 4]),
    Length(f32, bool),
}
const ALIGN: &[&str] = &[
    "none", "xMinYMin", "xMidYMin", "xMaxYMin", "xMinYMid", "xMidYMid", "xMaxYMid", "xMinYMax",
    "xMidYMax", "xMaxYMax",
];
fn keyword(values: &[&'static str], i: u32) -> Result<&'static str> {
    values
        .get(i as usize)
        .copied()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)
}
impl PodType {
    pub(crate) fn for_property(name: &str, kind: u32) -> Result<Self> {
        use PodType::*;
        let length = matches!(
            name,
            "x" | "y"
                | "x1"
                | "x2"
                | "y1"
                | "y2"
                | "width"
                | "height"
                | "cx"
                | "cy"
                | "r"
                | "rx"
                | "ry"
                | "fx"
                | "fy"
                | "stroke-width"
                | "stroke-dashoffset"
                | "offset"
        );
        Ok(match (kind, name) {
            (0, _)
                if length
                    || matches!(
                        name,
                        "opacity"
                            | "fill-opacity"
                            | "stroke-opacity"
                            | "stroke-miterlimit"
                            | "stop-opacity"
                            | "pathLength"
                    ) =>
            {
                Float
            }
            (1, "color" | "fill" | "stroke" | "stop-color") => Color,
            (2, "fill-rule" | "clip-rule") => Keyword(&["evenodd", "nonzero"]),
            (3, "display") => Keyword(&["inline", "none"]),
            (4, "overflow") | (7, "visibility") => Keyword(&["visible", "hidden"]),
            (5, "stroke-linecap") => Keyword(&["butt", "square", "round"]),
            (6, "stroke-linejoin") => Keyword(&["", "bevel", "round", "miter"]),
            (8, "transform" | "gradientTransform") => Matrix,
            (9, "gradientUnits" | "clipPathUnits") => {
                Keyword(&["userSpaceOnUse", "objectBoundingBox"])
            }
            (10, "spreadMethod") => Keyword(&["pad", "repeat", "reflect"]),
            (11, "preserveAspectRatio") => Aspect,
            (12, "viewBox") => ViewBox,
            (13, _) if length => Length,
            _ => return Err(INVALID),
        })
    }
    pub(crate) fn parse(self, text: &str) -> Result<Pod> {
        use PodType::*;
        Ok(match self {
            Float => Pod::Float(geometry::length(text, 1.)?),
            Color => Pod::Color(parse_color(text)?),
            Keyword(values) => Pod::Keyword(
                values
                    .iter()
                    .position(|&v| !v.is_empty() && v == text)
                    .ok_or(INVALID)? as u32,
            ),
            Matrix => Pod::Matrix(geometry::transform(Some(text))?),
            Aspect => {
                let ratio = text.parse::<svgtypes::AspectRatio>().map_err(|_| INVALID)?;
                Pod::Aspect {
                    defer: ratio.defer,
                    align: ratio.align as u32,
                    slice: ratio.slice,
                }
            }
            ViewBox => {
                let v = text.parse::<svgtypes::ViewBox>().map_err(|_| INVALID)?;
                let values = [v.x, v.y, v.w, v.h].map(|n| n as f32);
                if !values.into_iter().all(f32::is_finite) {
                    return Err(INVALID);
                }
                Pod::ViewBox(values)
            }
            Length => Pod::Length(geometry::length(text, 100.)?, text.ends_with('%')),
        })
    }
    pub(crate) fn format(self, pod: Pod) -> Result<String> {
        Ok(match (self, pod) {
            (Self::Float, Pod::Float(v)) if v.is_finite() => v.to_string(),
            (Self::Length, Pod::Length(v, percent)) if v.is_finite() => {
                format!("{v}{}", if percent { "%" } else { "" })
            }
            (Self::Keyword(values), Pod::Keyword(i)) => keyword(values, i)?.into(),
            (Self::Color, Pod::Color(rgba)) => format_color(rgba)?,
            (Self::Matrix, Pod::Matrix(m)) if m.0.into_iter().all(f32::is_finite) => {
                let [a, b, c, d, e, f] = m.0;
                format!("matrix({a} {b} {c} {d} {e} {f})")
            }
            (Self::ViewBox, Pod::ViewBox(v))
                if v.into_iter().all(f32::is_finite) && v[2] > 0. && v[3] > 0. =>
            {
                let [x, y, w, h] = v;
                format!("{x} {y} {w} {h}")
            }
            (
                Self::Aspect,
                Pod::Aspect {
                    defer,
                    align,
                    slice,
                },
            ) => format!(
                "{}{} {}",
                if defer { "defer " } else { "" },
                keyword(ALIGN, align)?,
                if slice { "slice" } else { "meet" }
            ),
            _ => return Err(INVALID),
        })
    }
}

pub(super) fn parse_color(text: &str) -> Result<Color> {
    // svgtypes reduces colors to bytes. Preserve the floating-point values
    // of typed properties when reading the normalized percentage spelling.
    if let Some(body) = text.strip_prefix("rgba(").and_then(|s| s.strip_suffix(')')) {
        let mut items = body.split(',');
        let percent = |s: &str| {
            s.trim()
                .strip_suffix('%')?
                .parse::<f64>()
                .ok()
                .map(|v| (v / 100.) as f32)
        };
        if let (Some(r), Some(g), Some(b), Some(a), None) = (
            items.next().and_then(percent),
            items.next().and_then(percent),
            items.next().and_then(percent),
            items.next().and_then(|s| s.trim().parse::<f32>().ok()),
            items.next(),
        ) && [r, g, b, a].into_iter().all(f32::is_finite)
        {
            return Ok([r, g, b, a].map(|v| v.clamp(0., 1.)));
        }
    }
    let c = text.parse::<svgtypes::Color>().map_err(|_| INVALID)?;
    Ok([c.red, c.green, c.blue, c.alpha].map(|v| v as f32 / 255.))
}
pub(super) fn format_color(color: Color) -> Result<String> {
    if !color.into_iter().all(f32::is_finite) {
        return Err(INVALID);
    }
    let [r, g, b, a] = color.map(|v| v.clamp(0., 1.));
    let [r, g, b] = [r, g, b].map(|n| f64::from(n) * 100.);
    Ok(format!("rgba({r}%,{g}%,{b}%,{a})"))
}
