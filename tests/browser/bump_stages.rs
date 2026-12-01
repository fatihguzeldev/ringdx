impl Probe {
    async fn verify_premodulate(&mut self) -> Result<(), JsValue> {
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(2, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        let next = owner
            .create_surface(dd::SurfaceDesc::texture(1, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        next.texture_image()
            .map_err(js)?
            .try_write(|b| b.copy_from_slice(&[255, 128, 64, 128]))
            .map_err(js)?;
        let mut d = d3d::Device::new(d3d::Version::V3, target.clone()).map_err(js)?;
        d.set_texture(1, Some(&next)).map_err(js)?;
        for (s, k, v) in [
            (0, 1, 17),
            (0, 2, 0),
            (0, 4, 17),
            (0, 5, 0),
            (1, 1, 2),
            (1, 2, 1),
            (1, 4, 2),
            (1, 5, 1),
        ] {
            d.set_stage_state(s, k, v).map_err(js)?;
        }
        d.begin_scene().map_err(js)?;
        for x in 0..2 {
            if x == 1 {
                d.set_texture(1, None).map_err(js)?;
            }
            let vertex = [
                (x as f32).to_bits(),
                0,
                0.5f32.to_bits(),
                1f32.to_bits(),
                0x8080_40ffu32,
            ]
            .map(u32::to_le_bytes)
            .concat();
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x44,
                &vertex,
                1,
                None,
            )
            .map_err(js)?;
        }
        d.end_scene().map_err(js)?;
        let img = target.render_image().map_err(js)?;
        self.renderer.readback(&img).await.map_err(js)?;
        let native = img.try_read(|b| b.to_vec()).map_err(js)?;
        if native != [255, 32, 32, 64, 255, 64, 128, 128] {
            return Err(js(format!(
                "D3DTOP_PREMODULATE with and without a following texture: {native:?}"
            )));
        }
        self.verify_bump_mapping().await
    }
}

impl Probe {
    async fn verify_bump_mapping(&mut self) -> Result<(), JsValue> {
        let owner = self.target.creator();
        let target = owner
            .create_surface(dd::SurfaceDesc::render_target(4, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        let environment = owner
            .create_surface(dd::SurfaceDesc::texture(4, 2, PixelFormat::Argb8888))
            .map_err(js)?;
        environment
            .texture_image()
            .map_err(js)?
            .try_write(|bytes| {
                for (i, pixel) in bytes.chunks_exact_mut(4).enumerate() {
                    let x = (i % 4) as u8;
                    let y = (i / 4) as u8;
                    pixel.copy_from_slice(&[16 + 16 * x, 64 + 64 * y, 32 + 48 * x, 128]);
                }
            })
            .map_err(js)?;
        let signed = owner
            .create_surface(dd::SurfaceDesc::texture(2, 1, PixelFormat::V8U8))
            .map_err(js)?;
        signed
            .texture_image()
            .map_err(js)?
            .try_write(|b| b.copy_from_slice(&[127, 0, 128, 0]))
            .map_err(js)?;
        let lit = owner
            .create_surface(dd::SurfaceDesc::texture(1, 1, PixelFormat::L6V5U5))
            .map_err(js)?;
        lit.texture_image()
            .map_err(js)?
            .try_write(|b| b[..2].copy_from_slice(&(21u16 << 10 | 15 << 5).to_le_bytes()))
            .map_err(js)?;
        let mut d = d3d::Device::new(d3d::Version::V3, target.clone()).map_err(js)?;
        d.set_texture(0, Some(&signed)).map_err(js)?;
        d.set_texture(1, Some(&environment)).map_err(js)?;
        for (s, k, v) in [
            (0, 1, 22),
            (0, 7, 0.5f32.to_bits()),
            (0, 8, 0.5f32.to_bits()),
            (0, 16, 2),
            (0, 17, 2),
            (1, 1, 2),
            (1, 2, 2),
            (1, 4, 2),
            (1, 5, 2),
            (1, 12, 3),
        ] {
            d.set_stage_state(s, k, v).map_err(js)?;
        }
        d.begin_scene().map_err(js)?;
        for (x, u) in [0.25f32, 0.75, 0.5, 0.5].into_iter().enumerate() {
            if x == 3 {
                d.set_texture(0, Some(&lit)).map_err(js)?;
                for (k, v) in [
                    (1, 23),
                    (7, 0),
                    (8, 0),
                    (9, 0.5f32.to_bits()),
                    (22, 0.75f32.to_bits()),
                    (23, 0.25f32.to_bits()),
                ] {
                    d.set_stage_state(0, k, v).map_err(js)?;
                }
            }
            let vertex = [
                (x as f32).to_bits(),
                0,
                0.5f32.to_bits(),
                1f32.to_bits(),
                u32::MAX,
                u.to_bits(),
                0.5f32.to_bits(),
                0.375f32.to_bits(),
                0.25f32.to_bits(),
            ]
            .map(u32::to_le_bytes)
            .concat();
            d.draw_primitive(
                &mut self.renderer,
                d3d::Primitive::Points,
                0x244,
                &vertex,
                1,
                None,
            )
            .map_err(js)?;
        }
        d.end_scene().map_err(js)?;
        let img = target.render_image().map_err(js)?;
        self.renderer.readback(&img).await.map_err(js)?;
        let native = img.try_read(|b| b.to_vec()).map_err(js)?;
        let expected = [
            64, 128, 176, 128, 16, 64, 32, 128, 32, 64, 80, 128, 32, 32, 88, 128,
        ];
        if native != expected {
            return Err(js(format!(
                "signed bump extrema, filtered zero, Dv cross term and luminance: {native:?} vs {expected:?}"
            )));
        }
        Ok(())
    }
}
