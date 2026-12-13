//! DirectWrite computes coverage in device pixels. The target chooses the
//! color geometry, blend mode, and how long to keep each glyph in an atlas.
mod outline;
use super::{Error, FontFace, Glyph, GlyphRun, Result};
use crate::graphics::coverage;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, LineJoin, StrokeOptions,
    StrokeTessellator, StrokeVertex, VertexBuffers,
    path::{Path, math::point, path::Builder},
};
pub use outline::OutlineSegment;
use skrifa::{
    GlyphId, MetadataProvider,
    instance::Size,
    outline::{DrawSettings, HintingInstance, HintingOptions, OutlinePen},
};

#[derive(Default, Debug)]
pub struct GlyphMask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureType {
    Aliased,
    ClearType,
    Grayscale,
}
impl TextureType {
    fn channels(self) -> i32 {
        if self == Self::ClearType { 3 } else { 1 }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderingParams {
    pub gamma: f32,
    pub enhanced_contrast: f32,
    pub clear_type_level: f32,
    pub grayscale_contrast: f32,
    pub pixel_geometry: u32,
    pub rendering_mode: u32,
    pub grid_fit: u32,
}
impl Default for RenderingParams {
    fn default() -> Self {
        Self {
            gamma: 2.2,
            enhanced_contrast: 1.,
            clear_type_level: 1.,
            grayscale_contrast: 1.,
            pixel_geometry: 1,
            rendering_mode: 0,
            grid_fit: 0,
        }
    }
}
impl RenderingParams {
    pub fn new(gamma: f32, enhanced_contrast: f32, clear_type_level: f32) -> Result<Self> {
        if !(0.0..=256.0).contains(&gamma)
            || gamma == 0.0
            || !enhanced_contrast.is_finite()
            || enhanced_contrast < 0.0
            || !(0.0..=1.0).contains(&clear_type_level)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            gamma,
            enhanced_contrast,
            clear_type_level,
            grayscale_contrast: enhanced_contrast,
            ..Self::default()
        })
    }
    pub fn validate(&self) -> Result<()> {
        Self::new(self.gamma, self.enhanced_contrast, self.clear_type_level)?;
        if !self.grayscale_contrast.is_finite()
            || self.grayscale_contrast < 0.
            || self.pixel_geometry > 2
            || self.rendering_mode > 7
            || self.grid_fit > 2
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
    pub fn blend_params(&self, texture: TextureType, gdi_compatible: bool) -> [f32; 3] {
        if gdi_compatible {
            return [1., 0., 1.];
        }
        if texture == TextureType::Grayscale {
            [self.gamma, self.grayscale_contrast, 0.]
        } else {
            [self.gamma, self.enhanced_contrast, self.clear_type_level]
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RasterSettings {
    pub pixels_per_dip: f32,
    pub transform: [f32; 6],
    pub hinted: bool,
    pub texture: TextureType,
}
impl Default for RasterSettings {
    fn default() -> Self {
        Self {
            pixels_per_dip: 1.,
            transform: [1., 0., 0., 1., 0., 0.],
            hinted: false,
            texture: TextureType::Grayscale,
        }
    }
}

struct Pen {
    path: Builder,
    open: bool,
}
impl Pen {
    fn draw(
        outline: skrifa::outline::OutlineGlyph<'_>,
        settings: DrawSettings<'_>,
    ) -> Result<Path> {
        let mut pen = Self {
            path: Path::builder(),
            open: false,
        };
        outline
            .draw(settings, &mut pen)
            .map_err(|_| Error::FILE_FORMAT)?;
        pen.finish();
        Ok(pen.path.build())
    }

    fn finish(&mut self) {
        if self.open {
            self.close()
        }
    }
}
impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish();
        self.path.begin(point(x, -y));
        self.open = true;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(point(x, -y));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.path.quadratic_bezier_to(point(cx, -cy), point(x, -y));
    }
    fn curve_to(&mut self, cx: f32, cy: f32, ex: f32, ey: f32, x: f32, y: f32) {
        self.path
            .cubic_bezier_to(point(cx, -cy), point(ex, -ey), point(x, -y));
    }
    fn close(&mut self) {
        if self.open {
            self.path.close();
            self.open = false;
        }
    }
}

/// Immutable geometry makes bounds and capacity checks independent of
/// rasterization. The same analysis may be read in several clipped tiles.
pub struct GlyphRunAnalysis {
    mesh: VertexBuffers<[f32; 2], u32>,
    pub(super) texture: TextureType,
    bounds: [i32; 4],
}
impl FontFace {
    /// Match the measuring grid and the face's OpenType gasp range. Explicit
    /// rendering and grid-fit settings override the two choices independently.
    pub fn recommended_rendering_mode(
        &self,
        em: f32,
        dpi: [f32; 2],
        transform: [f32; 6],
        outline_threshold: u32,
        measuring_mode: u32,
        params: RenderingParams,
    ) -> Result<(u32, u32)> {
        use read_fonts::{TableProvider, tables::gasp::GaspRangeBehavior as Gasp};
        params.validate()?;
        if !transform.into_iter().all(f32::is_finite)
            || !dpi.into_iter().all(|v| v > 0. && v.is_finite())
            || measuring_mode > 2
            || outline_threshold > 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        // A sideways glyph swaps the two axes. The larger projected em is
        // invariant under that exchange and is independent of translation.
        let [a, b, c, d, _, _] = transform;
        let ppem = em
            * (a * dpi[0])
                .hypot(b * dpi[1])
                .max((c * dpi[0]).hypot(d * dpi[1]))
            / 96.;
        if !ppem.is_finite() || ppem <= 0. {
            return Err(Error::INVALID_ARGUMENT);
        }
        let flags = self
            .font_ref()
            .gasp()
            .ok()
            .and_then(|table| {
                let ranges = table.gasp_ranges();
                let index = ranges.partition_point(|r| f32::from(r.range_max_ppem()) < ppem);
                ranges.get(index).map(|r| r.range_gasp_behavior())
            })
            .unwrap_or(Gasp::empty());
        let outline = ppem >= if outline_threshold == 0 { 100. } else { 350. };
        let mode = if params.rendering_mode != 0 {
            params.rendering_mode
        } else if outline {
            6
        } else if measuring_mode != 0 {
            measuring_mode + 1
        } else if ppem > 20. || flags.contains(Gasp::GASP_SYMMETRIC_SMOOTHING) {
            5
        } else {
            4
        };
        let fit = if params.grid_fit != 0 {
            params.grid_fit
        } else if !outline
            && (measuring_mode != 0
                || flags.intersects(Gasp::GASP_GRIDFIT | Gasp::GASP_SYMMETRIC_GRIDFIT))
        {
            2
        } else {
            1
        };
        Ok((mode, fit))
    }
    pub fn rasterize(&self, id: u16, em_size: f32, offset: [f32; 2]) -> Result<GlyphMask> {
        let glyph = Glyph {
            id,
            ..Default::default()
        };
        GlyphRunAnalysis::build(
            self,
            em_size,
            &[glyph],
            false,
            false,
            offset,
            Default::default(),
        )?
        .mask()
    }
}
fn position([x, y]: [f32; 2], [gx, gy]: [f32; 2], shear: f32, sideways: bool) -> [f32; 2] {
    let x = x - shear * y;
    if sideways {
        [y + gx, -x + gy]
    } else {
        [x + gx, y + gy]
    }
}

impl GlyphRun {
    pub fn analyze(&self, origin: [f32; 2], settings: RasterSettings) -> Result<GlyphRunAnalysis> {
        GlyphRunAnalysis::build(
            &self.face,
            self.em_size,
            &self.glyphs,
            self.bidi_level & 1 != 0,
            self.sideways,
            origin,
            settings,
        )
    }
}
impl GlyphRunAnalysis {
    fn build(
        face: &FontFace,
        em: f32,
        glyphs: &[Glyph],
        rtl: bool,
        sideways: bool,
        [mut x, y]: [f32; 2],
        settings: RasterSettings,
    ) -> Result<Self> {
        let dpi = settings.pixels_per_dip;
        let size = em * dpi;
        if ![em, dpi, size].iter().all(|v| v.is_finite() && *v > 0.)
            || ![x, y]
                .into_iter()
                .chain(settings.transform)
                .all(f32::is_finite)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        // TrueType outline coordinates are represented as 26.6 fixed point.
        // Reject non-representable scaling before hinting or curve subdivision.
        let [a, b, c, d, tx, ty] = settings.transform;
        let channels = settings.texture.channels() as f32;
        let scale = a.abs().max(b.abs()).max(c.abs()).max(d.abs()).max(1.);
        let tolerance = 1. / (64. * scale * channels);
        if tolerance == 0. || size * scale * channels >= i32::MAX as f32 / 64. {
            return Err(Error::INVALID_ARGUMENT);
        }
        let font = face.font_ref();
        let outlines = font.outline_glyphs();
        let (radius, shear) = face.synthetic_ink(size);
        let mut bold = (radius > 0.).then(|| {
            (
                StrokeTessellator::new(),
                StrokeOptions::default()
                    .with_line_join(LineJoin::Round)
                    .with_line_width(radius * 2.)
                    .with_tolerance(tolerance),
            )
        });
        let size = Size::new(size);
        let location = face.location();
        let hint = settings
            .hinted
            .then(|| HintingInstance::new(&outlines, size, location, HintingOptions::default()))
            .transpose()
            .map_err(|_| Error::FILE_FORMAT)?;
        let mut mesh = VertexBuffers::new();
        let mut tess = FillTessellator::new();
        let options = FillOptions::default()
            .with_fill_rule(FillRule::NonZero)
            .with_tolerance(tolerance);
        for glyph in glyphs {
            let outline = outlines
                .get(GlyphId::new(glyph.id as u32))
                .ok_or(Error::INVALID_ARGUMENT)?;
            let draw = hint.as_ref().map_or_else(
                || DrawSettings::unhinted(size, location),
                |h| DrawSettings::hinted(h, false),
            );
            let path = Pen::draw(outline, draw)?;
            let [gx, gy] = glyph.origin(&mut x, y, rtl)?.map(|v| v * dpi);
            if !gx.is_finite() || !gy.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let transform = |[px, py]: [f32; 2]| {
                let [u, v] = position([px, py], [gx, gy], shear, sideways);
                [
                    (a * u + c * v + tx * dpi) * channels,
                    b * u + d * v + ty * dpi,
                ]
            };
            tess.tessellate_path(
                &path,
                &options,
                &mut BuffersBuilder::new(&mut mesh, |v: FillVertex<'_>| {
                    transform(v.position().to_array())
                }),
            )
            .map_err(|_| Error::FILE_FORMAT)?;
            if let Some((stroke, options)) = &mut bold {
                stroke
                    .tessellate_path(
                        &path,
                        options,
                        &mut BuffersBuilder::new(&mut mesh, |v: StrokeVertex<'_, '_>| {
                            transform(v.position().to_array())
                        }),
                    )
                    .map_err(|_| Error::FILE_FORMAT)?;
            }
        }
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for &[x, y] in &mesh.vertices {
            if ![x, y]
                .iter()
                .all(|v| v.is_finite() && v.abs() < i32::MAX as f32)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            bounds[0] = bounds[0].min((x / channels).floor() as i32);
            bounds[1] = bounds[1].min(y.floor() as i32);
            bounds[2] = bounds[2].max((x / channels).ceil() as i32);
            bounds[3] = bounds[3].max(y.ceil() as i32);
        }
        if mesh.indices.is_empty() {
            bounds = [0; 4];
        }
        Ok(Self {
            mesh,
            texture: settings.texture,
            bounds,
        })
    }
    pub fn bounds(&self) -> [i32; 4] {
        self.bounds
    }
    pub fn required_bytes(&self, [l, t, r, b]: [i32; 4]) -> Result<usize> {
        if l > r || t > b {
            return Err(Error::INVALID_ARGUMENT);
        }
        (l.abs_diff(r) as usize)
            .checked_mul(t.abs_diff(b) as usize)
            .and_then(|n| n.checked_mul(self.texture.channels() as usize))
            .ok_or(Error::INVALID_ARGUMENT)
    }
    pub(super) fn render(&self, [l, t, r, b]: [i32; 4]) -> Result<Vec<u8>> {
        let channels = self.texture.channels();
        let x = |v: i32| v.checked_mul(channels).ok_or(Error::INVALID_ARGUMENT);
        if l == r || t == b {
            return Ok(Vec::new());
        }
        coverage::rasterize(
            &self.mesh.vertices,
            &self.mesh.indices,
            [x(l)?, t, x(r)?, b],
            self.texture == TextureType::Aliased,
        )
        .ok_or(Error::OUT_OF_MEMORY)
    }
    pub fn create_alpha_texture(
        &self,
        kind: TextureType,
        rect: [i32; 4],
        out: &mut [u8],
    ) -> Result<()> {
        if kind != self.texture {
            return Err(Error::INVALID_ARGUMENT);
        }
        let len = self.required_bytes(rect)?;
        if out.len() < len {
            return Err(Error::INSUFFICIENT_BUFFER);
        }
        out[..len].copy_from_slice(&self.render(rect)?);
        Ok(())
    }
    pub fn mask(&self) -> Result<GlyphMask> {
        let [left, top, right, bottom] = self.bounds;
        self.required_bytes(self.bounds)?;
        Ok(GlyphMask {
            left,
            top,
            width: left.abs_diff(right),
            height: top.abs_diff(bottom),
            alpha: self.render(self.bounds)?,
        })
    }
}
#[test]
fn alpha_rects_clip_and_preserve_capacity_and_sample_count() {
    let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let id = face.glyph_index('A');
    let mask = face.rasterize(id, 24., [0., 0.]).unwrap();
    assert!(mask.top < 0 && mask.width > 0 && mask.height > 0);
    assert!(mask.alpha.iter().any(|&a| a != 0 && a != 255));
    let shifted = face.rasterize(id, 24., [1., 2.]).unwrap();
    assert_eq!(mask.alpha, shifted.alpha);
    assert_eq!([mask.left + 1, mask.top + 2], [shifted.left, shifted.top]);
    let run = GlyphRun {
        face,
        em_size: 24.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![Glyph {
            id,
            ..Default::default()
        }],
    };
    for texture in [
        TextureType::Aliased,
        TextureType::ClearType,
        TextureType::Grayscale,
    ] {
        let analysis = run
            .analyze(
                [0., 0.],
                RasterSettings {
                    texture,
                    hinted: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let [l, t, r, b] = analysis.bounds();
        let rect = [l - 1, t - 1, r + 1, b + 1];
        let n = analysis.required_bytes(rect).unwrap();
        assert_eq!(n, ((r - l + 2) * (b - t + 2) * texture.channels()) as usize);
        let mut data = vec![77; n + 7];
        assert_eq!(
            analysis.create_alpha_texture(texture, rect, &mut data[..n - 1]),
            Err(Error::INSUFFICIENT_BUFFER)
        );
        assert!(data.iter().all(|&v| v == 77));
        analysis
            .create_alpha_texture(texture, rect, &mut data)
            .unwrap();
        assert_eq!(&data[n..], &[77; 7]);
        assert_eq!(data[0], 0);
        assert!(data[..n].contains(&255));
        if texture == TextureType::Aliased {
            assert!(data[..n].iter().all(|&v| v == 0 || v == 255));
        } else if texture == TextureType::ClearType {
            assert!(data[..n].chunks_exact(3).any(|rgb| rgb[0] != rgb[2]));
        }
    }
}

#[test]
fn synthetic_styles_reuse_instances_and_expand_ink_without_moving_the_pen() {
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    let id = face.glyph_index('A');
    let base = face.rasterize(id, 48., [0.; 2]).unwrap();
    let ink = |m: &GlyphMask| m.alpha.iter().map(|&a| u64::from(a)).sum::<u64>();
    let mut regular = [super::DesignMetrics::default()];
    face.glyph_metrics(&[id], Default::default(), &mut regular)
        .unwrap();
    for sim in 1..=3 {
        let styled = face.with_simulations(sim).unwrap();
        assert_eq!(styled.simulations(), sim);
        assert!(styled.same_object(&face.with_simulations(sim).unwrap()));
        assert!(styled.with_simulations(0).unwrap().same_object(&face));
        assert!(!styled.same_instance(&face));
        let mask = styled.rasterize(id, 48., [0.; 2]).unwrap();
        assert!(mask.width > base.width);
        if sim & 1 != 0 {
            assert!(ink(&mask) > ink(&base));
        }
        let mut design = [super::DesignMetrics::default()];
        styled
            .glyph_metrics(&[id], Default::default(), &mut design)
            .unwrap();
        assert_eq!(design[0].width, regular[0].width);
        assert!(design[0].right < regular[0].right);
    }
    assert_eq!(
        face.with_simulations(4).unwrap_err(),
        Error::INVALID_ARGUMENT
    );
}
