use super::{
    geometry::{length, transform},
    *,
};
use crate::direct2d::geometry::{Cap, Dash, FillMode, Geometry, Join, StrokeStyleDesc};

#[derive(Clone, Copy)]
pub(super) struct Style<'a> {
    pub fill: &'a str,
    pub stroke: &'a str,
    pub color: &'a str,
    pub fill_mode: FillMode,
    pub fill_opacity: f32,
    pub stroke_opacity: f32,
    pub stroke_width: f32,
    cap: Cap,
    join: Join,
    miter: f32,
    dash: &'a str,
    offset: f32,
    pub hidden: bool,
}

impl Default for Style<'_> {
    fn default() -> Self {
        Self {
            fill: "black",
            stroke: "none",
            color: "context-fill",
            fill_mode: FillMode::Winding,
            fill_opacity: 1.,
            stroke_opacity: 1.,
            stroke_width: 1.,
            cap: Cap::Flat,
            join: Join::Miter,
            miter: 4.,
            dash: "none",
            offset: 0.,
            hidden: false,
        }
    }
}

impl<'a> Style<'a> {
    pub fn inherit(
        mut self,
        el: &'a Element,
        unit: f32,
        context: Option<&SvgGlyphStyle>,
    ) -> Result<Self> {
        let opacity = |value: &str| match value {
            "context-fill-opacity" => Ok(context
                .and_then(SvgGlyphStyle::fill)
                .map_or(1., Brush::opacity)),
            "context-stroke-opacity" => Ok(context
                .and_then(SvgGlyphStyle::stroke)
                .map_or(1., Brush::opacity)),
            _ => length(value, 1.).map(|n| n.clamp(0., 1.)),
        };
        let number = |value: &str, get: fn(&SvgGlyphStyle) -> f32| {
            if value == "context-value" {
                context.map(get).ok_or(INVALID)
            } else {
                length(value, unit)
            }
        };
        let get = |name| el.property(name).filter(|s| *s != "inherit");
        self.fill = get("fill").unwrap_or(self.fill);
        self.stroke = get("stroke").unwrap_or(self.stroke);
        self.color = get("color")
            .filter(|s| *s != "currentColor")
            .unwrap_or(self.color);
        self.dash = get("stroke-dasharray").unwrap_or(self.dash);
        if [self.fill, self.stroke, self.color, self.dash]
            .iter()
            .any(|s| s.len() > 4096)
        {
            return Err(INVALID);
        }
        if let Some(value) = get("fill-rule") {
            self.fill_mode = if value == "evenodd" {
                FillMode::Alternate
            } else {
                FillMode::Winding
            }
        }
        if let Some(value) = get("visibility") {
            self.hidden = value != "visible"
        }
        if let Some(value) = get("fill-opacity") {
            self.fill_opacity = opacity(value)?
        }
        if let Some(value) = get("stroke-opacity") {
            self.stroke_opacity = opacity(value)?
        }
        if let Some(value) = get("stroke-width") {
            self.stroke_width = number(value, SvgGlyphStyle::stroke_width)?
        }
        if let Some(value) = get("stroke-miterlimit") {
            self.miter = length(value, 1.)?
        }
        if let Some(value) = get("stroke-dashoffset") {
            self.offset = number(value, SvgGlyphStyle::dash_offset)?
        }
        if let Some(value) = get("stroke-linecap") {
            self.cap = match value {
                "round" => Cap::Round,
                "square" => Cap::Square,
                _ => Cap::Flat,
            }
        }
        if let Some(value) = get("stroke-linejoin") {
            self.join = match value {
                "round" => Join::Round,
                "bevel" => Join::Bevel,
                _ => Join::Miter,
            }
        }
        Ok(self)
    }
    pub fn stroke_style(
        &self,
        unit: f32,
        context: Option<&SvgGlyphStyle>,
    ) -> Result<StrokeStyleDesc> {
        let mut lengths = Vec::new();
        if self.dash == "context-value" {
            let values = context.ok_or(INVALID)?.dashes();
            lengths.extend(values.iter().map(|v| *v / self.stroke_width));
        } else if self.dash != "none" {
            for item in svgtypes::LengthListParser::from(self.dash) {
                if lengths.len() >= 128 {
                    return Err(INVALID);
                }
                let value = item.map_err(|_| INVALID)?;
                let n = value.number as f32
                    * if value.unit == svgtypes::LengthUnit::Percent {
                        unit / 100.
                    } else {
                        1.
                    };
                if n < 0. {
                    return Err(INVALID);
                }
                lengths.push(n / self.stroke_width);
            }
        }
        if lengths.len() % 2 != 0 {
            lengths.extend_from_within(..);
        }
        Ok(StrokeStyleDesc {
            start: self.cap,
            end: self.cap,
            dash_cap: self.cap,
            join: self.join,
            miter_limit: self.miter,
            dash: if lengths.iter().all(|&v| v == 0.) {
                Dash::Solid
            } else {
                Dash::Custom(lengths)
            },
            dash_offset: self.offset / self.stroke_width,
        })
    }
}

impl Scene<'_> {
    fn color(&self, text: &str, current: &str) -> Result<Color> {
        let mut value = if text == "currentColor" {
            current
        } else {
            text
        };
        if let Some(var) = value
            .strip_prefix("var(--color")
            .and_then(|v| v.strip_suffix(')'))
        {
            let (index, fallback) = var.split_once(',').unwrap_or((var, "black"));
            let index = index.trim().parse::<usize>().map_err(|_| INVALID)?;
            if let Some(color) = self.palette.get(index) {
                return Ok(*color);
            }
            value = fallback.trim();
        }
        if matches!(value, "context-fill" | "currentColor") {
            return Ok(self
                .context
                .and_then(SvgGlyphStyle::fill)
                .and_then(Brush::color)
                .unwrap_or([0., 0., 0., 1.]));
        }
        pod::parse_color(value)
    }
    pub fn brush(
        &mut self,
        g: &Geometry,
        text: &str,
        current: &str,
        opacity: f32,
    ) -> Result<Option<Brush>> {
        let value = if text == "currentColor" {
            current
        } else {
            text
        };
        let brush = match value {
            "none" => return Ok(None),
            "context-stroke" | "context-fill" if self.context.is_some() => {
                let selected = if value == "context-stroke" {
                    SvgGlyphStyle::stroke
                } else {
                    SvgGlyphStyle::fill
                };
                let Some(paint) = self.context.and_then(selected) else {
                    return Ok(None);
                };
                let paint = paint.snapshot();
                paint.set_opacity(1.);
                paint
            }
            "context-stroke" => return Ok(None),
            url if url.starts_with("url(") => {
                let Some((name, fallback)) =
                    url.strip_prefix("url(#").and_then(|s| s.split_once(')'))
                else {
                    return Ok(None);
                };
                if let Some(id) = self.doc.find_element_by_id(name)
                    && matches!(
                        self.doc.tag_name(id),
                        Some("linearGradient" | "radialGradient")
                    )
                {
                    self.gradient(g, id, current)?
                } else {
                    match fallback.trim() {
                        "" | "none" => return Ok(None),
                        color => self
                            .doc
                            .device
                            .create_solid_color_brush(self.color(color, current)?),
                    }
                }
            }
            _ => self
                .doc
                .device
                .create_solid_color_brush(self.color(value, current)?),
        };
        brush.set_opacity(brush.opacity() * opacity);
        Ok(Some(brush))
    }
    fn gradient(&mut self, geometry: &Geometry, id: usize, current: &str) -> Result<Brush> {
        self.gradient_budget = self.gradient_budget.checked_sub(1).ok_or(INVALID)?;
        let gradient = &self.doc.elements[id];
        self.charge(gradient)?;
        let mut stops = Vec::new();
        let mut position = 0.;
        for &child in &gradient.children {
            let stop = &self.doc.elements[child];
            self.charge(stop)?;
            if stop.name != "stop" {
                continue;
            }
            position = stop.length("offset", 1., 0.)?.clamp(position, 1.);
            let mut color = self.color(stop.property("stop-color").unwrap_or("black"), current)?;
            color[3] *= length(stop.property("stop-opacity").unwrap_or("1"), 1.)?.clamp(0., 1.);
            stops.push(GradientStop { position, color });
        }
        let device = &self.doc.device;
        let extend = match gradient.attr("spreadMethod") {
            Some("reflect") => GradientExtend::Mirror,
            Some("repeat") => GradientExtend::Wrap,
            _ => GradientExtend::Clamp,
        };
        let stops = device.create_gradient_stops_with(&stops, GradientGamma::Srgb, extend)?;
        let mut matrix = transform(gradient.attr("gradientTransform"))?;
        let [w, h] = if gradient.attr("gradientUnits") == Some("userSpaceOnUse") {
            self.viewport
        } else {
            let [l, t, r, b] = geometry.bounds(0.25)?;
            matrix = matrix
                .then(Matrix::scale([r - l, b - t]))
                .then(Matrix::translation([l, t]));
            [1.; 2]
        };
        let brush = match gradient.name.as_str() {
            "linearGradient" => device.create_linear_gradient_brush(
                [gradient.length("x1", w, 0.)?, gradient.length("y1", h, 0.)?],
                [gradient.length("x2", w, w)?, gradient.length("y2", h, 0.)?],
                &stops,
            )?,
            "radialGradient" => {
                let x = gradient.length("cx", w, w / 2.)?;
                let y = gradient.length("cy", h, h / 2.)?;
                let unit = w.hypot(h) / 2f32.sqrt();
                let radius = gradient.length("r", unit, unit / 2.)?;
                device.create_radial_gradient_brush(
                    RadialGradient {
                        center: [x, y],
                        origin_offset: [
                            gradient.length("fx", w, x)? - x,
                            gradient.length("fy", h, y)? - y,
                        ],
                        radii: [radius; 2],
                    },
                    &stops,
                )?
            }
            _ => return Err(INVALID),
        };
        brush.set_transform(matrix);
        Ok(brush)
    }
}
