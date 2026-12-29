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
        // Distinct D2D devices still refer to one physical DXGI back buffer.
        {
            let mut alias = factory
                .create_device(d3.dxgi_device(), renderer)
                .map_err(js)?
                .create_surface_render_target(
                    chain.get_buffer(0).map_err(js)?,
                    d2::AlphaMode::Ignore,
                    [96.; 2],
                )
                .map_err(js)?;
            alias.begin_draw();
            if alias.end_draw(renderer).err().map(|e| e.error)
                != Some(d2::Error::BITMAP_BOUND_AS_TARGET)
            {
                return Err(js("two Direct2D devices wrote the same DXGI buffer"));
            }
        }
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
        let staging = device
            .create_readback_bitmap(
                [64, 32],
                PixelFormat::Abgr8888,
                d2::AlphaMode::Premultiplied,
                [96.; 2],
            )
            .map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &target.target().unwrap(), [0, 0, 64, 32])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        let reads = counts()?[0];
        staging.map_read(renderer).await.map_err(js)?.unmap();
        if counts()?[0] != reads {
            return Err(js("unchanged Direct2D staging data mapped from GPU twice"));
        }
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
        let generation=chain.generation();
        // A closed, never-executed list still owns its DXGI source. Neither
        // resize rejection can retire the scene or its composed glyphs.
        let mut retained=device.create_command_list();
        retained.record(d2::Command::Bitmap(target.target().unwrap(),[0.,0.,64.,32.],None,1.,d2::Interpolation::Nearest)).map_err(js)?;
        retained.close().map_err(js)?;
        chain.present(renderer, 0, 0).await.map_err(js)?;
        drop(target);
        if !matches!(chain.resize_buffers(renderer,resize).await,Err(dxgi::Error::INVALID_CALL)) || chain.generation()!=generation {
            return Err(js("recorded DXGI bitmap lost its generation"));
        }
        let old=device.from_surface(chain.get_buffer(0).map_err(js)?,d2::AlphaMode::Premultiplied,[96.;2]).map_err(js)?;
        if old.read_pixels(renderer).await.map_err(js)? != pixels {
            return Err(js("failed ResizeBuffers changed the composed glyphs"));
        }
        drop(old);
        drop(retained);
        let source = d3.texture_from_back_buffer(chain.get_buffer(0).map_err(js)?).map_err(js)?;
        let external = d3.create_render_target_view(&source).map_err(js)?;
        drop(source);
        let mut deferred = d3.create_deferred_context().map_err(js)?;
        deferred.clear_render_target_view(&external, [0.; 4]).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        drop(deferred);
        drop(external);
        if !matches!(chain.resize_buffers(renderer, resize).await, Err(dxgi::Error::INVALID_CALL))
            || chain.generation() != generation || chain.desc().width != 64 || chain.desc().height != 32
        {
            return Err(js("unexecuted D3D11 list lost the composed surface"));
        }
        let old = device.from_surface(chain.get_buffer(0).map_err(js)?, d2::AlphaMode::Premultiplied, [96.; 2]).map_err(js)?;
        if old.read_pixels(renderer).await.map_err(js)? != pixels {
            return Err(js("unexecuted D3D11 clear changed the composed glyphs"));
        }
        drop(old);
        drop(commands);
        chain.resize_buffers(renderer, resize).await.map_err(js)?;
        if chain.get_buffer(0).map_err(js)?.extent() != [80, 40] {
            return Err(js("new overlay buffer kept its old extent"));
        }
        if chain.generation()!=generation+1 {return Err(js("last release did not advance the generation"));}

        // A recorded BlendImage uses the original rectangle, target offset
        // and blend mode after its caller releases the foreground bitmap.
        {
            let dst=device.create_bitmap([8,8],PixelFormat::Abgr8888,d2::AlphaMode::Premultiplied,[96.;2],None).map_err(js)?;
            let src=device.create_bitmap([1,1],PixelFormat::Abgr8888,d2::AlphaMode::Premultiplied,[96.;2],Some((&[0,255,0,255],4))).map_err(js)?;
            let mut list=device.create_command_list();
            list.record(d2::Command::BlendImage(d2::BlendSource::Bitmap(src),0,Some([3.,4.]),Some([0.,0.,1.,1.]),d2::Interpolation::Nearest)).map_err(js)?;
            list.close().map_err(js)?;
            let mut context=device.create_render_target(&dst).map_err(js)?;
            context.begin_draw();
            context.clear([1.,0.,0.,1.]);
            context.draw_command_list(&list);
            context.end_draw(renderer).map_err(js)?;
            let pixels=dst.read_pixels(renderer).await.map_err(js)?;
            if pixels[140..144]!=[0,0,0,255] || pixels[144..148]!=[255,0,0,255] {return Err(js("BlendImage did not multiply at the target offset"));}
        }

        // The checkerboard patch needs interior subdivision. Its neighbor
        // traverses the shared edge in reverse at pixel centers. A missing
        // triangle or double coverage changes alpha along either diagonal.
        {
            use d2::gradient_mesh::{Edge, Patch};
            let red = [1., 0., 0., 0.5];
            let blue = [0., 0., 1., 0.5];
            let mesh = device
                .create_gradient_mesh(&[
                    Patch {
                        points: std::array::from_fn(|y| {
                            std::array::from_fn(|x| [0.5 + 4. * x as f32, 0.5 + 4. * y as f32])
                        }),
                        colors: [red, blue, blue, red],
                        edges: [
                            Edge::Antialiased,
                            Edge::Aliased,
                            Edge::Aliased,
                            Edge::Aliased,
                        ],
                    },
                    Patch {
                        points: std::array::from_fn(|y| {
                            std::array::from_fn(|x| [12.5 + 4.25 * x as f32, 12.5 - 4. * y as f32])
                        }),
                        colors: [[0., 1., 0., 0.5]; 4],
                        edges: [
                            Edge::Aliased,
                            Edge::Aliased,
                            Edge::Aliased,
                            Edge::AliasedInflated,
                        ],
                    },
                ])
                .map_err(js)?;
            let image = device
                .create_bitmap(
                    [32, 16],
                    PixelFormat::Abgr8888,
                    d2::AlphaMode::Premultiplied,
                    [96.; 2],
                    None,
                )
                .map_err(js)?;
            let mut context = device.create_render_target(&image).map_err(js)?;
            context.begin_draw();
            context.clear([0.; 4]);
            context.draw_gradient_mesh(&mesh);
            context.end_draw(renderer).map_err(js)?;
            let bytes = image.read_pixels(renderer).await.map_err(js)?;
            let pixel = |x: usize, y: usize| &bytes[4 * (32 * y + x)..][..4];
            for y in 1..12 {
                for x in 0..=25 {
                    let c = pixel(x, y);
                    if !(126..=129).contains(&c[3]) || x >= 12 && c[1] != c[3] {
                        return Err(js(format!("mesh seam ({x},{y}) {c:?}")));
                    }
                }
            }
            let center = pixel(6, 6);
            if !(62..=66).contains(&center[0])
                || !(62..=66).contains(&center[2])
                || !(62..=66).contains(&pixel(6, 0)[3])
                || pixel(26, 6)[3] != 0
            {
                return Err(js(format!(
                    "mesh center {center:?} AA {:?} outside {:?}",
                    pixel(6, 0),
                    pixel(26, 6)
                )));
            }
        }

        // A quarter turn turns two side-by-side tiles into a horizontal
        // seam. Compare nearest ownership and interpolation across it after
        // releasing the live cache and source before EndDraw.
        {
            use std::rc::Rc;
            struct Wic;
            impl d2::WicSource for Wic {
                fn description(&self) -> d2::Result<d2::WicDescription> {
                    Ok(d2::WicDescription {
                        size: [4, 2],
                        format: PixelFormat::Abgr8888,
                        alpha: d2::AlphaMode::Premultiplied,
                    })
                }
                fn copy_pixels(
                    &self,
                    [l, t, r, b]: [u32; 4],
                    pitch: u32,
                    data: &mut [u8],
                ) -> d2::Result<()> {
                    for y in t..b {
                        for x in l..r {
                            let i = ((y - t) * pitch + (x - l) * 4) as usize;
                            data[i..i + 4].copy_from_slice(&[
                                (x * 32) as u8,
                                (y * 64) as u8,
                                0,
                                128,
                            ]);
                        }
                    }
                    Ok(())
                }
            }
            let source = device
                .create_image_source_from_wic(Rc::new(Wic), d2::ImageLoading::OnDemand, None)
                .map_err(js)?;
            source.ensure_cached(Some([0, 0, 2, 2])).map_err(js)?;
            let view = device
                .create_transformed_image_source(
                    &source,
                    d2::ImageTransform {
                        orientation: 8,
                        scale: [2.; 2],
                        ..Default::default()
                    },
                )
                .map_err(js)?;
            let image = device
                .create_bitmap(
                    [8, 8],
                    PixelFormat::Abgr8888,
                    d2::AlphaMode::Premultiplied,
                    [96.; 2],
                    None,
                )
                .map_err(js)?;
            let mut context = device.create_render_target(&image).map_err(js)?;
            context.begin_draw();
            context.clear([0.; 4]);
            context.draw_image_source(&view, [0.; 2], None, d2::Interpolation::Nearest);
            context.draw_image_source(&view, [4., 0.], None, d2::Interpolation::Linear);
            source.trim_cache(None).map_err(js)?;
            drop(view);
            drop(source);
            context.end_draw(renderer).map_err(js)?;
            let bytes = image.read_pixels(renderer).await.map_err(js)?;
            for (i, pixel) in bytes.chunks_exact(4).enumerate() {
                let x = i % 8;
                let y = i / 8;
                let expected = if x < 4 {
                    [(y / 2 * 32) as u8, ((1 - x / 2) * 64) as u8, 0, 128]
                } else {
                    [
                        (y * 16).saturating_sub(8).min(96) as u8,
                        [64, 48, 16, 0][x - 4],
                        0,
                        128,
                    ]
                };
                if pixel.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                    return Err(js(format!(
                        "WIC rotation ({x},{y}) {pixel:?} expected {expected:?}"
                    )));
                }
            }
        }

        verify_video_overlays(renderer).await?;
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
                    || (warm && stats.geometry_bytes_uploaded != old.geometry_bytes_uploaded)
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
        use d2::sprites::{Column, SpriteColumns};
        let batch = device.create_sprite_batch();
        let positions: Vec<_> = (0..100_000)
            .map(|i| {
                let x = (i % 500) as f32;
                let y = (i / 500) as f32;
                [x, y, x + 1., y + 1.]
            })
            .collect();
        batch
            .add_sprites(
                100_000,
                SpriteColumns {
                    destinations: Some(Column::Values(&positions)),
                    ..Default::default()
                },
            )
            .map_err(js)?;
        let bitmap = device
            .create_bitmap(
                [512, 256],
                PixelFormat::Argb8888,
                d2::AlphaMode::Premultiplied,
                [96.; 2],
                None,
            )
            .map_err(js)?;
        let sprite = device
            .create_bitmap(
                [1, 1],
                PixelFormat::Abgr8888,
                d2::AlphaMode::Premultiplied,
                [96.; 2],
                Some((&[255; 4], 4)),
            )
            .map_err(js)?;
        let mut target = device.create_render_target(&bitmap).map_err(js)?;
        for i in 0..3 {
            if i == 2 {
                batch
                    .set_sprites(
                        50_000,
                        1000,
                        SpriteColumns {
                            colors: Some(Column::Strided {
                                bytes: bytemuck::bytes_of(&[1., 0., 0., 1f32]),
                                stride: 0,
                            }),
                            ..Default::default()
                        },
                    )
                    .map_err(js)?;
            }
            let old = renderer.statistics();
            let before = counts()?;
            let start = now()?;
            target.begin_draw();
            target.draw_sprite_batch(
                &batch,
                0,
                100_000,
                &sprite,
                d2::Interpolation::Nearest,
                true,
            );
            target.end_draw(renderer).map_err(js)?;
            let elapsed = now()? - start;
            let stats = renderer.statistics();
            let uploaded = stats.geometry_bytes_uploaded - old.geometry_bytes_uploaded;
            if counts()? != [before[0], before[1] + 1.]
                || stats.draws != old.draws + 1
                || i == 1 && uploaded != 0
                || i == 2 && !(1..=128_000).contains(&uploaded)
            {
                return Err(js(format!(
                    "sprite phase {i}: uploaded {uploaded}, draws {}",
                    stats.draws - old.draws
                )));
            }
            samples.extend([elapsed, uploaded as f64]);
            renderer.wait().await.map_err(js)?;
        }
        Ok(samples)
    }
}

async fn verify_video_overlays(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::graphics::{
        TypedFormat,
        overlay::{Chroma, Composite, Overlay, Quad, Span},
    };
    let plane = |width, format, bytes: &[u8]| -> Result<Image, JsValue> {
        let image = Image::new(width, 1, format).map_err(js)?;
        image
            .try_write(|v| v[..bytes.len()].copy_from_slice(bytes))
            .map_err(js)?;
        Ok(image)
    };
    let luma = plane(5, PixelFormat::Typed(TypedFormat::R8Unorm), &[126; 5])?;
    let renderable = plane(5, PixelFormat::R8Unorm, &[126; 5])?;
    let cb = plane(3, PixelFormat::R8Unorm, &[96, 128, 160])?;
    let cr = plane(3, PixelFormat::R8Unorm, &[160, 128, 96])?;
    let uv = plane(
        3,
        PixelFormat::Typed(TypedFormat::Rg8Unorm),
        &[96, 160, 128, 128, 160, 96],
    )?;
    let target = Image::new(5, 17, PixelFormat::Abgr8888).map_err(js)?;
    let mut frame = Overlay::default();
    for separate in [false, true] {
        let chroma = if separate {
            Chroma::Separate(cb.clone(), cr.clone())
        } else {
            Chroma::Interleaved(uv.clone())
        };
        let start = frame.quads.len() as u32;
        for space in 5..=11 {
            let top = frame.quads.len() as f32;
            let rect = [0., top, 5., top + 1.];
            frame.quads.push(Quad {
                bounds: rect,
                rect,
                clip: rect,
                inverse: [1., 0., 0., 1.],
                offset_radii: [0.; 4],
                source: [0., 0., 5., 1.],
                params: [5., 17., 1., 0.],
                color: [space as f32, 0., u32::from(separate) as f32, 0.],
            });
        }
        frame.spans.push(Span {
            filter: None,
            target: target.clone(),
            source: Some(if separate {
                renderable.clone()
            } else {
                luma.clone()
            }),
            mask: None,
            chroma: Some(Box::new(chroma)),
            instances: start..start + 7,
            composite: Composite::Copy,
            opaque: false,
        });
    }
    let rgba = PixelFormat::Typed(TypedFormat::Rgba8Unorm);
    let ayuv = plane(5, rgba, &[255, 85, 76, 128].repeat(5))?;
    let yuy2 = plane(
        3,
        rgba,
        &[16, 128, 64, 128, 112, 128, 160, 128, 208, 128, 255, 128],
    )?;
    for (row, source, chroma, space, left, filter) in [
        (14u32, ayuv, Chroma::Ayuv, 5., 0., 1.),
        (15, yuy2.clone(), Chroma::Yuy2, 9., 0., 1.),
        (16, yuy2, Chroma::Yuy2, 9., 0.5, 2.),
    ] {
        let rect = [0., row as f32, 5., (row + 1) as f32];
        frame.quads.push(Quad {
            bounds: rect,
            rect,
            clip: rect,
            inverse: [1., 0., 0., 1.],
            offset_radii: [0.; 4],
            source: [left, 0., left + 5., 1.],
            params: [5., 17., filter, 0.],
            color: [space, 0., chroma.layout() as f32, 0.],
        });
        frame.spans.push(Span {
            filter: None,
            target: target.clone(),
            source: Some(source),
            mask: None,
            chroma: Some(Box::new(chroma)),
            instances: row..row + 1,
            composite: Composite::Copy,
            opaque: false,
        });
    }
    let before = renderer.statistics().readbacks;
    renderer.overlay(&frame).map_err(js)?;
    renderer.synchronize_image(&target).await.map_err(js)?;
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("unexpected planar overlay readback"));
    }
    target
        .try_read(|bytes| {
            for (i, pixel) in bytes.chunks_exact(4).enumerate() {
                let x = i % 5;
                let space = i / 5 % 7 + 5;
                // Reference via Kr and Kb instead of the shader's expanded matrix.
                let (kr, kb) = match space {
                    5..=7 => (0.299, 0.114),
                    8..=9 => (0.2126, 0.0722),
                    _ => (0.2627, 0.0593),
                };
                let center = if space == 5 { 0.25 } else { 0. };
                let u = (x as f32 * 0.5 - center).clamp(0., 2.);
                let studio = space % 2 == 0;
                let y = if studio { 110. / 219. } else { 126. / 255. };
                let c = (u - 1.) * 32. / if studio { 224. } else { 255. };
                let r = y - 2. * (1. - kr) * c;
                let b = y + 2. * (1. - kb) * c;
                let g = (y - kr * r - kb * b) / (1. - kr - kb);
                let expected = match i / 5 {
                    14 => [128, 0, 0, 128],
                    15 | 16 => {
                        let value = if i / 5 == 15 {
                            [16, 64, 112, 160, 208]
                        } else {
                            [40, 88, 136, 184, 232]
                        }[x];
                        [value, value, value, 255]
                    }
                    _ => [r, g, b, 1.].map(|v| (v * 255.).round() as u8),
                };
                if pixel.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 2) {
                    return Err(js(format!(
                        "video plane row {} x{x} space{space} {pixel:?} expected {expected:?}",
                        i / 5
                    )));
                }
            }
            Ok(())
        })
        .map_err(js)?
}
