impl Probe {
    async fn verify_partial_cube(&mut self) -> Result<(), JsValue> {
        use dd::CubeFace::{NegativeZ, PositiveX};
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(6, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        let cube = owner
            .create_surface(dd::SurfaceDesc::cube_texture(
                2,
                PixelFormat::Index8,
                PositiveX.caps() | NegativeZ.caps(),
            ))
            .map_err(js)?;
        let neg = cube.cube_face(NegativeZ).map_err(js)?;
        let colors = [(255, 64, 16), (32, 192, 96)];
        for (face, (red, green, blue)) in [(&cube, colors[0]), (&neg, colors[1])] {
            face.texture_image()
                .map_err(js)?
                .try_write(|bytes| bytes.fill(7))
                .map_err(js)?;
            let mut palette = [dd::PaletteEntry::default(); 256];
            palette[7] = dd::PaletteEntry {
                red,
                green,
                blue,
                flags: 0,
            };
            face.set_palette(Some(dd::Palette::new(4, &palette).map_err(js)?))
                .map_err(js)?;
        }
        let mut d = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
        d.set_texture(0, Some(&cube)).map_err(js)?;
        d.set_stage_state(0, 1, 2).map_err(js)?;
        d.set_render_state(22, 1).map_err(js)?;
        d.clear(&mut self.renderer, &[], Some(0xff0000ff), None, None)
            .map_err(js)?;
        d.begin_scene().map_err(js)?;
        for (pass, (positive_key, negative_key)) in [(8, 8), (7, 8), (8, 7)].into_iter().enumerate()
        {
            d.set_render_state(41, u32::from(pass != 0)).map_err(js)?;
            cube.set_color_key(true, Some((positive_key, positive_key)))
                .map_err(js)?;
            neg.set_color_key(true, Some((negative_key, negative_key)))
                .map_err(js)?;
            let mut points = Vec::new();
            for (i, [x, y, z]) in [[1.0f32, 0., 0.], [0., 0., -1.]].into_iter().enumerate() {
                for w in [
                    ((2 * pass + i) as f32).to_bits(),
                    0,
                    0.5f32.to_bits(),
                    1f32.to_bits(),
                    u32::MAX,
                    x.to_bits(),
                    y.to_bits(),
                    z.to_bits(),
                ] {
                    points.extend(w.to_le_bytes());
                }
            }
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x10144,
                &points,
                2,
                None,
            )
            .map_err(js)?;
        }
        d.end_scene().map_err(js)?;
        let image = target.render_image().map_err(js)?;
        self.renderer.readback(&image).await.map_err(js)?;
        let expected = [
            0xffff4010u32,
            0xff20c060,
            0xff0000ff,
            0xff20c060,
            0xffff4010,
            0xff0000ff,
        ];
        image
            .try_read(|b| {
                for (i, word) in expected.into_iter().enumerate() {
                    let texel = &b[i * 4..i * 4 + 4];
                    if texel != word.to_le_bytes() {
                        return Err(js(format!(
                            "partial indexed cube at {i}: {texel:?}, expected {word:08x}"
                        )));
                    }
                }
                Ok(())
            })
            .map_err(js)?
    }
}
