impl Probe {
    async fn verify_texture_borders(&mut self) -> Result<(), JsValue> {
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(6, 5, PixelFormat::Argb8888))
            .map_err(js)?;
        let mut desc = dd::SurfaceDesc::texture(4, 4, PixelFormat::Argb8888);
        desc.mip_levels = 3;
        let texture = owner.create_surface(desc).map_err(js)?;
        for n in 0..3 {
            texture
                .mip_level(n)
                .map_err(js)?
                .texture_image()
                .map_err(js)?
                .try_write(|b| {
                    for p in b.chunks_exact_mut(4) {
                        p.copy_from_slice(&[0, 255, 0, 255]);
                    }
                })
                .map_err(js)?;
        }
        let mut d = d3d::Device::new(d3d::Version::V3, target.clone()).map_err(js)?;
        d.set_texture(0, Some(&texture)).map_err(js)?;
        d.set_render_state(22, 1).map_err(js)?;
        d.set_stage_state(0, 1, 2).map_err(js)?;
        d.set_stage_state(0, 13, 4).map_err(js)?;
        d.set_stage_state(0, 15, 0x80ff0000).map_err(js)?;
        d.begin_scene().map_err(js)?;
        let vertex = |bytes: &mut Vec<u8>, x: f32, y: f32, u: f32, v: f32| {
            for w in [
                x.to_bits(),
                y.to_bits(),
                0.5f32.to_bits(),
                1f32.to_bits(),
                u32::MAX,
                u.to_bits(),
                v.to_bits(),
            ] {
                bytes.extend(w.to_le_bytes());
            }
        };
        for (x, (u, v, linear, v_address)) in [
            (-0.5, 0.5, 1, 1),
            (0.25, 0.5, 1, 1),
            (0., 0.25, 2, 1),
            (0., 0., 2, 4),
            (0.25, -3., 2, 1),
            (-0.5, 0.5, 2, 1),
        ]
        .into_iter()
        .enumerate()
        {
            d.set_stage_state(0, 16, linear).map_err(js)?;
            d.set_stage_state(0, 17, linear).map_err(js)?;
            d.set_stage_state(0, 14, v_address).map_err(js)?;
            if x == 5 {
                d.set_stage_state(0, 15, 0x200000ff).map_err(js)?;
            }
            d.validate_device().map_err(js)?;
            let mut bytes = Vec::new();
            vertex(&mut bytes, x as f32, 0., u, v);
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x144,
                &bytes,
                1,
                None,
            )
            .map_err(js)?;
        }
        d.set_stage_state(0, 18, 3).map_err(js)?;
        d.set_stage_state(0, 19, 0.5f32.to_bits()).map_err(js)?;
        d.set_stage_state(0, 15, 0xffff0000).map_err(js)?;
        let mut quad = Vec::new();
        for (x, y) in [(0., 0.), (4., 0.), (0., 4.), (0., 4.), (4., 0.), (4., 4.)] {
            vertex(&mut quad, x - 0.5, y + 0.5, -0.125, y / 4.);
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
        d.end_scene().map_err(js)?;
        let image = target.render_image().map_err(js)?;
        self.renderer.readback(&image).await.map_err(js)?;
        image
            .try_read(|b| -> Result<(), JsValue> {
                let expected = [
                    0x80ff0000u32,
                    0xff00ff00,
                    0xc0808000,
                    0xa0bf4000,
                    0xff00ff00,
                    0x200000ff,
                ];
                for (x, y, color) in expected
                    .into_iter()
                    .enumerate()
                    .map(|(x, c)| (x, 0, c))
                    .chain([(1, 2, 0xffdf2000)])
                {
                    let at = y * image.pitch() as usize + x * 4;
                    let actual = &b[at..at + 4];
                    if actual
                        .iter()
                        .zip(color.to_le_bytes())
                        .any(|(&v, e)| v.abs_diff(e) > 1)
                    {
                        return Err(js(format!(
                            "border texel ({x},{y}) expected {color:08x} got {actual:?}"
                        )));
                    }
                }
                Ok(())
            })
            .map_err(js)?
    }
}
