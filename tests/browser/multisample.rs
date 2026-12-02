#[wasm_bindgen]
impl Probe {
    pub async fn verify_multisample_rendering(&mut self) -> Result<(), JsValue> {
        use PixelFormat as F;
        use d3d::programmed::{
            Device, Error, Factory, Pool, PresentRequest, PresentStatus, PresentationParameters,
            Primitive, SdkProfile, SurfaceKind,
        };

        let draw = |d: &mut Device, renderer: &mut Renderer, depth: f32, color: u32| {
            let mut bytes = Vec::new();
            for [x, y] in [[-1., -1.], [12., -1.], [-1., 12.]] {
                bytes.extend([x, y, depth, 1.].into_iter().flat_map(f32::to_le_bytes));
                bytes.extend(color.to_le_bytes());
            }
            d.draw_primitive_up(renderer, Primitive::Triangles, 1, &bytes, 20)
        };
        for profile in [SdkProfile::D3d8, SdkProfile::D3d9, SdkProfile::D3d9Ex] {
            let factory = Factory::for_renderer(profile, Default::default(), &self.renderer);
            let format = if profile == SdkProfile::D3d9Ex {
                F::Xrgb8888
            } else {
                F::Argb8888
            };
            let mut params = PresentationParameters::windowed(4, 4, format);
            params.multisample = 4;
            params.auto_depth = Some(F::Z24S8);
            let mut d = factory.create_device(1, 1, params).map_err(js)?;
            let back = d.back_buffer(0).map_err(js)?;
            if profile == SdkProfile::D3d8 {
                d.set_vertex_shader8(0x44).map_err(js)?;
            } else {
                d.set_fvf(0x44).map_err(js)?;
            }
            for (key, val) in [(22, 1), (137, 0), (52, 1), (55, 3), (57, 1), (162, 5)] {
                d.set_render_state(key, val).map_err(js)?;
            }
            self.renderer.flush().map_err(js)?;
            let first = self.renderer.statistics();
            d.clear(
                &mut self.renderer,
                &[],
                Some([0., 0., 0., 1.]),
                Some(1.),
                Some(0),
            )
            .map_err(js)?;
            d.begin_scene().map_err(js)?;
            draw(&mut d, &mut self.renderer, 0.25, 0xffff0000).map_err(js)?;
            d.set_render_state(52, 0).map_err(js)?;
            d.set_render_state(162, 15).map_err(js)?;
            draw(&mut d, &mut self.renderer, 0.75, 0xff00ff00).map_err(js)?;
            d.end_scene().map_err(js)?;

            let result = if profile == SdkProfile::D3d8 {
                back.clone()
            } else {
                let resolved = d
                    .create_surface(
                        4,
                        4,
                        format,
                        SurfaceKind::RenderTarget,
                        Pool::Default,
                        false,
                    )
                    .map_err(js)?;
                let read = d
                    .create_surface(4, 4, format, SurfaceKind::Plain, Pool::SystemMemory, true)
                    .map_err(js)?;
                if d.get_render_target_data(&mut self.renderer, &back, &read)
                    .await
                    != Err(Error::INVALID_CALL)
                {
                    return Err(js("GetRenderTargetData accepted a multisampled source"));
                }
                for (source, filter) in [
                    (None, 2),
                    (
                        Some(Rect {
                            left: 0,
                            top: 0,
                            right: 3,
                            bottom: 4,
                        }),
                        0,
                    ),
                ] {
                    if d.stretch_rect(&mut self.renderer, &back, source, &resolved, None, filter)
                        != Err(Error::INVALID_CALL)
                    {
                        return Err(js("StretchRect accepted a filtered or partial resolve"));
                    }
                }
                if resolved.image().revision() != 0 {
                    return Err(js("invalid resolve changed the destination"));
                }
                let before = self.renderer.statistics();
                d.stretch_rect(&mut self.renderer, &back, None, &resolved, None, 0)
                    .map_err(js)?;
                let stats = self.renderer.statistics();
                if (stats.readbacks, stats.texture_bytes_uploaded)
                    != (before.readbacks, before.texture_bytes_uploaded)
                {
                    return Err(js(format!(
                        "{profile:?} resolve added {} readbacks and {} upload bytes",
                        stats.readbacks - before.readbacks,
                        stats.texture_bytes_uploaded - before.texture_bytes_uploaded,
                    )));
                }
                d.get_render_target_data(&mut self.renderer, &resolved, &read)
                    .await
                    .map_err(js)?;
                read
            };
            self.renderer.readback(result.image()).await.map_err(js)?;
            let bytes = result.image().try_read(|b| b.to_vec()).map_err(js)?;
            let half = |v: u8| matches!(v, 127 | 128);
            let alpha = |v: u8| format == F::Xrgb8888 || v == 255;
            let after = self.renderer.statistics();
            if (
                after.batches - first.batches,
                after.render_passes - first.render_passes,
                after.draws - first.draws,
                after.readbacks - first.readbacks,
            ) != (2, 2, 2, 1)
            {
                return Err(js(format!(
                    "{profile:?} added extra draw passes or readbacks"
                )));
            }
            if !bytes
                .chunks_exact(4)
                .all(|p| p[0] == 0 && half(p[1]) && half(p[2]) && alpha(p[3]))
            {
                return Err(js(format!(
                    "{profile:?} multisample depth or mask resolved to {:?}",
                    &bytes[..4]
                )));
            }

            for (key, val) in [(7, 0), (52, 1), (55, 1), (56, 3)] {
                d.set_render_state(key, val).map_err(js)?;
            }
            d.begin_scene().map_err(js)?;
            draw(&mut d, &mut self.renderer, 0.9, 0xff0000ff).map_err(js)?;
            d.end_scene().map_err(js)?;
            let presented = d
                .present_when_ready(&mut self.renderer, PresentRequest::full())
                .await
                .map_err(js)?;
            if presented.status != PresentStatus::Presented || presented.image.id() != back.id() {
                return Err(js(format!(
                    "{profile:?} did not present its multisampled back buffer"
                )));
            }
            self.renderer.readback(&presented.image).await.map_err(js)?;
            let bytes = presented.image.try_read(|b| b.to_vec()).map_err(js)?;
            if !bytes
                .chunks_exact(4)
                .all(|p| half(p[0]) && half(p[1]) && p[2] == 0 && alpha(p[3]))
            {
                return Err(js(format!(
                    "{profile:?} multisample stencil resolved to {:?}",
                    &bytes[..4]
                )));
            }
        }
        // A preceding COPY present gives the canvas a retained client-area front.
        let size = 64;
        let previous = Image::new(size, size, F::Argb8888).map_err(js)?;
        self.renderer
            .present_copy_image(&previous, None, None, None, None)
            .map_err(js)?;
        let factory = Factory::for_renderer(SdkProfile::D3d9, Default::default(), &self.renderer);
        let mut params = PresentationParameters::windowed(size, size, F::Argb8888);
        params.multisample = 4;
        let mut d = factory.create_device(1, 1, params).map_err(js)?;
        d.clear(&mut self.renderer, &[], Some([1., 0., 0., 1.]), None, None)
            .map_err(js)?;
        let frame = d
            .present_when_ready(&mut self.renderer, PresentRequest::full())
            .await
            .map_err(|error| {
                js(format!(
                    "four-sample present after a COPY present failed: {error:?}"
                ))
            })?;
        if frame.status != PresentStatus::Presented {
            return Err(js("four-sample frame after COPY was not accepted"));
        }
        Ok(())
    }
}
