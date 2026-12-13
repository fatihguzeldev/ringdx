//! Context paint for one OpenType SVG glyph. Brush properties are observed
//! when recording the draw, while the stroke dash array is copied at SetStroke.
use super::*;

#[derive(Clone)]
pub struct SvgGlyphStyle {
    device: Device,
    fill: Option<Brush>,
    stroke: Option<Brush>,
    width: f32,
    dashes: Rc<[f32]>,
    offset: f32,
}

impl Device {
    pub fn create_svg_glyph_style(&self) -> SvgGlyphStyle {
        SvgGlyphStyle {
            device: self.clone(),
            fill: None,
            stroke: None,
            width: 1.,
            dashes: Rc::from([]),
            offset: 1.,
        }
    }
}

impl SvgGlyphStyle {
    pub(crate) const MAX_DASHES: usize = 128;
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn fill(&self) -> Option<&Brush> {
        self.fill.as_ref()
    }
    pub fn stroke(&self) -> Option<&Brush> {
        self.stroke.as_ref()
    }
    pub fn stroke_width(&self) -> f32 {
        self.width
    }
    pub fn dashes(&self) -> &[f32] {
        &self.dashes
    }
    pub fn dash_offset(&self) -> f32 {
        self.offset
    }

    pub fn set_fill(&mut self, brush: Option<&Brush>) -> Result<()> {
        if let Some(brush) = brush {
            self.device.validate(brush.device())?;
        }
        self.fill = brush.cloned();
        Ok(())
    }

    pub fn set_stroke(
        &mut self,
        brush: Option<&Brush>,
        width: f32,
        dashes: &[f32],
        offset: f32,
    ) -> Result<()> {
        if let Some(brush) = brush {
            self.device.validate(brush.device())?;
        }
        if !width.is_finite()
            || width < 0.
            || !offset.is_finite()
            || dashes.len() > Self::MAX_DASHES
            || dashes.iter().any(|&v| v < 0. || !v.is_finite())
        {
            return Err(INVALID);
        }
        self.dashes = Rc::from(dashes);
        self.stroke = brush.cloned();
        self.width = width;
        self.offset = offset;
        Ok(())
    }

    pub(in crate::direct2d) fn snapshot(&self) -> Self {
        Self {
            fill: self.fill().map(Brush::snapshot),
            stroke: self.stroke().map(Brush::snapshot),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Inspect {
        fills: Vec<(Color, f32)>,
        strokes: u32,
    }
    impl CommandSink for Inspect {
        fn command(&mut self, command: &Command) -> Result<()> {
            match command {
                Command::Geometry(_, brush) => {
                    self.fills.push((brush.color().unwrap(), brush.opacity()))
                }
                Command::Stroke(_, brush, width, Some(style)) => {
                    self.strokes += 1;
                    assert_eq!(brush.color(), Some([0., 1., 0., 1.]));
                    assert_eq!(brush.opacity(), 0.25);
                    assert_eq!(*width, 2.);
                    assert_eq!(style.desc().dash_offset, 0.75);
                    assert!(
                        matches!(&style.desc().dash,crate::direct2d::geometry::Dash::Custom(v) if v==&[1.,2.,3.,1.,2.,3.])
                    );
                }
                _ => {}
            }
            Ok(())
        }
    }

    #[test]
    fn inherited_context_values_keep_brush_opacity_independent_and_snapshot_stroke_lengths() {
        let (_, device, _) = crate::direct2d::tests::setup();
        let doc=device.create_svg_document(br#"<svg><g id="glyph1" fill="context-fill" stroke="context-stroke" stroke-width="context-value" stroke-dasharray="context-value" stroke-dashoffset="context-value" stroke-opacity="context-stroke-opacity"><rect x="2" y="2" width="8" height="8" fill-opacity="context-fill-opacity"/><circle cx="6" cy="6" r="3" stroke="none"/></g></svg>"#,[24.;2]).unwrap();
        let fill = device.create_solid_color_brush([1., 0., 0., 1.]);
        let stroke = device.create_solid_color_brush([0., 1., 0., 1.]);
        fill.set_opacity(0.5);
        stroke.set_opacity(0.25);
        let mut style = device.create_svg_glyph_style();
        style.set_fill(Some(&fill)).unwrap();
        style
            .set_stroke(Some(&stroke), 2., &[2., 4., 6.], 1.5)
            .unwrap();
        assert_eq!(style.set_stroke(None, 0., &[0., -1.], 0.), Err(INVALID));
        let (_, foreign, _) = crate::direct2d::tests::setup();
        let brush = foreign.create_solid_color_brush([1.; 4]);
        assert_eq!(
            style.set_fill(Some(&brush)),
            Err(Error::WRONG_RESOURCE_DOMAIN)
        );
        let (list, _) = doc.commands(Some(1), Some(&style), &[]).unwrap();
        fill.set_color([0.; 4]).unwrap();
        stroke.set_opacity(1.);
        let mut inspect = Inspect::default();
        list.stream(&mut inspect).unwrap();
        assert_eq!(inspect.strokes, 1);
        assert_eq!(
            inspect.fills,
            [([1., 0., 0., 1.], 0.5), ([1., 0., 0., 1.], 1.)]
        );
        let (empty, _) = doc
            .commands(Some(1), Some(&device.create_svg_glyph_style()), &[])
            .unwrap();
        let mut inspect = Inspect::default();
        empty.stream(&mut inspect).unwrap();
        assert!(inspect.fills.is_empty());
        assert_eq!(inspect.strokes, 0);
    }
}
