impl Probe {
    async fn verify_partial_cube(&mut self) -> Result<(), JsValue> {
        use dd::CubeFace::{NegativeZ, PositiveX};
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(10, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        let cube = owner
            .create_surface(dd::SurfaceDesc::cube_texture(
                4,
                PixelFormat::Index8,
                PositiveX.caps() | NegativeZ.caps(),
            ))
            .map_err(js)?;
        let neg = cube.cube_face(NegativeZ).map_err(js)?;
        let colors = [(255, 64, 16), (32, 192, 96)];
        // The +X right and -Z left edges touch; their opposite edges have different colors.
        for (face, (red, green, blue), edge) in [(&cube, colors[0], 3), (&neg, colors[1], 0)] {
            let image = face.texture_image().map_err(js)?;
            image
                .try_write(|bytes| {
                    bytes.fill(7);
                    for row in bytes.chunks_exact_mut(image.pitch() as usize) {
                        row[edge] = 8;
                    }
                })
                .map_err(js)?;
            let mut palette = [dd::PaletteEntry::default(); 256];
            palette[7] = dd::PaletteEntry {
                red,
                green,
                blue,
                flags: 0,
            };
            palette[8] = dd::PaletteEntry {
                red: 255,
                green: 0,
                blue: 128,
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
        let point = |pixel: usize, [x, y, z]: [f32; 3]| {
            [
                (pixel as f32).to_bits(),
                0,
                0.5f32.to_bits(),
                1f32.to_bits(),
                u32::MAX,
                x.to_bits(),
                y.to_bits(),
                z.to_bits(),
            ]
        };
        for (pass, (positive_key, negative_key)) in [(8, 8), (7, 8), (8, 7)].into_iter().enumerate()
        {
            d.set_render_state(41, u32::from(pass != 0)).map_err(js)?;
            cube.set_color_key(true, Some((positive_key, positive_key)))
                .map_err(js)?;
            neg.set_color_key(true, Some((negative_key, negative_key)))
                .map_err(js)?;
            let points = [
                point(2 * pass, [1., 0., 0.]),
                point(2 * pass + 1, [0., 0., -1.]),
            ];
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x10144,
                bytemuck::cast_slice(&points),
                2,
                None,
            )
            .map_err(js)?;
        }
        d.set_render_state(41, 0).map_err(js)?;
        d.set_stage_state(0, 12, 4).map_err(js)?;
        d.set_stage_state(0, 15, 0xff00ff00).map_err(js)?;
        for (i, filter) in [1, 2].into_iter().enumerate() {
            d.set_stage_state(0, 16, filter).map_err(js)?;
            d.set_stage_state(0, 17, filter).map_err(js)?;
            d.validate_device().map_err(js)?;
            let probes = [
                point(6 + i * 2, [1., 0., -1.]),
                point(7 + i * 2, [1., 0., -0.625]),
            ];
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x10144,
                bytemuck::cast_slice(&probes),
                2,
                None,
            )
            .map_err(js)?;
        }
        if d.stage_state(0, 13).map_err(js)? != 4 || d.stage_state(0, 14).map_err(js)? != 4 {
            return Err(js("cube sampling changed the caller's address modes"));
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
            0xffff0080,
            0xffff0080,
            0xffff0080,
            0xffff1064,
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
