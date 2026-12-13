//! Rasterize a COLRv1 tree only on a cache miss. The result uses the same
//! retained premultiplied image path as embedded bitmap strikes.
use super::*;
use directwrite::{
    FontFace,
    paint::{CompositeMode, Extend, Gradient, Paint},
};
mod blend;
mod gradient;

fn outline(face: &FontFace, id: u16, m: Matrix) -> Result<directwrite::GlyphRunAnalysis> {
    let run = GlyphRun {
        face: face.clone(),
        em_size: face.metrics().units_per_em as f32,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![Glyph {
            id,
            ..Default::default()
        }],
    };
    // Glyph analysis takes y-down outlines while COLR matrices are y-up.
    let transform = Matrix::scale([1., -1.]).then(m);
    run.analyze(
        [0.; 2],
        RasterSettings {
            transform: transform.0,
            ..Default::default()
        },
    )
    .map_err(Into::into)
}

fn bounds(face: &FontFace, nodes: &[Paint], m: Matrix) -> Result<Option<Rect>> {
    let mut result: Option<Rect> = None;
    for node in nodes {
        let rect = match node {
            Paint::ClipBox(rect, _) => Some(m.bounds(*rect)),
            Paint::ClipGlyph(id, _) => Some(outline(face, *id, m)?.bounds().map(|n| n as f32)),
            Paint::Transform(t, children) => bounds(face, children, Matrix(*t).then(m))?,
            Paint::Layer(_, children) | Paint::ColorGlyph(_, children) => {
                bounds(face, children, m)?
            }
            // A top-level unbounded paint has no finite bitmap representation.
            _ => return Err(Error::UNSUPPORTED),
        };
        if let Some([x, y, r, b]) = rect {
            if ![x, y, r, b]
                .into_iter()
                .all(|v| v.is_finite() && v.abs() < i32::MAX as f32)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if x < r && y < b {
                result = Some(result.map_or([x, y, r, b], |prev| {
                    [
                        prev[0].min(x),
                        prev[1].min(y),
                        prev[2].max(r),
                        prev[3].max(b),
                    ]
                }));
            }
        }
    }
    Ok(result)
}

fn filled<T: Copy>(len: usize, value: T) -> Result<Vec<T>> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(len)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    result.resize(len, value);
    Ok(result)
}

// Sibling layers never coexist. Retain one coverage byte per nested clip
// and one premultiplied float buffer per isolated layer on the deepest path.
fn scratch_stride(nodes: &[Paint]) -> usize {
    nodes
        .iter()
        .map(|node| match node {
            Paint::Transform(_, children) | Paint::ColorGlyph(_, children) => {
                scratch_stride(children)
            }
            Paint::Layer(_, children) => size_of::<Color>() + scratch_stride(children),
            Paint::ClipBox(_, children) | Paint::ClipGlyph(_, children) => {
                1 + scratch_stride(children)
            }
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

struct Surface<'a> {
    face: &'a FontFace,
    palette: &'a [Color],
    foreground: Color,
    bounds: [i32; 4],
    budget: usize,
}

impl Surface<'_> {
    fn resolve(&self, i: u16, a: f32) -> Color {
        let color = if i == directwrite::FOREGROUND {
            self.foreground
        } else {
            self.palette[i as usize]
        };
        brush::premultiply(color, a)
    }
    fn draw(
        &mut self,
        nodes: &[Paint],
        m: Matrix,
        coverage: &[u8],
        dst: &mut [Color],
    ) -> Result<()> {
        let [x, y, r, _] = self.bounds;
        let width = (r - x) as usize;
        for node in nodes {
            // Charge total work independently from peak live bytes.
            let work = match node {
                Paint::Transform(..) | Paint::ColorGlyph(..) => 0,
                Paint::ClipBox(..) | Paint::ClipGlyph(..) => 2,
                Paint::Layer(..) => 16,
                _ => 1,
            };
            self.budget = self
                .budget
                .checked_sub(dst.len() * work)
                .ok_or(Error::OUT_OF_MEMORY)?;
            match node {
                Paint::ColorGlyph(_, children) => self.draw(children, m, coverage, dst)?,
                Paint::Transform(t, children) => {
                    self.draw(children, Matrix(*t).then(m), coverage, dst)?
                }
                Paint::ClipBox(_, children) | Paint::ClipGlyph(_, children) => {
                    let mut mask = match node {
                        Paint::ClipBox([l, t, r, b], _) => {
                            let v = [[*l, *t], [*r, *t], [*r, *b], [*l, *b]].map(|p| m.point(p));
                            crate::graphics::coverage::rasterize(
                                &v,
                                &[0, 1, 2, 0, 2, 3],
                                self.bounds,
                                false,
                            )
                            .ok_or(Error::OUT_OF_MEMORY)?
                        }
                        Paint::ClipGlyph(id, _) => {
                            let mut mask = filled(dst.len(), 0)?;
                            outline(self.face, *id, m)?.create_alpha_texture(
                                TextureType::Grayscale,
                                self.bounds,
                                &mut mask,
                            )?;
                            mask
                        }
                        _ => unreachable!(),
                    };
                    for (v, &c) in mask.iter_mut().zip(coverage) {
                        *v = ((*v as u16 * c as u16 + 127) / 255) as u8;
                    }
                    self.draw(children, m, &mask, dst)?;
                }
                Paint::Layer(mode, children) => {
                    let mut layer = filled(dst.len(), [0.; 4])?;
                    self.draw(children, m, coverage, &mut layer)?;
                    for (d, s) in dst.iter_mut().zip(layer) {
                        *d = blend::composite(*mode, s, *d);
                    }
                }
                Paint::Solid { index, alpha } => {
                    let color = self.resolve(*index, *alpha);
                    for (d, &c) in dst.iter_mut().zip(coverage) {
                        if c != 0 {
                            *d = blend::composite(
                                CompositeMode::SrcOver,
                                color.map(|v| v * (c as f32 / 255.)),
                                *d,
                            );
                        }
                    }
                }
                Paint::Gradient {
                    geometry,
                    stops,
                    extend,
                } => {
                    let Some(inverse) = m.inverse() else {
                        continue;
                    };
                    let mut resolved = Vec::new();
                    resolved
                        .try_reserve_exact(stops.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    resolved.extend(
                        stops
                            .iter()
                            .map(|s| (s.offset, self.resolve(s.palette_index, s.alpha))),
                    );
                    for (i, (d, &c)) in dst.iter_mut().zip(coverage).enumerate() {
                        if c == 0 {
                            continue;
                        }
                        let p = inverse.point([
                            x as f32 + (i % width) as f32 + 0.5,
                            y as f32 + (i / width) as f32 + 0.5,
                        ]);
                        let color = gradient::sample(p, geometry, &resolved, *extend);
                        *d = blend::composite(
                            CompositeMode::SrcOver,
                            color.map(|v| v * (c as f32 / 255.)),
                            *d,
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn render(
    face: &FontFace,
    tree: &[Paint],
    palette: &[Color],
    foreground: Color,
    ppem: u32,
    limit: u32,
) -> Result<Option<(Point, Image)>> {
    let scale = ppem as f32 / f32::from(face.metrics().units_per_em);
    let matrix = Matrix::scale([scale, -scale]);
    let Some([l, t, r, b]) = bounds(face, tree, matrix)? else {
        return Ok(None);
    };
    let bounds = [l.floor(), t.floor(), r.ceil(), b.ceil()].map(|v| v as i32);
    let w = bounds[0].abs_diff(bounds[2]);
    let h = bounds[1].abs_diff(bounds[3]);
    // The final RGBA output replaces the coverage and scratch masks.
    let stride = size_of::<Color>() + (1 + scratch_stride(tree)).max(4);
    let count = w
        .checked_mul(h)
        .filter(|&n| n as usize <= (64 * 1024 * 1024) / stride && w <= limit && h <= limit)
        .ok_or(Error::OUT_OF_MEMORY)? as usize;
    let mut surface = Surface {
        face,
        palette,
        foreground,
        bounds,
        budget: 64 * 1024 * 1024,
    };
    let mut pixels = filled(count, [0.; 4])?;
    surface.draw(tree, matrix, &filled(count, 255)?, &mut pixels)?;
    let image = Image::new(w, h, PixelFormat::Abgr8888)?;
    image.write_region(
        crate::graphics::Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        |dst| {
            for (dst, p) in dst.chunks_exact_mut(4).zip(pixels) {
                dst.copy_from_slice(&p.map(|v| (v * 255.).round() as u8));
            }
        },
    )?;
    Ok(Some(([bounds[0] as f32, bounds[1] as f32], image)))
}

#[test]
fn nested_clips_and_layer_blend_are_rasterized_at_pixel_centers() {
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    let red = Paint::Solid {
        index: 0,
        alpha: 1.,
    };
    let blue = Paint::Solid {
        index: directwrite::FOREGROUND,
        alpha: 0.5,
    };
    let layer = Paint::Layer(CompositeMode::SrcOver, Box::new([blue]));
    let right = Paint::Transform(
        Matrix::translation([1., 0.]).0,
        Box::new([Paint::ClipBox([0., 0., 1., 1.], Box::new([layer]))]),
    );
    let tree = [Paint::ClipBox([0., 0., 2., 1.], Box::new([red, right]))];
    let (offset, image) = render(
        &face,
        &tree,
        &[[1., 0., 0., 1.]],
        [0., 0., 1., 1.],
        face.metrics().units_per_em.into(),
        128,
    )
    .unwrap()
    .unwrap();
    assert_eq!(offset, [0., -1.]);
    image
        .try_read(|v| assert_eq!(&v[..8], &[255, 0, 0, 255, 128, 0, 128, 255]))
        .unwrap();
}

#[test]
fn empty_clips_and_oversized_nested_layers_do_not_allocate_images() {
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    let raster = |rect, children| {
        render(
            &face,
            &[Paint::ClipBox(rect, children)],
            &[],
            [1.; 4],
            face.metrics().units_per_em.into(),
            4096,
        )
    };
    assert!(raster([0., 0., 0., 2.], Box::new([])).unwrap().is_none());
    let layer = || Paint::Layer(CompositeMode::SrcOver, Box::new([]));
    let siblings = [layer(), layer()];
    assert_eq!(scratch_stride(&siblings), size_of::<Color>());
    let nested = Paint::Layer(CompositeMode::SrcOver, Box::new(siblings));
    assert!(matches!(
        raster([0., 0., 1200., 1200.], Box::new([nested])),
        Err(Error::OUT_OF_MEMORY)
    ));
}
