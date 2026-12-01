#[wasm_bindgen]
impl Probe {
    pub async fn verify_draw_uploads(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{Factory, PresentationParameters, Primitive, Version};
        use ringdx::{graphics::programmable::IndexWidth, shaders::ShaderStage::Pixel};
        let mut device = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(48, 1, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        device.set_fvf(0x004).map_err(js)?;
        let ps = device
            .create_shader(
                Pixel,
                &shader_words(&[0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff]),
            )
            .map_err(js)?;
        device.set_shader(Pixel, Some(&ps)).map_err(js)?;
        device.set_render_state(22, 1).map_err(js)?;
        device.set_render_state(7, 0).map_err(js)?;
        let back = device.back_buffer(0).map_err(js)?;
        for frame in [0u8, 1] {
            device
                .clear(&mut self.renderer, &[], Some([0.; 4]), None, None)
                .map_err(js)?;
            device.begin_scene().map_err(js)?;
            for i in 0..48u8 {
                let x = if frame == 0 { i } else { 47 - i };
                let columns = [x as f32 - 0.5, x as f32 + 0.5];
                let vertices: Vec<u8> = [(0, -0.5), (1, -0.5), (0, 0.5), (1, 0.5)]
                    .into_iter()
                    .flat_map(|(j, y)| [columns[j], y, 0.5, 1.])
                    .flat_map(f32::to_le_bytes)
                    .collect();
                device
                    .set_float_constants(
                        Pixel,
                        0,
                        &[[f32::from(x * 4) / 255., f32::from(frame), 1., 1.]],
                    )
                    .map_err(js)?;
                if i % 2 == 0 {
                    let indices: Vec<u8> = [0u16, 1, 2, 2, 1, 3]
                        .into_iter()
                        .flat_map(u16::to_le_bytes)
                        .collect();
                    device
                        .draw_indexed_primitive_up(
                            &mut self.renderer,
                            Primitive::Triangles,
                            2,
                            0,
                            4,
                            &indices,
                            IndexWidth::U16,
                            &vertices,
                            16,
                        )
                        .map_err(js)?;
                } else {
                    device
                        .draw_primitive_up(
                            &mut self.renderer,
                            Primitive::TriangleStrip,
                            2,
                            &vertices,
                            16,
                        )
                        .map_err(js)?;
                }
            }
            device.end_scene().map_err(js)?;
            self.renderer.readback(back.image()).await.map_err(js)?;
            let intact = back
                .image()
                .try_read(|bytes| {
                    bytes
                        .chunks_exact(4)
                        .enumerate()
                        .all(|(x, p)| p == [255, frame * 255, x as u8 * 4, 255])
                })
                .map_err(js)?;
            if !intact {
                return Err(js("draws lost their vertex, index or constant snapshot"));
            }
        }
        Ok(())
    }
}
