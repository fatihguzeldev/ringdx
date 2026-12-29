#[wasm_bindgen]
pub struct ExecuteWorkload {
    renderer: Renderer,
    target: dd::Surface,
    device: d3d::Device,
    viewport: d3d::ViewportObject,
    buffers: Vec<d3d::ExecuteBuffer>,
}

#[wasm_bindgen]
pub async fn setup_execute() -> Result<ExecuteWorkload, JsValue> {
    let dd = dd::DirectDraw::new(dd::Version::V1);
    dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
        .map_err(js)?;
    let target = dd
        .create_surface(dd::SurfaceDesc::render_target(
            400,
            400,
            PixelFormat::Argb8888,
        ))
        .map_err(js)?;
    let mut device = d3d::Device::new(d3d::Version::V1, target.clone()).map_err(js)?;
    let viewport = d3d::ViewportObject::new(d3d::Viewport::full(400, 400)).map_err(js)?;
    device.add_viewport(&viewport).map_err(js)?;
    device.set_render_state(22, 1).map_err(js)?;
    let mut buffers = Vec::with_capacity(100);
    for row in 0..100 {
        let mut data = Vec::with_capacity(10_408);
        for column in 0..100 {
            let (x, y) = ((4 * column) as f32, (4 * row) as f32);
            for (sx, sy) in [(x, y), (x + 3., y), (x, y + 3.)] {
                for n in [sx, sy, 0.5, 1.] {
                    data.extend(n.to_le_bytes());
                }
                data.extend(0xff20_4060u32.to_le_bytes());
                data.extend([0; 12]);
            }
        }
        let offset = data.len();
        data.extend([3, 8, 100, 0]); // TRIANGLE with one hundred D3DTRIANGLE records
        for i in 0..100u16 {
            for index in [3 * i, 3 * i + 1, 3 * i + 2, 0] {
                data.extend(index.to_le_bytes());
            }
        }
        data.extend([11, 0, 0, 0]); // EXIT
        let mut buffer = device.create_execute_buffer(data.len()).map_err(js)?;
        buffer.lock().map_err(js)?.copy_from_slice(&data);
        buffer.unlock().map_err(js)?;
        buffer
            .set_data(d3d::ExecuteData {
                vertex_count: 300,
                instruction_offset: offset as u32,
                instruction_length: (data.len() - offset) as u32,
                ..Default::default()
            })
            .map_err(js)?;
        buffer.optimize().map_err(js)?;
        buffers.push(buffer);
    }
    Ok(ExecuteWorkload {
        renderer: Renderer::new(None).await.map_err(js)?,
        target,
        device,
        viewport,
        buffers,
    })
}

#[wasm_bindgen]
impl ExecuteWorkload {
    pub fn frame(&mut self, dirty: bool, alternate: bool) -> Result<(), JsValue> {
        self.device.begin_scene().map_err(js)?;
        self.device
            .clear(&mut self.renderer, &[], Some(0xff000000), None, None)
            .map_err(js)?;
        for buffer in &mut self.buffers {
            if dirty {
                let color = if alternate {
                    0xffc0_8040u32
                } else {
                    0xff20_4060
                };
                let data = buffer.lock().map_err(js)?;
                for vertex in data[..300 * 32].chunks_exact_mut(32) {
                    vertex[16..20].copy_from_slice(&color.to_le_bytes());
                }
                buffer.unlock().map_err(js)?;
            }
            self.device
                .execute(&mut self.renderer, buffer, &self.viewport)
                .map_err(js)?;
        }
        self.device.end_scene().map_err(js)
    }
    pub fn submit(&mut self) -> Result<(), JsValue> {
        self.renderer.flush().map_err(js)
    }
    pub async fn wait(&mut self) -> Result<(), JsValue> {
        self.renderer.wait().await.map_err(js)
    }
    pub fn stats(&self) -> Vec<u64> {
        let s = self.renderer.statistics();
        let mut counts = vec![
            self.device.statistics().triangles,
            s.draws,
            s.render_passes,
            s.batches,
            s.geometry_bytes_uploaded,
            s.readbacks,
            0,
            0,
        ];
        for b in &self.buffers {
            let s = b.decode_statistics();
            counts[6] += s.hits;
            counts[7] += s.decodes;
        }
        counts
    }
    pub fn overlap_keyed_sprite(&mut self) -> Result<(), JsValue> {
        use dd::{Blit, Rect};
        let before = self.renderer.statistics().readbacks;
        self.target
            .set_color_key(true, Some((0xff000000, 0xff000000)))
            .map_err(js)?;
        self.target
            .blt_with_renderer(
                &mut self.renderer,
                Some(Rect::new(1, 0, 400, 400)),
                Some(&self.target),
                Some(Rect::new(0, 0, 399, 400)),
                Blit {
                    source_key: true,
                    ..Default::default()
                },
            )
            .map_err(js)?;
        if self.renderer.statistics().readbacks != before {
            return Err(js("keyed self blit read back the execute target"));
        }
        Ok(())
    }
    pub async fn pixels(&mut self) -> Result<Vec<u8>, JsValue> {
        let image = self.target.render_image().map_err(js)?;
        self.renderer.readback(&image).await.map_err(js)?;
        image.try_read(|b| b.to_owned()).map_err(js)
    }
}
