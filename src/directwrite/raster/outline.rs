//! Unhinted outlines in DIPs, suitable for a winding-fill geometry sink.
use super::*;
use lyon_tessellation::path::{PathEvent, math::Point};

/// Each filled contour begins with a move and ends with an implicit closing line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutlineSegment {
    Begin([f32; 2]),
    Line([f32; 2]),
    Cubic([[f32; 2]; 3]),
    End,
}

fn append(out: &mut Vec<OutlineSegment>, segments: &[OutlineSegment]) -> Result<()> {
    // Bound the expanded run before invoking a guest sink, including repeated
    // compound glyphs and synthetic strokes.
    if out.len() + segments.len() > 1 << 20 {
        return Err(Error::OUT_OF_MEMORY);
    }
    out.try_reserve(segments.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    out.extend_from_slice(segments);
    Ok(())
}

impl GlyphRun {
    pub fn outline(&self) -> Result<Vec<OutlineSegment>> {
        use OutlineSegment::*;
        if !self.em_size.is_finite() || self.em_size <= 0. || self.em_size >= i32::MAX as f32 / 64.
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let outlines = self.face.font_ref().outline_glyphs();
        let (radius, shear) = self.face.synthetic_ink(self.em_size);
        let rtl = self.bidi_level & 1 != 0;
        let mut out = Vec::new();
        let mut x = 0.;
        for glyph in &self.glyphs {
            let baseline = x;
            let origin = glyph.origin(&mut x, 0., rtl)?;
            if radius > 0. {
                // A simulated bold outline is the union of fill and stroke.
                // Use the rasterizer's triangles with consistent winding.
                let mesh = GlyphRunAnalysis::build(
                    &self.face,
                    self.em_size,
                    std::slice::from_ref(glyph),
                    rtl,
                    self.sideways,
                    [baseline, 0.],
                    Default::default(),
                )?
                .mesh;
                for indices in mesh.indices.chunks_exact(3) {
                    let [a, mut b, mut c] = [0, 1, 2].map(|i| mesh.vertices[indices[i] as usize]);
                    if (b[0] - a[0]) * (c[1] - a[1]) < (b[1] - a[1]) * (c[0] - a[0]) {
                        std::mem::swap(&mut b, &mut c);
                    }
                    append(&mut out, &[Begin(a), Line(b), Line(c), End])?;
                }
                continue;
            }
            let outline = outlines
                .get(GlyphId::new(glyph.id as u32))
                .ok_or(Error::INVALID_ARGUMENT)?;
            let settings = DrawSettings::unhinted(Size::new(self.em_size), self.face.location());
            let path = Pen::draw(outline, settings)?;
            let map = |p: Point| {
                let p = position(p.to_array(), origin, shear, self.sideways);
                if p.into_iter().all(f32::is_finite) {
                    Ok(p)
                } else {
                    Err(Error::INVALID_ARGUMENT)
                }
            };
            for event in &path {
                let segment = match event {
                    PathEvent::Begin { at } => Begin(map(at)?),
                    PathEvent::Line { to, .. } => Line(map(to)?),
                    PathEvent::Quadratic { from, ctrl, to } => Cubic([
                        map(from.lerp(ctrl, 2. / 3.))?,
                        map(to.lerp(ctrl, 2. / 3.))?,
                        map(to)?,
                    ]),
                    PathEvent::Cubic {
                        ctrl1, ctrl2, to, ..
                    } => Cubic([map(ctrl1)?, map(ctrl2)?, map(to)?]),
                    PathEvent::End { .. } => End,
                };
                append(&mut out, &[segment])?;
            }
        }
        Ok(out)
    }
}

#[test]
fn outline_preserves_curves_and_applies_the_run_origin_after_sideways_rotation() {
    use OutlineSegment::*;
    let face = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
    let glyph = Glyph {
        id: face.glyph_index('H'),
        advance: 24.,
        ..Default::default()
    };
    let mut run = GlyphRun {
        face,
        em_size: 20.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![glyph],
    };
    let segments = run.outline().unwrap();
    let Begin([x, y]) = segments[0] else { panic!() };
    assert!(segments.iter().any(|s| matches!(s, Cubic(_))));
    assert_eq!(segments.last(), Some(&End));
    run.sideways = true;
    run.bidi_level = 1;
    run.glyphs[0].offset = crate::directwrite::GlyphOffset {
        advance_offset: 2.,
        ascender_offset: 3.,
    };
    assert_eq!(run.outline().unwrap()[0], Begin([y - 26., -x - 3.]));
    run.face = run.face.with_simulations(3).unwrap();
    let bold = run.outline().unwrap();
    assert!(!bold.is_empty());
    for contour in bold.chunks(4) {
        let [Begin(a), Line(b), Line(c), End] = contour else {
            panic!()
        };
        assert!((b[0] - a[0]) * (c[1] - a[1]) >= (b[1] - a[1]) * (c[0] - a[0]));
    }
    run.glyphs.push(Glyph {
        id: u16::MAX,
        ..glyph
    });
    assert_eq!(run.outline(), Err(Error::INVALID_ARGUMENT));
}
