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
        Ok(())
    }
}
