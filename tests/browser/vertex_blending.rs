#[wasm_bindgen]
impl Probe {
    pub async fn verify_vertex_blending(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, LockFlags, Pool, PresentationParameters, Primitive, SurfaceKind, Usage,
            Version,
        };
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 4, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let color = d.back_buffer(0).map_err(js)?;
        let read = d
            .create_surface(
                8,
                4,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        let transformed = d
            .create_vertex_buffer(16, Usage(0), 4, Pool::Managed)
            .map_err(js)?;
        for (key, x) in [(1, 0.5), (19, 0.5), (231, 1.)] {
            let mut world = d3d::IDENTITY;
            world[3][0] = x;
            d.set_transform(256 + key, world).map_err(js)?;
        }
        for (k, v) in [(7, 0), (14, 0), (22, 1), (137, 0)] {
            d.set_render_state(k, v).map_err(js)?;
        }
        let tween = d
            .create_vertex_declaration(&[
                0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 12, 0, 2, 0, 0, 1, 255, 0, 0, 0, 17, 0, 0, 0,
            ])
            .map_err(js)?;
        for (mode, indexed, expected_x) in [
            (1, false, 2usize),
            (1, true, 4),
            (256, true, 5),
            (255, false, 4),
        ] {
            let mut bytes = [-0.75f32, 0., 0.5]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>();
            if mode == 255 {
                d.set_vertex_declaration(Some(&tween)).map_err(js)?;
                bytes.extend([0.75f32, 0., 0.5].into_iter().flat_map(f32::to_le_bytes));
                d.set_render_state(170, 0.5f32.to_bits()).map_err(js)?;
            } else {
                d.set_fvf(0x1008).map_err(js)?;
                bytes.extend(0.5f32.to_le_bytes());
                bytes.extend([231, 19, 0, 0]);
            }
            d.set_render_state(151, mode).map_err(js)?;
            d.set_render_state(167, u32::from(indexed)).map_err(js)?;
            let source = d
                .create_vertex_buffer(bytes.len(), Usage(0), 0, Pool::Managed)
                .map_err(js)?;
            let mut map = source.lock(0, 0, LockFlags(0)).map_err(js)?;
            map.bytes_mut().map_err(js)?.copy_from_slice(&bytes);
            map.unlock().map_err(js)?;
            d.set_stream(0, Some(&source), 0, bytes.len() as u32)
                .map_err(js)?;
            d.process_vertices(0, 0, 1, &transformed, None, 0)
                .map_err(js)?;
            let result = transformed.snapshot().map_err(js)?;
            let x = f32::from_le_bytes(result[..4].try_into().unwrap());
            if x != expected_x as f32 {
                return Err(js(format!(
                    "blend {mode} indexed {indexed}: processed x={x}, expected {expected_x}"
                )));
            }
            d.clear(&mut self.renderer, &[], Some([0.; 4]), None, None)
                .map_err(js)?;
            d.begin_scene().map_err(js)?;
            d.draw_primitive(&mut self.renderer, Primitive::Points, 0, 1)
                .map_err(js)?;
            d.end_scene().map_err(js)?;
            d.get_render_target_data(&mut self.renderer, &color, &read)
                .await
                .map_err(js)?;
            if !read
                .image()
                .try_read(|p| {
                    p.chunks_exact(4).enumerate().all(|(i, px)| {
                        if i == 2 * 8 + expected_x {
                            px == [255; 4]
                        } else {
                            px == [0; 4]
                        }
                    })
                })
                .map_err(js)?
            {
                return Err(js(format!(
                    "blend {mode} indexed {indexed}: raster disagrees with processed position {expected_x},2"
                )));
            }
        }
        Ok(())
    }
}
