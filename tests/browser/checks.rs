#[wasm_bindgen]
impl Probe {
    pub async fn verify_cache_limits(&mut self) -> Result<(), JsValue> {
        let target = Image::new(2, 2, PixelFormat::Argb8888).map_err(js)?;
        let vertex = ringdx::graphics::DrawVertex {
            clip_position: [0., 0., 0., 1.],
            color: [1.; 4],
            specular_fog: [0., 0., 0., 1.],
            ..Default::default()
        };
        let mut first_count = 0;
        for alpha_ref in 0..=200 {
            self.renderer
                .draw(ringdx::graphics::Draw {
                    target: &target,
                    depth: None,
                    stages: Default::default(),
                    texture_factor: 0,
                    fog_color: 0,
                    stencil_reference: 0,
                    vertices: std::slice::from_ref(&vertex),
                    indices: &[],
                    state: ringdx::graphics::DrawState {
                        topology: ringdx::graphics::DrawTopology::PointList,
                        alpha_ref,
                        ..Default::default()
                    },
                })
                .map_err(js)?;
            let count = self.renderer.statistics().cached_pipelines;
            if alpha_ref == 0 {
                first_count = count;
            } else if count != first_count {
                return Err(js("unused alpha reference created a pipeline"));
            }
        }
        let idx = Image::new(1024, 1024, PixelFormat::Index8).map_err(js)?;
        let mut palettes = Vec::new();
        let mut retained = None;
        for v in 1..=9 {
            let palette = Image::new(256, 1, PixelFormat::Argb8888).map_err(js)?;
            palette
                .try_write(|b| b[..4].copy_from_slice(&[v, 0, 0, 255]))
                .map_err(js)?;
            let color = self.renderer.resolve_indexed(&idx, &palette).map_err(js)?;
            if retained.is_none() {
                retained = Some(color);
            }
            palettes.push(palette);
        }
        let retained = retained.unwrap();
        let replacement = self
            .renderer
            .resolve_indexed(&idx, &palettes[0])
            .map_err(js)?;
        if replacement.id() == retained.id()
            || self.renderer.statistics().cached_indexed_bytes > 64 * 1024 * 1024
        {
            return Err(js("resolved pairs exceeded their retention budget"));
        }
        self.renderer.readback(&retained).await.map_err(js)?;
        if !retained
            .try_read(|b| b[..4] == [1, 0, 0, 255])
            .map_err(js)?
        {
            return Err(js("eviction invalidated a caller-held resolved image"));
        }
        Ok(())
    }
    pub async fn verify_dirty_upload(&mut self) -> Result<(), JsValue> {
        let dd = self.target.creator();
        let s = dd
            .create_surface(dd::SurfaceDesc::offscreen(8, 4, PixelFormat::Argb8888))
            .map_err(js)?;
        let image = s.backing_image().map_err(js)?;
        self.renderer.preload(&image).map_err(js)?;
        let start = self.renderer.statistics().texture_bytes_uploaded;
        for (x, y, v) in [(2, 1, 0x11), (3, 2, 0x22)] {
            let mut lock = s
                .lock(Some(dd::Rect::new(x, y, x + 1, y + 1)), dd::Access::Write)
                .map_err(js)?;
            lock.bytes_mut().map_err(js)?.fill(v);
            lock.unlock().map_err(js)?;
        }
        self.renderer.preload(&image).map_err(js)?;
        let sent = self.renderer.statistics().texture_bytes_uploaded - start;
        if sent != 16 {
            return Err(js(format!(
                "two dirty pixels should upload their 2×2 bounds, got {sent} bytes"
            )));
        }
        let dest = Image::new(8, 4, PixelFormat::Argb8888).map_err(js)?;
        self.renderer
            .copy_rect(
                &image,
                Rect {
                    left: 0,
                    top: 0,
                    right: 8,
                    bottom: 4,
                },
                &dest,
                0,
                0,
            )
            .map_err(js)?;
        self.renderer.readback(&dest).await.map_err(js)?;
        if !dest
            .try_read(|b| {
                b.chunks_exact(4).enumerate().all(|(i, px)| {
                    px == [match i {
                        10 => 0x11,
                        19 => 0x22,
                        _ => 0,
                    }; 4]
                })
            })
            .map_err(js)?
        {
            return Err(js("partial texture upload affected other pixels"));
        }
        Ok(())
    }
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
