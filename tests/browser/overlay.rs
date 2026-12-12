#[wasm_bindgen]
impl Probe {
    pub async fn verify_overlays(
        &mut self,
        clock: &js_sys::Function,
        counters: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct2d as d2, direct3d11,
            directwrite::{FontFace, Glyph, GlyphRun},
            dxgi,
        };
        let now = || {
            clock
                .call0(&JsValue::NULL)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let counts = || -> Result<[f64; 2], JsValue> {
            let data = js_sys::Array::from(&counters.call0(&JsValue::NULL)?);
            Ok([data.get(0).as_f64().unwrap(), data.get(2).as_f64().unwrap()])
        };
        let renderer = &mut self.renderer;
        let dx = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(202)]).map_err(js)?;
        let d3 = direct3d11::Device::new(dx.enum_adapter(0).map_err(js)?, renderer);
        let factory = d2::Factory::new(d2::FactoryType::SingleThreaded, [96.; 2]).map_err(js)?;
        let device = factory
            .create_device(d3.dxgi_device(), renderer)
            .map_err(js)?;
        let mut chain = dx
            .create_swap_chain(
                d3.dxgi_device(),
                renderer,
                dxgi::SwapChainDesc {
                    width: 64,
                    height: 32,
                    format: PixelFormat::Abgr8888,
                    buffer_count: 1,
                    effect: dxgi::SwapEffect::Sequential,
                    output: dxgi::Output::Headless,
                },
            )
            .await
            .map_err(js)?;
        let buffer = chain.get_buffer(0).map_err(js)?;
        let texture = d3.texture_from_back_buffer(buffer.clone()).map_err(js)?;
        let view = d3.create_render_target_view(&texture).map_err(js)?;
        d3.immediate_context()
            .clear_render_target_view(renderer, &view, [1., 0., 0., 1.])
            .map_err(js)?;
        renderer.submit_pending().map_err(js)?;
        drop(view);
        drop(texture);
        let mut target = device
            .create_surface_render_target(buffer, d2::AlphaMode::Premultiplied, [96.; 2])
            .map_err(js)?;
        let resize = dxgi::ResizeBuffers {
            width: 80,
            height: 40,
            buffer_count: 1,
            format: None,
        };
        if !matches!(
            chain.resize_buffers(renderer, resize).await,
            Err(dxgi::Error::INVALID_CALL)
        ) {
            return Err(js("DXGI did not retain overlay"));
        }
        let green = device.create_solid_color_brush([0., 1., 0., 1.]);
        let blue = device.create_solid_color_brush([0., 0., 1., 1.]);
        let white = device.create_solid_color_brush([1.; 4]);
        let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).map_err(js)?;
        use ringdx::directwrite as dw;
        let text = dw::Factories::default()
            .create_factory(dw::FactoryType::Shared, &dw::FACTORY_IID)
            .map_err(js)?;
        let format = dw::TextFormat::new(face.clone(), 16., "en").map_err(js)?;
        let layout = text
            .text_layout(&[u16::from(b'A')], &format, 18., 32.)
            .map_err(js)?;
        let id = face.glyph_index('A');
        let run = GlyphRun {
            face,
            em_size: 16.,
            bidi_level: 0,
            sideways: false,
            glyphs: vec![Glyph {
                id,
                advance: 12.,
                ..Default::default()
            }],
        };
        let path = factory
            .create_rectangle_geometry([0., 0., 4., 4.])
            .map_err(js)?;
        let before = counts()?;
        target.begin_draw();
        target.push_axis_aligned_clip([2., 2., 6., 6.], d2::Antialias::Aliased);
        target.fill_rectangle([0., 0., 12., 12.], &green);
        target.pop_axis_aligned_clip();
        target.fill_ellipse([12., 12.], [4., 4.], &blue);
        target.draw_text_layout([22., 1.], &layout, &white);
        target.push_layer([40., 8., 48., 16.], 0.5);
        target.fill_rectangle([40., 8., 48., 16.], &blue);
        target.fill_rectangle([40., 8., 48., 16.], &blue);
        target.pop_layer();
        target.set_transform(d2::Matrix::translation([54., 16.]));
        target.fill_geometry(&path, &green);
        target.end_draw(renderer).map_err(js)?;
        let after = counts()?;
        if after != [before[0], before[1] + 1.] {
            return Err(js(format!(
                "overlay submissions or reads {before:?} {after:?}"
            )));
        }
        let pixels = target
            .target()
            .unwrap()
            .read_pixels(renderer)
            .await
            .map_err(js)?;
        let pixel = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..][..4];
        if pixel(0, 0) != [255, 0, 0, 255]
            || pixel(4, 4) != [0, 255, 0, 255]
            || pixel(12, 12) != [0, 0, 255, 255]
            || pixel(55, 17) != [0, 255, 0, 255]
            || !(126..=129).contains(&pixel(42, 10)[0])
            || !(126..=129).contains(&pixel(42, 10)[2])
            || !(2..21).any(|y| (20..38).any(|x| pixel(x, y)[1] > 127))
        {
            return Err(js(format!(
                "overlay mismatch: scene {:?}, clip {:?}, ellipse {:?}, path {:?}, layer {:?}",
                pixel(0, 0),
                pixel(4, 4),
                pixel(12, 12),
                pixel(55, 17),
                pixel(42, 10)
            )));
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        drop(target);
        chain.resize_buffers(renderer, resize).await.map_err(js)?;

        let mut samples = Vec::new();
        for (kind, n) in [(0, 10_000), (1, 1000), (2, 500), (3, 1)] {
            let size = if kind == 3 { [3840, 2160] } else { [512, 512] };
            let bitmap = device
                .create_bitmap(
                    size,
                    PixelFormat::Argb8888,
                    d2::AlphaMode::Premultiplied,
                    [96.; 2],
                    None,
                )
                .map_err(js)?;
            let mut target = device.create_render_target(&bitmap).map_err(js)?;
            for warm in [false, true] {
                let old = renderer.statistics();
                let before = counts()?;
                let start = now()?;
                target.begin_draw();
                for i in 0..n {
                    let x = (i % 100) as f32 * 5.;
                    let y = (i / 100) as f32 * 5.;
                    match kind {
                        0 => target.fill_rectangle([x, y, x + 4., y + 4.], &green),
                        1 => target.draw_glyph_run([x, y + 20.], &run, &white),
                        2 => {
                            target.set_transform(
                                d2::Matrix::rotate(15., [0., 0.])
                                    .then(d2::Matrix::translation([20., 20.])),
                            );
                            target.fill_geometry(&path, &green);
                        }
                        _ => {
                            let bounds = [0., 0., 3840., 2160.];
                            target.push_layer(bounds, 0.5);
                            target.fill_rectangle(bounds, &green);
                            target.pop_layer();
                        }
                    }
                }
                target.end_draw(renderer).map_err(js)?;
                let elapsed = now()? - start;
                let after = counts()?;
                let stats = renderer.statistics();
                if after != [before[0], before[1] + 1.]
                    || (kind != 3 && stats.draws != old.draws + 1)
                    || (warm
                        && kind != 3
                        && stats.texture_bytes_uploaded != old.texture_bytes_uploaded)
                {
                    return Err(js(format!(
                        "overlay {kind} warm={warm} counters={before:?}->{after:?} draws={} texture bytes={}",
                        stats.draws - old.draws,
                        stats.texture_bytes_uploaded - old.texture_bytes_uploaded
                    )));
                }
                samples.extend([
                    elapsed,
                    (stats.draws - old.draws) as f64,
                    (stats.render_passes - old.render_passes) as f64,
                    (stats.geometry_bytes_uploaded - old.geometry_bytes_uploaded) as f64,
                    (stats.texture_bytes_uploaded - old.texture_bytes_uploaded) as f64,
                    (stats.cached_pipelines.saturating_sub(old.cached_pipelines)) as f64,
                ]);
                renderer.wait().await.map_err(js)?;
            }
        }
        Ok(samples)
    }
}
