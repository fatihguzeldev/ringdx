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
        Ok(())
    }
}
