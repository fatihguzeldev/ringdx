fn verify_debug_texture_info(renderer: &mut Renderer) -> Result<(), JsValue> {
    let dd = dd::DisplaySession::default()
        .with_debug_runtime7()
        .create_ex(dd::AdapterSelector::Default, dd::IID_DIRECTDRAW7, 0)
        .map_err(js)?;
    dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
        .map_err(js)?;
    let target = dd
        .create_surface(dd::SurfaceDesc::render_target(4, 4, PixelFormat::Argb8888))
        .map_err(js)?;
    let mut device = d3d::Device::new(d3d::Version::V7, target).map_err(js)?;
    let texture = dd
        .create_surface(dd::SurfaceDesc {
            managed: true,
            ..dd::SurfaceDesc::texture(4, 4, PixelFormat::Argb8888)
        })
        .map_err(js)?;
    texture
        .backing_image()
        .map_err(js)?
        .try_write(|bytes| bytes.fill(17))
        .map_err(js)?;
    let alias = dd.duplicate_surface(&texture).map_err(js)?;
    let before = renderer.statistics();
    device.begin_scene().map_err(js)?;
    device.preload(renderer, &texture).map_err(js)?;
    device.preload(renderer, &alias).map_err(js)?;
    let mut lock = texture
        .lock(Some(dd::Rect::new(1, 1, 2, 2)), dd::Access::Write)
        .map_err(js)?;
    lock.bytes_mut().map_err(js)?[..4].fill(255);
    lock.unlock().map_err(js)?;
    device.preload(renderer, &alias).map_err(js)?;
    device.end_scene().map_err(js)?;
    let actual = renderer.statistics();
    if actual.texture_bytes_uploaded - before.texture_bytes_uploaded != 68
        || actual.readbacks != before.readbacks
    {
        return Err(js("DX7 debug texture transfer accounting"));
    }
    let view = device.immediate7().map_err(js)?;
    let mut output = [0xcdu8; 44];
    let expected = [0u32, 68, 0, 1, 0, 0, 1, 64, 1, 64, 0];
    for id in [1, 2] {
        if !view.get_info(id, &mut output).map_err(js)?
            || output != *expected.map(u32::to_le_bytes).as_flattened()
        {
            return Err(js(format!("DX7 texture manager {id}: {output:?}")));
        }
    }
    let expected = [0u32, 0, 3, 0, 1, 0, 0, 0, 1, 0];
    if !view.get_info(3, &mut output).map_err(js)?
        || output[..40] != *expected.map(u32::to_le_bytes).as_flattened()
    {
        return Err(js(format!("DX7 texture calls: {output:?}")));
    }
    Ok(())
}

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
        verify_native_blits(&mut self.renderer).await?;
        verify_debug_texture_info(&mut self.renderer)?;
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
        // Each source row has a different pattern. The three inclusive key
        // values, their two neighbors and a different-alpha twin all occur.
        let key = 0x7e12_3456u32;
        let sprite = dd
            .create_surface(dd::SurfaceDesc::render_target(6, 4, PixelFormat::Argb8888))
            .map_err(js)?;
        sprite
            .set_color_key(true, Some((key, key + 2)))
            .map_err(js)?;
        let sprite_image = sprite.render_image().map_err(js)?;
        sprite_image
            .try_write(|bytes| {
                bytes.fill(0xef);
                for (row, words) in [
                    [key - 1, key, key + 1, key + 2],
                    [key + 3, key - 0x0100_0000, 0, 0xff22_8844],
                ]
                .into_iter()
                .enumerate()
                {
                    let offset = (row + 1) * sprite_image.pitch() as usize + 4;
                    for (word, dest) in words.into_iter().zip(bytes[offset..].chunks_exact_mut(4)) {
                        dest.copy_from_slice(&word.to_le_bytes());
                    }
                }
            })
            .map_err(js)?;
        // A GPU write replaces the zero in the lower row. A CPU snapshot would
        // now choose the wrong native texel even if its stale bytes were readable.
        self.renderer
            .clear(Clear {
                target: &sprite_image,
                depth: None,
                rects: &[Rect {
                    left: 3,
                    top: 2,
                    right: 4,
                    bottom: 3,
                }],
                color: Some([1., 0., 1., 0.]),
                z: None,
                stencil: None,
            })
            .map_err(js)?;
        let initial_front = front.backing_image().map_err(js)?.id();
        let initial_back = back.backing_image().map_err(js)?.id();
        let before = self.renderer.statistics();
        for frame in 0..2 {
            if frame == 1 {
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
            let left = 5 + frame * 15;
            let clip = dd::Clipper::new();
            clip.set_clip_list(Some(&[
                dd::Rect::new(left + 1, 7, left + 6, 13),
                dd::Rect::new(left + 7, 7, left + 12, 13),
            ]))
            .map_err(js)?;
            back.set_clipper(Some(clip));
            back.blt_with_renderer(
                &mut self.renderer,
                Some(dd::Rect::new(left, 7, left + 12, 13)),
                Some(&sprite),
                Some(dd::Rect::new(1, 1, 5, 3)),
                dd::Blit {
                    source_key: true,
                    ..Default::default()
                },
            )
            .map_err(js)?;
            back.set_clipper(None);
            let (shown, drawn) = if frame == 0 {
                (initial_front, initial_back)
            } else {
                (initial_back, initial_front)
            };
            if front.backing_image().map_err(js)?.id() != shown
                || back.render_image().map_err(js)?.id() != drawn
                || front.flip(None).map_err(js)?.id() != drawn
                || back.render_image().map_err(js)?.id() != shown
            {
                return Err(js("keyed blit and flip changed the wrong backing"));
            }
            front.present(&mut self.renderer).await.map_err(js)?;
        }
        let after = self.renderer.statistics();
        if after.readbacks != before.readbacks
            || after.source_key_blits - before.source_key_blits != 2
        {
            return Err(js("draw / keyed blit / flip did not remain on the GPU"));
        }
        // Both completed frames are still present on their separate backings.
        // Check every pixel of the two sprite neighborhoods only after both flips.
        for (surface, color, left) in [(&front, 0xff00_ff00u32, 20), (&back, 0xffff_0000, 5)] {
            let image = surface.backing_image().map_err(js)?;
            self.renderer.readback(&image).await.map_err(js)?;
            image
                .try_read(|bytes| {
                    for y in 6..14 {
                        for x in 4..33 {
                            let dx = x - left;
                            let expected = match (y, dx) {
                                (7..=9, 1..=2) => key - 1,
                                (10..=12, 1..=2) => key + 3,
                                (10..=12, 3..=5) => key - 0x0100_0000,
                                (10..=12, 7..=8) => 0x00ff_00ff,
                                (10..=12, 9..=11) => 0xff22_8844,
                                _ => color,
                            };
                            let at = y as usize * image.pitch() as usize + x as usize * 4;
                            let got = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                            if got != expected {
                                return Err(js(format!(
                                    "flip sprite at ({x},{y}): {got:08x}, expected {expected:08x}"
                                )));
                            }
                        }
                    }
                    Ok(())
                })
                .map_err(js)??;
        }
        Ok(())
    }
}
