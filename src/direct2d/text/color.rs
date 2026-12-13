use super::*;
mod bitmap;
mod svg;
use directwrite::{FontFace, GlyphImageFormat as Format};

#[derive(Clone)]
struct Strike {
    bitmap: Bitmap,
    offset: Point,
    ppem: f32,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Key {
    face: u64,
    glyph: u16,
    ppem: u32,
    format: Option<Format>,
    paint: Option<(u32, [u32; 4])>,
}

#[derive(Default)]
pub(in crate::direct2d) struct Strikes {
    lookup: HashMap<Key, Option<Strike>>,
    budget: u64,
    bytes: u64,
    entries: usize,
    svg: svg::Cache,
}

impl Strikes {
    pub(in crate::direct2d) fn clear(&mut self) {
        *self = Self {
            budget: self.budget,
            ..Self::default()
        };
    }
    pub(in crate::direct2d) fn set_budget(&mut self, budget: u64) {
        self.budget = budget;
        if budget == 0 || self.bytes > budget {
            self.clear();
        }
    }

    // Both representations draw from one device budget. An oversized
    // uncached glyph must not evict the entire working set.
    fn admit(&mut self, bytes: u64) -> bool {
        if self.budget == 0 || bytes > self.budget {
            return false;
        }
        if self.entries >= 4096 || self.bytes > self.budget - bytes {
            self.clear();
        }
        self.bytes += bytes;
        self.entries += 1;
        true
    }

    fn glyph(
        &mut self,
        face: &FontFace,
        glyph: u16,
        ppem: u32,
        device: &Device,
        format: Option<Format>,
        paint: Option<(&[directwrite::paint::Paint], u32, Color)>,
    ) -> Result<Option<Strike>> {
        let limit = device.maximum_bitmap_size();
        let key = Key {
            format,
            face: face.identity(),
            glyph,
            ppem,
            paint: paint.map(|(_, index, color)| (index, color.map(f32::to_bits))),
        };

        if let Some(hit) = self.lookup.get(&key) {
            return Ok(hit.clone());
        }
        let formats = Format::Png as u32
            | Format::Jpeg as u32
            | Format::Tiff as u32
            | Format::PremultipliedBgra as u32;
        let strike = if let Some((tree, index, color)) = paint {
            let palette = face.palette_entries(index, 0, face.palette_entry_count())?;
            paint::render(face, tree, palette, color, ppem, limit)?.map(|(offset, image)| Strike {
                bitmap: device.glyph_bitmap(image),
                offset,
                ppem: ppem as f32,
            })
        } else {
            match face.glyph_image(glyph, ppem, format.map_or(formats, |f| f as u32)) {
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
                        bitmap: device.glyph_bitmap(image),
                        offset: data.offset,
                        ppem: data.id.ppem as f32,
                    })
                }
            }
        };
        let bytes = strike.as_ref().map_or(0, |s| {
            let image = s.bitmap.image();
            u64::from(image.pitch()) * u64::from(image.height())
        });
        if self.admit(bytes) {
            self.lookup.insert(key, strike.clone());
        }
        Ok(strike)
    }
}

fn placement([x, y]: Point, glyph: &Glyph, rtl: bool, sideways: bool) -> Matrix {
    let origin = [
        x + if rtl {
            -glyph.advance - glyph.offset.advance_offset
        } else {
            glyph.offset.advance_offset
        },
        y - glyph.offset.ascender_offset,
    ];
    let orientation = if sideways {
        Matrix([0., -1., 1., 0., 0., 0.])
    } else {
        Matrix::IDENTITY
    };
    orientation.then(Matrix::translation(origin))
}

impl RenderTarget {
    pub fn draw_color_glyph_run(
        &mut self,
        origin: Point,
        run: &GlyphRun,
        brush: &Brush,
        palette: u32,
    ) {
        self.draw_styled_color_glyph_run(origin, run, brush, palette, None, true);
    }
    pub(in crate::direct2d) fn draw_styled_color_glyph_run(
        &mut self,
        origin: Point,
        run: &GlyphRun,
        brush: &Brush,
        palette: u32,
        style: Option<&SvgGlyphStyle>,
        snap: bool,
    ) {
        if self.capture(|| {
            let run = Rc::new(run.clone());
            if style.is_none() && snap {
                Command::ColorGlyphs(origin, run, brush.clone(), palette)
            } else {
                Command::StyledColorGlyphs(
                    origin,
                    run,
                    brush.clone(),
                    palette,
                    style.cloned(),
                    snap,
                )
            }
        }) || !self.active()
        {
            return;
        }
        if !run.face.is_color_font() {
            return self.draw_glyph_run(origin, run, brush);
        }
        if let Err(e) = self.color_glyphs(origin, run, brush, palette, style, snap) {
            self.fail(e);
        }
    }
    fn color_glyphs(
        &mut self,
        [mut x, y]: Point,
        run: &GlyphRun,
        brush: &Brush,
        palette: u32,
        style: Option<&SvgGlyphStyle>,
        snap: bool,
    ) -> Result<()> {
        brush.ink(self.device())?;
        let mut context = style.cloned();
        if let Some(context) = &mut context {
            self.device().validate(context.device())?;
            if context.fill().is_none() {
                context.set_fill(Some(brush))?;
            }
        }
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
        let rtl = run.bidi_level & 1 != 0;
        let mut tint = None;
        for glyph in &run.glyphs {
            single.glyphs[0] = *glyph;
            let tree = face.paint_tree(glyph.id)?;
            let paint = tree
                .as_deref()
                .zip(brush.color())
                .map(|(tree, color)| (tree, palette, color));
            let layers = face.color_layers(glyph.id)?;
            let local = placement([x, y], glyph, rtl, run.sideways);
            if paint.is_none() && !layers.is_empty() {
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
            } else if paint.is_none()
                && face.glyph_image_formats() & Format::Svg as u32 != 0
                && let Some((commands, transform)) = (if let Some(style) = &context {
                    self.styled_svg_glyph_image(face, glyph.id, run.em_size, local, style, palette)?
                } else {
                    self.svg_glyph_image(face, glyph.id, run.em_size, local, brush, palette)?
                })
            {
                self.svg_glyph(
                    &commands,
                    transform,
                    if context.is_some() {
                        1.
                    } else {
                        brush.opacity()
                    },
                );
            } else if let Some(strike) = {
                let mut strikes = self.strikes.borrow_mut();
                strikes.glyph(face, glyph.id, ppem, self.device(), None, paint)?
            } {
                let matrix = strike.transform(run.em_size, local.then(matrix));
                self.emit_strike(
                    &strike.bitmap,
                    matrix,
                    brush.opacity(),
                    snap && paint.is_none(),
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

#[test]
fn painted_gradients_use_the_same_cached_image_until_foreground_or_scale_changes() {
    let (mut gpu, d, mut target) = super::super::tests::setup();
    let foreground = d.create_solid_color_brush([1.; 4]);
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    let id = (0..face.metrics().glyph_count as u16)
        .find(|&id| face.paint_tree(id).unwrap().is_some())
        .unwrap();
    let mut run = GlyphRun {
        face,
        em_size: 18.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![Glyph {
            id,
            ..Default::default()
        }],
    };
    let mut draw = |run: &GlyphRun| {
        target.begin_draw();
        target.draw_color_glyph_run([4., 21.], run, &foreground, 0);
        target.end_draw(&mut gpu).unwrap();
        let frame = gpu.frames.pop().unwrap();
        let image = frame.spans[0].source.as_ref().unwrap();
        assert_eq!(image.format(), PixelFormat::Abgr8888);
        image.id()
    };
    let first = draw(&run);
    assert_eq!(first, draw(&run));
    foreground.set_color([0.25, 0.25, 0.25, 1.]).unwrap();
    let tinted = draw(&run);
    assert_ne!(first, tinted);
    run.em_size = 20.;
    assert_ne!(tinted, draw(&run));
}

#[test]
fn bitmap_budget_is_shared_and_eviction_keeps_application_images_alive() {
    let (_, device, first) = super::super::tests::setup();
    let second = device.create_device_context();
    let face = FontFace::from_bytes(font_test_data::NOTO_HANDWRITING_SBIX, 0).unwrap();
    let load = |target: &RenderTarget| {
        target
            .strikes
            .borrow_mut()
            .glyph(&face, 7, 16, &device, None, None)
            .unwrap()
            .unwrap()
            .bitmap
            .image()
            .clone()
    };
    let original = load(&first);
    let bytes = u64::from(original.pitch()) * u64::from(original.height());
    device.set_maximum_color_glyph_cache_memory(bytes);
    assert_eq!(original.id(), load(&second).id());
    device.set_maximum_color_glyph_cache_memory(bytes - 1);
    assert_ne!(original.id(), load(&first).id());
    assert_ne!(load(&first).id(), load(&second).id());
    assert_eq!(first.strikes.borrow().bytes, 0);
    device.set_maximum_color_glyph_cache_memory(u64::MAX);
    assert_eq!(device.maximum_color_glyph_cache_memory(), u64::MAX);
    let stored = load(&second);
    assert_eq!(load(&first).id(), stored.id());
    device.clear_color_glyph_cache();
    assert_ne!(load(&first).id(), stored.id());
    assert_eq!(original.width(), stored.width());
}
