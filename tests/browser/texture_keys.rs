#[wasm_bindgen]
impl Probe {
    pub async fn verify_texture_keys(&mut self) -> Result<(), JsValue> {
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(4, 2, PixelFormat::Argb8888))
            .map_err(js)?;
        let mut d = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
        d.set_render_state(41, 1).map_err(js)?;
        d.set_render_state(22, 1).map_err(js)?;
        d.clear(&mut self.renderer, &[], Some(0xff00_00ff), None, None)
            .map_err(js)?;
        d.begin_scene().map_err(js)?;
        for row in 0..2 {
            let fmt = [PixelFormat::Index8, PixelFormat::Argb8888][row];
            let src = owner
                .create_surface(dd::SurfaceDesc::texture(2, 1, fmt))
                .map_err(js)?;
            let native = src.texture_image().map_err(js)?;
            let keys = if row == 0 {
                native
                    .try_write(|b| b[..2].copy_from_slice(&[4, 5]))
                    .map_err(js)?;
                let mut colors = [dd::PaletteEntry::default(); 256];
                colors[4].green = 255;
                colors[5].green = 255;
                src.set_palette(Some(dd::Palette::new(4, &colors).map_err(js)?))
                    .map_err(js)?;
                [(3, 4), (5, 6)]
            } else {
                native
                    .try_write(|b| b[..8].copy_from_slice(&[0, 255, 0, 0, 0, 255, 0, 128]))
                    .map_err(js)?;
                [(0x0000_ff00, 0x0000_ff00), (0x8000_ff00, 0x8000_ff00)]
            };
            d.set_texture(0, Some(&src)).map_err(js)?;
            for (pass, key) in keys.into_iter().enumerate() {
                src.set_color_key(true, Some(key)).map_err(js)?;
                let mut bytes = Vec::new();
                for i in 0..2 {
                    for word in [
                        ((2 * pass + i) as f32).to_bits(),
                        (row as f32).to_bits(),
                        0.5f32.to_bits(),
                        1f32.to_bits(),
                        u32::MAX,
                        (0.25 + 0.5 * i as f32).to_bits(),
                        0.5f32.to_bits(),
                    ] {
                        bytes.extend(word.to_le_bytes());
                    }
                }
                d.draw_primitive(
                    &mut self.renderer,
                    d3d::Primitive::Points,
                    0x144,
                    &bytes,
                    2,
                    None,
                )
                .map_err(js)?;
            }
        }
        d.end_scene().map_err(js)?;
        let image = target.render_image().map_err(js)?;
        self.renderer.readback(&image).await.map_err(js)?;
        let blue = [255, 0, 0, 255];
        let pixels = image.try_read(|b| b.to_vec()).map_err(js)?;
        let expected = [
            blue,
            [0, 255, 0, 255],
            [0, 255, 0, 255],
            blue,
            blue,
            [0, 255, 0, 128],
            [0, 255, 0, 0],
            blue,
        ]
        .concat();
        if pixels != expected {
            return Err(js(format!("source texture color-key coverage: {pixels:?}")));
        }
        self.verify_filtered_textures().await?;
        self.verify_partial_cube().await?;
        self.verify_texture_borders().await?;
        Ok(())
    }
}

impl Probe {
    async fn verify_filtered_textures(&mut self) -> Result<(), JsValue> {
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(32, 8, PixelFormat::Argb8888))
            .map_err(js)?;
        let mut d = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
        d.set_render_state(22, 1).map_err(js)?;
        d.set_stage_state(0, 1, 2).map_err(js)?;
        d.clear(&mut self.renderer, &[], Some(0xff00_00ff), None, None)
            .map_err(js)?;
        d.begin_scene().map_err(js)?;
        let vertex = |data: &mut Vec<u8>, x: f32, y: f32, uv: &[f32]| {
            for word in [
                x.to_bits(),
                y.to_bits(),
                0.5f32.to_bits(),
                1f32.to_bits(),
                u32::MAX,
            ] {
                data.extend(word.to_le_bytes());
            }
            for &v in uv {
                data.extend(v.to_le_bytes());
            }
        };
        let src = owner
            .create_surface(dd::SurfaceDesc::texture(2, 1, PixelFormat::Index8))
            .map_err(js)?;
        let mut colors = [dd::PaletteEntry::default(); 256];
        for color in &mut colors[4..=5] {
            color.green = 255;
        }
        src.set_palette(Some(dd::Palette::new(4, &colors).map_err(js)?))
            .map_err(js)?;
        src.texture_image()
            .map_err(js)?
            .try_write(|b| b[..2].copy_from_slice(&[4, 5]))
            .map_err(js)?;
        src.set_color_key(true, Some((4, 4))).map_err(js)?;
        d.set_texture(0, Some(&src)).map_err(js)?;
        d.set_render_state(41, 1).map_err(js)?;
        d.set_render_state(144, 1).map_err(js)?;
        d.set_stage_state(0, 12, 3).map_err(js)?;
        d.set_stage_state(0, 16, 2).map_err(js)?;
        d.set_stage_state(0, 17, 2).map_err(js)?;
        d.validate_device().map_err(js)?;
        let mut points = Vec::new();
        for (x, u) in [0.25, 0.5, 0.75].into_iter().enumerate() {
            vertex(&mut points, x as f32, 0., &[u, 0.5]);
        }
        d.draw_primitive(
            &mut self.renderer,
            d3d::Primitive::Points,
            0x144,
            &points,
            3,
            None,
        )
        .map_err(js)?;
        d.set_render_state(15, 1).map_err(js)?;
        d.set_render_state(25, 5).map_err(js)?;
        let mut keyed = Vec::new();
        vertex(&mut keyed, 3., 0., &[0.25, 0.5]);
        d.draw_primitive(
            &mut self.renderer,
            d3d::Primitive::Points,
            0x144,
            &keyed,
            1,
            None,
        )
        .map_err(js)?;
        d.set_render_state(15, 0).map_err(js)?;
        d.set_render_state(144, 0).map_err(js)?;
        d.validate_device().map_err(js)?;
        let mut hard = Vec::new();
        for (i, u) in [0.25, 0.5, 0.734375, 0.75, 1.5].into_iter().enumerate() {
            vertex(&mut hard, 4. + i as f32, 0., &[u, 0.5]);
        }
        d.set_stage_state(0, 13, 4).map_err(js)?;
        d.set_stage_state(0, 15, 0xffff00ff).map_err(js)?;
        d.draw_primitive(
            &mut self.renderer,
            d3d::Primitive::Points,
            0x144,
            &hard,
            5,
            None,
        )
        .map_err(js)?;
        d.set_stage_state(0, 13, 3).map_err(js)?;
        let corner = owner
            .create_surface(dd::SurfaceDesc::texture(2, 2, PixelFormat::Argb8888))
            .map_err(js)?;
        corner
            .texture_image()
            .map_err(js)?
            .try_write(|b| {
                b.fill(255);
                b[..4].fill(0);
            })
            .map_err(js)?;
        corner.set_color_key(true, Some((0, 0))).map_err(js)?;
        d.set_texture(0, Some(&corner)).map_err(js)?;
        let near_center = 0.75 - 1. / 512.; // One 1/256-texel step on each axis.
        for pass in 0..2 {
            if pass == 1 {
                // The first draw still references the old key mask.
                corner
                    .texture_image()
                    .map_err(js)?
                    .try_write(|bytes| bytes.fill(255))
                    .map_err(js)?;
            }
            let mut corner_samples = Vec::new();
            for (i, uv) in [[near_center, near_center], [0.75, near_center]]
                .into_iter()
                .enumerate()
            {
                vertex(&mut corner_samples, (9 + 2 * pass + i) as f32, 0., &uv);
            }
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x144,
                &corner_samples,
                2,
                None,
            )
            .map_err(js)?;
        }
        d.set_render_state(41, 0).map_err(js)?;

        let mut desc = dd::SurfaceDesc::texture(4, 4, PixelFormat::Argb8888);
        desc.mip_levels = 3;
        desc.managed = true;
        let mip = owner.create_surface(desc).map_err(js)?;
        let paint = |surface: &dd::Surface, color: u32| -> Result<(), JsValue> {
            surface
                .texture_image()
                .map_err(js)?
                .try_write(|b| {
                    for p in b.chunks_exact_mut(4) {
                        p.copy_from_slice(&color.to_le_bytes())
                    }
                })
                .map_err(js)
        };
        for (level, color) in [0xffff0000, 0xff00ff00, 0xff0000ff].into_iter().enumerate() {
            paint(&mip.mip_level(level as u32).map_err(js)?, color)?;
        }
        d.set_texture(0, Some(&mip)).map_err(js)?;
        for (i, (filter, bias, finest)) in [
            (1, 0., 0),
            (2, 0., 0),
            (3, 0.5, 0),
            (2, 0., 2),
            (2, 0., 0),
            (2, 0., 0),
            (3, 0.875, 0),
            (3, 1., 0),
        ]
        .into_iter()
        .enumerate()
        {
            d.set_stage_state(0, 18, filter).map_err(js)?;
            d.set_stage_state(0, 19, f32::to_bits(bias)).map_err(js)?;
            d.set_stage_state(0, 20, finest).map_err(js)?;
            mip.set_lod(u32::from(i == 4) * 2).map_err(js)?;
            if i == 5 {
                paint(&mip.mip_level(1).map_err(js)?, 0xffffff00)?;
            }
            if i == 6 {
                paint(&mip.mip_level(2).map_err(js)?, 0xffcc1188)?;
                mip.set_color_key(true, Some((0xffffff00, 0xffffff00)))
                    .map_err(js)?;
                d.set_render_state(41, 1).map_err(js)?;
            }
            let mut quad = Vec::new();
            for (x, y) in [(0., 0.), (4., 0.), (0., 4.), (0., 4.), (4., 0.), (4., 4.)] {
                vertex(
                    &mut quad,
                    i as f32 * 4. + x - 0.5,
                    2. + y - 0.5,
                    &[x * 0.5, y * 0.5],
                );
            }
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Triangles,
                0x144,
                &quad,
                6,
                None,
            )
            .map_err(js)?;
        }

        d.set_render_state(41, 0).map_err(js)?;
        d.set_stage_state(0, 19, 0).map_err(js)?;
        let cube = owner
            .create_surface(dd::SurfaceDesc::cube_texture(
                2,
                PixelFormat::Argb8888,
                dd::CubeFace::ALL_CAPS,
            ))
            .map_err(js)?;
        let face_colors = [
            0xff990000, 0xff009900, 0xff000099, 0xff999900, 0xff009999, 0xff990099,
        ];
        for (face, color) in dd::CubeFace::ALL.into_iter().zip(face_colors) {
            paint(&cube.cube_face(face).map_err(js)?, color)?;
        }
        let pos_z = cube.cube_face(dd::CubeFace::PositiveZ).map_err(js)?;
        pos_z
            .texture_image()
            .map_err(js)?
            .try_write(|b| b[..4].copy_from_slice(&0xffabcd12u32.to_le_bytes()))
            .map_err(js)?;
        let dirs = [
            [1., 0., 0.],
            [-1., 0., 0.],
            [0., 1., 0.],
            [0., -1., 0.],
            [0., 0., 1.],
            [0., 0., -1.],
            [-0.5, 0.5, 1.],
        ];
        d.set_stage_state(0, 16, 1).map_err(js)?;
        d.set_stage_state(0, 17, 1).map_err(js)?;
        d.set_texture(0, Some(&cube)).map_err(js)?;
        let mut vertices = Vec::new();
        for (x, dir) in dirs.iter().enumerate() {
            vertex(&mut vertices, x as f32, 7., dir);
        }
        d.draw_primitive(
            &mut self.renderer,
            d3d::Primitive::Points,
            0x10144,
            &vertices,
            7,
            None,
        )
        .map_err(js)?;
        d.set_texture(1, Some(&cube)).map_err(js)?;
        d.set_stage_state(1, 1, 2).map_err(js)?;
        d.set_stage_state(1, 11, 0).map_err(js)?;
        let mut point = Vec::new();
        vertex(&mut point, 7., 7., &dirs[3]);
        d.draw_primitive(
            &mut self.renderer,
            d3d::Primitive::Points,
            0x10144,
            &point,
            1,
            None,
        )
        .map_err(js)?;
        d.set_texture(0, Some(&mip)).map_err(js)?;
        let mut point = Vec::new();
        vertex(&mut point, 8., 7., &dirs[1]);
        d.draw_primitive(
            &mut self.renderer,
            d3d::Primitive::Points,
            0x10144,
            &point,
            1,
            None,
        )
        .map_err(js)?;
        d.end_scene().map_err(js)?;
        let image = target.render_image().map_err(js)?;
        self.renderer.readback(&image).await.map_err(js)?;
        image
            .try_read(|bytes| -> Result<(), JsValue> {
                let check = |x: usize, y: usize, expected: u32, tolerance: u8| {
                    let at = y * image.pitch() as usize + x * 4;
                    let actual = &bytes[at..at + 4];
                    if actual
                        .iter()
                        .zip(expected.to_le_bytes())
                        .any(|(&a, e)| a.abs_diff(e) > tolerance)
                    {
                        return Err(js(format!(
                            "texture pixel ({x},{y}) expected {expected:08x}, got {actual:?}"
                        )));
                    }
                    Ok(())
                };
                for (x, color) in [0, 0x80008000, 0xff00ff00, 0xff0000ff]
                    .into_iter()
                    .chain([
                        0xff0000ff, 0xff0000ff, 0xff0000ff, 0xff00ff00, 0xffff00ff, 0xff0000ff,
                        0xffffffff, 0xffffffff, 0xffffffff,
                    ])
                    .enumerate()
                {
                    check(x, 0, color, 1)?;
                }
                for (i, color) in [
                    0xffff0000, 0xff00ff00, 0xff008080, 0xff0000ff, 0xff0000ff, 0xffffff00,
                    0xff0000ff, 0xffcc1188,
                ]
                .into_iter()
                .enumerate()
                {
                    check(i * 4 + 1, 3, color, 1)?;
                }
                for (x, color) in face_colors
                    .into_iter()
                    .chain([0xffabcd12, face_colors[3], face_colors[1]])
                    .enumerate()
                {
                    check(x, 7, color, 0)?;
                }
                Ok(())
            })
            .map_err(js)?
    }
}
