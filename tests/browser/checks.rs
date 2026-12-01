#[wasm_bindgen]
impl Probe {
    pub async fn verify_flips(&mut self) -> Result<(), JsValue> {
        let dd = dd::DirectDraw::new(dd::Version::V7);
        dd.set_cooperative_level(dd::CooperativeLevel::Exclusive { window: 1 })
            .map_err(js)?;
        let front = dd
            .create_surface(dd::SurfaceDesc::flip_chain(
                64,
                64,
                PixelFormat::Argb8888,
                1,
            ))
            .map_err(js)?;
        let back = front.back_buffer(0).map_err(js)?;
        let texture = dd
            .create_surface(dd::SurfaceDesc::texture(1, 1, PixelFormat::Index8))
            .map_err(js)?;
        let mut entries = [dd::PaletteEntry::default(); 256];
        entries[1].red = 255;
        let palette = dd::Palette::new(4, &entries).map_err(js)?;
        texture.set_palette(Some(palette.clone())).map_err(js)?;
        texture
            .texture_image()
            .map_err(js)?
            .try_write(|p| p[0] = 1)
            .map_err(js)?;
        let mut device = d3d::Device::new(d3d::Version::V7, back.clone()).map_err(js)?;
        device.set_render_state(22, 1).map_err(js)?;
        device.set_texture(0, Some(&texture)).map_err(js)?;
        let mut mesh = Vec::new();
        for (x, y) in [(0.0f32, 0.0f32), (60., 0.), (0., 60.)] {
            for word in [
                x.to_bits(),
                y.to_bits(),
                0.5f32.to_bits(),
                1f32.to_bits(),
                0xffffffff,
                0,
                0,
            ] {
                mesh.extend_from_slice(&word.to_le_bytes());
            }
        }
        let mut last = 0;
        for expected in [0xffff0000, 0xff00ff00] {
            if last != 0 {
                palette
                    .set_entries(
                        1,
                        &[dd::PaletteEntry {
                            green: 255,
                            ..Default::default()
                        }],
                    )
                    .map_err(js)?;
            }
            device.begin_scene().map_err(js)?;
            device
                .draw_primitive(
                    &mut self.renderer,
                    d3d::Primitive::Triangles,
                    0x144,
                    &mesh,
                    3,
                    None,
                )
                .map_err(js)?;
            device.end_scene().map_err(js)?;
            let drawn = back.render_image().map_err(js)?.id();
            let presented = front.flip(None).map_err(js)?;
            if presented.id() != drawn {
                return Err(js("flip selected different storage from draw"));
            }
            front.present(&mut self.renderer).await.map_err(js)?;
            for (surface, color) in [(&front, expected), (&back, last)] {
                let image = surface.backing_image().map_err(js)?;
                self.renderer.readback(&image).await.map_err(js)?;
                let offset = 8 * image.pitch() as usize + 8 * 4;
                let pixel = image
                    .try_read(|bytes| {
                        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
                    })
                    .map_err(js)?;
                if pixel != color {
                    return Err(js(format!(
                        "after {expected:08x}, surface {}: expected {color:08x}, got {pixel:08x}",
                        surface.id()
                    )));
                }
            }
            last = expected;
        }
        Ok(())
    }
}
