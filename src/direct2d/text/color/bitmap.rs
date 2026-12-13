use super::*;

impl Strike {
    pub(super) fn transform(&self, em_size: f32, placement: Matrix) -> Matrix {
        Matrix::translation(self.offset)
            .then(Matrix::scale([em_size / self.ppem; 2]))
            .then(placement)
    }
}

impl RenderTarget {
    /// Placement includes the glyph baseline, orientation, and world transform.
    /// DPI selects the strike, but the returned matrix remains in world units.
    pub fn color_bitmap_glyph_image(
        &self,
        face: &FontFace,
        glyph: u16,
        em_size: f32,
        placement: Matrix,
        dpi: Point,
        format: Format,
    ) -> Result<(Bitmap, Matrix)> {
        if format == Format::Svg
            || !valid_dpi(dpi)
            || !em_size.is_finite()
            || em_size <= 0.
            || !placement.0.iter().all(|v| v.is_finite())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let device = placement.then(Matrix::scale(dpi.map(|d| d / 96.)));
        let ppem = (device.maximum_scale_factor() * em_size).round().max(1.) as u32;
        let strike = self
            .strikes
            .borrow_mut()
            .glyph(face, glyph, ppem, self.device(), Some(format), None)?
            .ok_or(directwrite::Error::NO_COLOR)?;
        let transform = strike.transform(em_size, placement);
        if !transform.0.iter().all(|v| v.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok((strike.bitmap, transform))
    }

    pub fn draw_color_bitmap_glyph_run(
        &mut self,
        origin: Point,
        run: &GlyphRun,
        format: Format,
        snap: bool,
    ) {
        if self.capture(|| Command::BitmapGlyphs(origin, Rc::new(run.clone()), format, snap))
            || !self.active()
        {
            return;
        }
        if format == Format::Svg {
            self.fail(Error::INVALID_ARGUMENT);
            return;
        }
        let rtl = run.bidi_level & 1 != 0;
        let [mut x, y] = origin;
        for glyph in &run.glyphs {
            let local = placement([x, y], glyph, rtl, run.sideways).then(self.transform());
            let (image, transform) = match self.color_bitmap_glyph_image(
                &run.face,
                glyph.id,
                run.em_size,
                local,
                [96.; 2],
                format,
            ) {
                Ok(image) => image,
                Err(error) => return self.fail(error),
            };
            self.emit_strike(&image, transform, 1., snap);
            x += if rtl { -glyph.advance } else { glyph.advance };
        }
    }

    pub(super) fn emit_strike(
        &mut self,
        bitmap: &Bitmap,
        mut matrix: Matrix,
        opacity: f32,
        snap: bool,
    ) {
        let [a, b, c, d, ..] = matrix.0;
        if snap
            && ((a.abs() == 1. && b == 0. && c == 0. && d.abs() == 1.)
                || (b.abs() == 1. && a == 0. && d == 0. && c.abs() == 1.))
        {
            matrix.0[4] = matrix.0[4].round();
            matrix.0[5] = matrix.0[5].round();
        }

        let [w, h] = bitmap.pixel_size();
        let rect = [0., 0., w as f32, h as f32];
        let ink = Ink {
            source: Some(bitmap.image().clone()),
            mode: 2,
            coords: rect,
            color: [opacity; 4],
        };
        self.emit(rect, [0.; 2], matrix, ink, self.state.blend);
    }
}

#[test]
fn requested_strike_format_placement_snap_and_cache_lifetime() {
    let (mut gpu, device, mut target) = crate::direct2d::tests::setup();
    let face = FontFace::from_bytes(font_test_data::NOTO_HANDWRITING_SBIX, 0).unwrap();
    let raw = face.glyph_image(7, 109, Format::Png as u32).unwrap();
    let [x, y] = raw.offset;
    let offset = Matrix::translation([2.25 - x, 1.75 - y]);
    let get = |format| target.color_bitmap_glyph_image(&face, 7, 109., offset, [96.; 2], format);
    let (image, matrix) = get(Format::Png).unwrap();
    assert_eq!(matrix, Matrix::translation([2.25, 1.75]));
    assert_eq!(image.pixel_size(), raw.size);
    assert_eq!(
        image.copy_from_memory([0, 0, 1, 1], &[0; 4], 4),
        Err(Error::INVALID_TARGET)
    );
    assert_eq!(
        get(Format::Jpeg).err(),
        Some(directwrite::Error::NO_COLOR.into())
    );
    assert_eq!(get(Format::Svg).err(), Some(Error::INVALID_ARGUMENT));
    let (again, _) = get(Format::Png).unwrap();
    assert_eq!(again.storage_id(), image.storage_id());
    let mut run = GlyphRun {
        face,
        em_size: 109.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![Glyph {
            id: 7,
            ..Default::default()
        }],
    };
    let point = [2.25 - x, 1.75 - y];
    for (snap, expected) in [(true, [2., 2.]), (false, [2.25, 1.75])] {
        target.begin_draw();
        target.draw_color_bitmap_glyph_run(point, &run, Format::Png, snap);
        target.end_draw(&mut gpu).unwrap();
        let frame = gpu.frames.last().unwrap();
        assert_eq!(
            frame.spans[0].source.as_ref().unwrap().id(),
            image.storage_id()
        );
        assert_eq!(frame.quads[0].bounds[..2], expected);
    }
    device.clear_color_glyph_cache();
    run.em_size = 54.5;
    target.begin_draw();
    target.draw_color_bitmap_glyph_run([2.25 - x * 0.5, 1.75 - y * 0.5], &run, Format::Png, true);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(
        gpu.frames.last().unwrap().quads[0].bounds[..2],
        [2.25, 1.75]
    );
    assert_eq!(image.pixel_size(), raw.size);
}
