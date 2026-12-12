use super::*;
use directwrite::{FontFace, GlyphImageFormat as Format};

#[derive(Clone)]
struct Strike {
    image: Image,
    offset: Point,
    ppem: f32,
}

#[derive(Default)]
pub(super) struct Strikes {
    lookup: HashMap<(u64, u16, u32), Option<Strike>>,
    bytes: usize,
}

impl Strikes {
    fn glyph(
        &mut self,
        face: &FontFace,
        glyph: u16,
        ppem: u32,
        limit: u32,
    ) -> Result<Option<Strike>> {
        let key = (face.identity(), glyph, ppem);
        if let Some(hit) = self.lookup.get(&key) {
            return Ok(hit.clone());
        }
        let formats = Format::Png as u32 | Format::PremultipliedBgra as u32;
        let strike = match face.glyph_image(glyph, ppem, formats) {
            Err(directwrite::Error::NO_COLOR) => None,
            Err(e) => return Err(e.into()),
            Ok(data) => {
                let [width, height] = data.size;
                if width > limit || height > limit {
                    return Err(Error::UNSUPPORTED);
                }
                let pixels = data.decode_premultiplied_rgba()?;
                let image = Image::new(width, height, PixelFormat::Abgr8888)?;
                image.write_region(
                    crate::graphics::Rect {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height,
                    },
                    |dst| dst.copy_from_slice(&pixels),
                )?;
                Some(Strike {
                    image,
                    offset: data.offset,
                    ppem: data.id.ppem as f32,
                })
            }
        };
        let bytes = strike.as_ref().map_or(0, |s| {
            s.image.width() as usize * s.image.height() as usize * 4
        });
        const LIMIT: usize = 16 * 1024 * 1024;
        if self.lookup.len() >= 4096 || self.bytes + bytes > LIMIT {
            self.lookup.clear();
            self.bytes = 0;
        }
        if bytes <= LIMIT {
            self.lookup.insert(key, strike.clone());
            self.bytes += bytes;
        }
        Ok(strike)
    }
}

impl RenderTarget {
    pub fn draw_color_glyph_run(
        &mut self,
        origin: Point,
        run: &GlyphRun,
        brush: &Brush,
        palette: u32,
    ) {
        if !self.active() {
            return;
        }
        if !run.face.is_color_font() {
            return self.draw_glyph_run(origin, run, brush);
        }
        if let Err(e) = self.color_glyphs(origin, run, brush, palette) {
            self.fail(e);
        }
    }
    fn color_glyphs(
        &mut self,
        [mut x, y]: Point,
        run: &GlyphRun,
        brush: &Brush,
        palette: u32,
    ) -> Result<()> {
        brush.ink(self.device())?;
        let face = &run.face;
        let entries = if face.palette_count() == 0 {
            &[][..]
        } else {
            face.palette_entries(palette, 0, face.palette_entry_count())?
        };
        let mut single = GlyphRun {
            face: face.clone(),
            em_size: run.em_size,
            bidi_level: run.bidi_level,
            sideways: run.sideways,
            glyphs: vec![Glyph::default()],
        };
        let matrix = self.transform();
        let ppem = (matrix.maximum_scale_factor() * run.em_size)
            .round()
            .max(1.) as u32;
        let limit = self.device().maximum_bitmap_size();
        let rtl = run.bidi_level & 1 != 0;
        let mut tint = None;
        for glyph in &run.glyphs {
            single.glyphs[0] = *glyph;
            let layers = face.color_layers(glyph.id)?;
            if !layers.is_empty() {
                for layer in layers {
                    single.glyphs[0].id = layer.glyph;
                    let paint = if layer.palette_index == directwrite::FOREGROUND {
                        brush
                    } else {
                        let color = *entries
                            .get(layer.palette_index as usize)
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        let solid = tint
                            .get_or_insert_with(|| self.device().create_solid_color_brush(color));
                        solid.set_color(color)?;
                        solid.set_opacity(brush.opacity());
                        solid
                    };
                    self.draw_glyph_run([x, y], &single, paint);
                }
            } else if let Some(strike) = self.glyphs.strikes.glyph(face, glyph.id, ppem, limit)? {
                let factor = run.em_size / strike.ppem;
                let left =
                    x + if rtl {
                        -glyph.advance - glyph.offset.advance_offset
                    } else {
                        glyph.offset.advance_offset
                    } + strike.offset[0] * factor;
                let top = y - glyph.offset.ascender_offset + strike.offset[1] * factor;
                let w = strike.image.width() as f32;
                let h = strike.image.height() as f32;
                let ink = Ink {
                    source: Some(strike.image),
                    mode: 2,
                    coords: [0., 0., w, h],
                    color: [brush.opacity(); 4],
                };
                self.emit(
                    [left, top, left + w * factor, top + h * factor],
                    [0.; 2],
                    matrix,
                    ink,
                    self.state.blend,
                );
            } else {
                self.draw_glyph_run([x, y], &single, brush);
            }
            x += if rtl { -glyph.advance } else { glyph.advance };
        }
        Ok(())
    }
}

#[test]
fn ordered_colr_and_bitmap_strikes_share_warm_masks_and_image_storage() {
    let (mut gpu, d, mut target) = super::super::tests::setup();
    let foreground = d.create_solid_color_brush([1.; 4]);
    for (bytes, id) in [
        (font_test_data::COLRV0V1, 168),
        (font_test_data::NOTO_HANDWRITING_SBIX, 7),
    ] {
        let run = GlyphRun {
            face: FontFace::from_bytes(bytes, 0).unwrap(),
            em_size: 15.,
            bidi_level: 0,
            sideways: false,
            glyphs: vec![Glyph {
                id,
                ..Default::default()
            }],
        };
        let mut draw = || {
            target.begin_draw();
            target.draw_color_glyph_run([5., 20.], &run, &foreground, 0);
            target.end_draw(&mut gpu).unwrap();
            let frame = gpu.frames.pop().unwrap();
            (
                frame.spans[0].source.as_ref().unwrap().id(),
                target.glyph_cache_misses(),
            )
        };
        assert_eq!(draw(), draw());
    }
}
