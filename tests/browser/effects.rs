#[wasm_bindgen]
impl Probe {
    pub async fn verify_effects(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct2d::{
                self as d2,
                effects::{Input, Kind, Value},
            },
            direct3d11, dxgi,
        };
        let renderer = &mut self.renderer;
        let dx = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(203)]).map_err(js)?;
        let d3 = direct3d11::Device::new(dx.enum_adapter(0).map_err(js)?, renderer);
        let factory = d2::Factory::new(d2::FactoryType::SingleThreaded, [96.; 2]).map_err(js)?;
        let d = factory
            .create_device(d3.dxgi_device(), renderer)
            .map_err(js)?;
        let format = PixelFormat::Abgr8888;
        let alpha = d2::AlphaMode::Premultiplied;
        let size = [16; 2];
        let image = d
            .create_bitmap(size, format, alpha, [96.; 2], None)
            .map_err(js)?;
        let output = d
            .create_bitmap(size, format, alpha, [96.; 2], None)
            .map_err(js)?;
        let mut target = d.create_render_target(&output).map_err(js)?;
        let staging = d
            .create_readback_bitmap(size, format, alpha, [96.; 2])
            .map_err(js)?;
        let saturation = d.create_effect(Kind::Saturation);
        saturation.set_value(0, Value::Float(0.)).map_err(js)?;
        saturation
            .set_input(0, Some(&Input::Bitmap(image.clone())))
            .map_err(js)?;
        let opacity = d.create_effect(Kind::Opacity);
        opacity.set_value(0, Value::Float(0.5)).map_err(js)?;
        opacity
            .set_input(0, Some(&Input::Effect(saturation)))
            .map_err(js)?;
        let blur = d.create_effect(Kind::GaussianBlur);
        blur.set_value(0, Value::Float(1.)).map_err(js)?;
        blur.set_input(0, Some(&Input::Effect(opacity)))
            .map_err(js)?;
        // Independent references: grayscale is 0.2126R+0.7152G+0.0722B.
        for (frame, gray) in [27u8, 27, 91].into_iter().enumerate() {
            if frame != 1 {
                let color = if frame == 0 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                };
                image
                    .copy_from_memory([0, 0, 16, 16], &color.repeat(16 * 16), 64)
                    .map_err(js)?;
            }
            target.begin_draw();
            target.clear([0.; 4]);
            target.push_axis_aligned_clip([4., 4., 12., 12.], d2::Antialias::Aliased);
            target.draw_effect(&blur, [0.; 2], None, d2::Interpolation::Nearest);
            target.pop_axis_aligned_clip();
            target.end_draw(renderer).map_err(js)?;
            staging
                .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
                .map_err(js)?;
            let mapped = staging.map_read(renderer).await.map_err(js)?;
            let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
            mapped.unmap();
            for (i, rgba) in pixels.chunks_exact(4).enumerate() {
                let (x, y) = (i % 16, i / 16);
                let expected = if (4..12).contains(&x) && (4..12).contains(&y) {
                    [gray, gray, gray, 128]
                } else {
                    [0; 4]
                };
                if rgba.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                    return Err(js(format!(
                        "effect frame {frame} pixel {x},{y} expected {expected:?} got {rgba:?}"
                    )));
                }
            }
        }
        // Blue changes fastest. Each entry stores (B, G*R, B*R); the
        // ignored fourth channel is deliberately zero. Padded rows and
        // planes plus unequal extents expose transposed addressing.
        {
            let mut data = [0xab; 70];
            for r in 0..2 {
                for g in 0..2 {
                    for b in 0..3 {
                        let offset = 38 * r + 16 * g + 4 * b;
                        let blue = [0, 128, 255][b];
                        data[offset..offset + 4].copy_from_slice(&[
                            blue,
                            (255 * g * r) as u8,
                            blue * r as u8,
                            0,
                        ]);
                    }
                }
            }
            let table = d
                .create_lookup_table_3d(1, [3, 2, 2], &data, [16, 38])
                .map_err(js)?;
            data.fill(0);
            let lut = d.create_effect(Kind::LookupTable3D);
            lut.set_value(0, Value::LookupTable3D(Some(table)))
                .map_err(js)?;
            let source = d
                .create_bitmap(
                    [1; 2],
                    format,
                    alpha,
                    [96.; 2],
                    Some((&[32, 64, 96, 128], 4)),
                )
                .map_err(js)?;
            lut.set_input(0, Some(&Input::Bitmap(source))).map_err(js)?;
            for (mode, expected) in [(1, [96u8, 16, 24, 128]), (2, [96, 8, 12, 128])] {
                lut.set_value(1, Value::Enum(mode)).map_err(js)?;
                let before = renderer.statistics().texture_bytes_uploaded;
                target.begin_draw();
                target.clear([0.; 4]);
                target.draw_effect(&lut, [0.; 2], None, d2::Interpolation::Nearest);
                target.end_draw(renderer).map_err(js)?;
                let bytes = renderer.statistics().texture_bytes_uploaded - before;
                let pixels = output.read_pixels(renderer).await.map_err(js)?;
                let rgba = &pixels[..4];
                if rgba.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1)
                    || (mode == 2 && bytes != 0)
                {
                    return Err(js(format!(
                        "lookup alpha mode {mode}: expected {expected:?}, got {rgba:?}, uploaded {bytes}"
                    )));
                }
            }
        }
        // The center of pixel x has gradient parameter (x + 0.5 - 4) / 4.
        // Cover negative and repeated periods independently of the CPU sampler.
        target.begin_draw();
        let modes = [
            d2::GradientExtend::Clamp,
            d2::GradientExtend::Wrap,
            d2::GradientExtend::Mirror,
        ];
        for (row, extend) in modes.into_iter().enumerate() {
            let stops = d
                .create_gradient_stops_with(
                    &[
                        d2::GradientStop {
                            position: 0.,
                            color: [0., 0., 0., 1.],
                        },
                        d2::GradientStop {
                            position: 1.,
                            color: [1.; 4],
                        },
                    ],
                    d2::GradientGamma::Srgb,
                    extend,
                )
                .map_err(js)?;
            let brush = d
                .create_linear_gradient_brush([4., 0.], [8., 0.], &stops)
                .map_err(js)?;
            let y = row as f32 * 4.;
            let rect = [0., y, 16., y + 4.];
            if row == 1 {
                let path = factory.create_rectangle_geometry(rect).map_err(js)?;
                target.fill_geometry(&path, &brush);
            } else {
                target.fill_rectangle(rect, &brush);
            }
        }
        // x=8 is exactly on a double stop. The fade back to black ends
        // four pixels later, inside a single interval of the ordinary LUT.
        let black = d2::GradientStop {
            position: 0.5,
            color: [0., 0., 0., 1.],
        };
        let edge = [
            black,
            d2::GradientStop {
                color: [1.; 4],
                ..black
            },
            d2::GradientStop {
                position: 0.5 + 4. / 8192.,
                ..black
            },
        ];
        for (row, gamma) in [d2::GradientGamma::Srgb, d2::GradientGamma::Linear]
            .into_iter()
            .enumerate()
        {
            let stops = d
                .create_gradient_stops_with(&edge, gamma, d2::GradientExtend::Clamp)
                .map_err(js)?;
            let brush = d
                .create_linear_gradient_brush([8.5 - 4096., 0.], [8.5 + 4096., 0.], &stops)
                .map_err(js)?;
            let y = 12. + row as f32 * 2.;
            target.fill_rectangle([0., y, 16., y + 2.], &brush);
        }
        target.end_draw(renderer).map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        for (i, rgba) in pixels.chunks_exact(4).take(16 * 12).enumerate() {
            let x = i % 16;
            let row = i / (4 * 16);
            let rising = [32, 96, 159, 223];
            let gray = match row {
                0 if x < 4 => 0,
                0 if x >= 8 => 255,
                2 if (x / 4).is_multiple_of(2) => rising[3 - x % 4],
                _ => rising[x % 4],
            };
            if rgba
                .iter()
                .zip([gray, gray, gray, 255])
                .any(|(a, b)| a.abs_diff(b) > 1)
            {
                return Err(js(format!(
                    "gradient row {row} x {x}, expected {gray} got {rgba:?}"
                )));
            }
        }
        for (i, rgba) in pixels.chunks_exact(4).enumerate().skip(16 * 12) {
            let x = i % 16;
            let fade = if i / 16 < 14 {
                [255, 191, 128, 64]
            } else {
                [255, 225, 188, 137]
            };
            let gray = if (8..12).contains(&x) { fade[x - 8] } else { 0 };
            if rgba
                .iter()
                .zip([gray, gray, gray, 255])
                .any(|(a, b)| a.abs_diff(b) > 1)
            {
                return Err(js(format!(
                    "gradient edge pixel {i} expected {gray} got {rgba:?}"
                )));
            }
        }
        use ringdx::directwrite::{FontFace, Glyph, GlyphRun};
        let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).map_err(js)?;
        let run = GlyphRun {
            glyphs: vec![
                Glyph {
                    id: face.glyph_index('A'),
                    advance: 8.25,
                    ..Default::default()
                };
                2
            ],
            face,
            em_size: 11.,
            bidi_level: 0,
            sideways: false,
        };
        let stops = d
            .create_gradient_stops(&[
                d2::GradientStop {
                    position: 0.,
                    color: [0., 0., 0., 1.],
                },
                d2::GradientStop {
                    position: 1.,
                    color: [1.; 4],
                },
            ])
            .map_err(js)?;
        let brush = d
            .create_linear_gradient_brush([0.; 2], [16., 0.], &stops)
            .map_err(js)?;
        target.begin_draw();
        target.clear([0.; 4]);
        target.draw_glyph_run([0., 13.], &run, &brush);
        target.end_draw(renderer).map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        let mut visible = [false; 2];
        for (i, rgba) in pixels.chunks_exact(4).enumerate() {
            let x = i % 16;
            visible[x / 8] |= rgba[3] > 64;
            let gray = (rgba[3] as f32 * (x as f32 + 0.5) / 16.).round() as u8;
            if rgba[..3].iter().any(|c| c.abs_diff(gray) > 1) {
                return Err(js(format!(
                    "gradient glyph pixel {i} expected {gray}, got {rgba:?}"
                )));
            }
        }
        if visible != [true; 2] {
            return Err(js("missing glyph coverage"));
        }
        let radial = d
            .create_radial_gradient_brush(
                d2::RadialGradient {
                    center: [7.5, 7.5],
                    origin_offset: [2., 0.],
                    radii: [6., 4.],
                },
                &stops,
            )
            .map_err(js)?;
        radial.set_opacity(0.5);
        let right = factory
            .create_rectangle_geometry([8., 0., 16., 16.])
            .map_err(js)?;
        target.begin_draw();
        target.clear([0.; 4]);
        target.fill_rectangle([0., 0., 8., 16.], &radial);
        target.fill_geometry(&right, &radial);
        target.end_draw(renderer).map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        for (i, rgba) in pixels.chunks_exact(4).enumerate() {
            // Independent reference: grow nested ellipses from the focus
            // until the current pixel center first lies inside.
            let x = (i % 16) as f32 - 7.;
            let y = (i / 16) as f32 - 7.;
            let (mut lo, mut hi) = (0., 1.);
            for _ in 0..16 {
                let t = (lo + hi) * 0.5;
                let dx = (x - 2. * (1. - t)) / 6.;
                if dx * dx + y * y / 16. > t * t {
                    lo = t;
                } else {
                    hi = t;
                }
            }
            let gray = (hi * 127.5).round() as u8;
            if rgba
                .iter()
                .zip([gray, gray, gray, 128])
                .any(|(a, b)| a.abs_diff(b) > 1)
            {
                return Err(js(format!(
                    "radial pixel {i} expected gray {gray}, got {rgba:?}"
                )));
            }
        }
        // A clipped L-shaped group uses a black opacity ramp, so only the
        // alpha channel of the brush can account for red in the output.
        let mask = factory.create_path_geometry();
        let mut path = mask.open().map_err(js)?;
        path.begin_figure([3.5, 3.], true);
        for p in [[13., 3.], [13., 7.], [9., 7.], [9., 11.], [3.5, 11.]] {
            path.add_line(p);
        }
        path.end_figure(true);
        path.close().map_err(js)?;
        let stops = d
            .create_gradient_stops(&[
                d2::GradientStop {
                    position: 0.,
                    color: [0.; 4],
                },
                d2::GradientStop {
                    position: 1.,
                    color: [0., 0., 0., 1.],
                },
            ])
            .map_err(js)?;
        let ramp = d
            .create_linear_gradient_brush([0.; 2], [16., 0.], &stops)
            .map_err(js)?;
        let list = std::rc::Rc::new(d.create_command_list());
        target.set_command_target(&list).map_err(js)?;
        target.begin_draw();
        target.set_transform(d2::Matrix::translation([1., 2.]));
        target.push_layer_with(
            &d2::LayerParameters {
                bounds: [0., 0., 16., 16.],
                mask_transform: d2::Matrix::IDENTITY,
                mask_antialias: d2::Antialias::PerPrimitive,
                geometry: Some(mask),
                opacity: 0.5,
                opacity_brush: Some(ramp.clone()),
            },
            None,
        );
        target.set_transform(d2::Matrix::IDENTITY);
        target.clear([0., 1., 0., 1.]);
        target.clear([1., 0., 0., 1.]);
        target.set_primitive_blend(d2::PrimitiveBlend::Copy);
        target.pop_layer();
        target.end_draw(renderer).map_err(js)?;
        list.close().map_err(js)?;
        ramp.set_opacity(0.);
        target.set_target(Some(&output));
        target.set_primitive_blend(d2::PrimitiveBlend::SourceOver);
        target.begin_draw();
        target.clear([0., 0., 1., 1.]);
        target.draw_command_list(&list);
        target.end_draw(renderer).map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        for (i, rgba) in pixels.chunks_exact(4).enumerate() {
            let (x, y) = (i % 16, i / 16);
            let red = if (4..14).contains(&x) && (5..13).contains(&y) && (x < 10 || y < 9) {
                ((x as f32 - 0.5) / 16. * 127.5).round() as u8
            } else {
                0
            };
            // COPY inside the group must not disturb the hole or surroundings.
            let expected = if red == 0 {
                [0, 0, 255, 255]
            } else if x == 4 {
                // Half-covered left edge. The blue destination survives in
                // the uncovered half, independent of the group's opacity.
                let edge = red.div_ceil(2);
                [edge, 0, 127, 127 + edge]
            } else {
                [red, 0, 0, red]
            };
            if rgba.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                return Err(js(format!(
                    "layer pixel {x},{y} expected {expected:?}, got {rgba:?}"
                )));
            }
        }

        // Preserve the blue backdrop through a half-transparent red fill,
        // then attenuate the isolated result by the image's alpha.
        image
            .copy_from_memory([0, 0, 16, 16], &[0, 0, 0, 128].repeat(16 * 16), 64)
            .map_err(js)?;
        let opacity = d
            .create_image_brush(
                Some(Input::Bitmap(image)),
                d2::ImageBrushProperties {
                    source: [0., 0., 16., 16.],
                    extend: [0; 2],
                    interpolation: 0,
                },
            )
            .map_err(js)?;
        target.set_transform(d2::Matrix::IDENTITY);
        target.set_primitive_blend(d2::PrimitiveBlend::SourceOver);
        target.begin_draw();
        target.clear([0., 0., 1., 1.]);
        target.push_layer_with_options(
            &d2::LayerParameters {
                bounds: [2., 3., 12., 9.],
                geometry: None,
                mask_transform: d2::Matrix::IDENTITY,
                mask_antialias: d2::Antialias::Aliased,
                opacity: 1.,
                opacity_brush: Some(opacity.clone()),
            },
            None,
            d2::LayerOptions {
                initialize_from_background: true,
                ignore_alpha: true,
            },
        );
        opacity.set_opacity(0.);
        target.fill_rectangle(
            [0., 0., 16., 16.],
            &d.create_solid_color_brush([1., 0., 0., 0.5]),
        );
        target.pop_layer();
        target.end_draw(renderer).map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        for (i, rgba) in pixels.chunks_exact(4).enumerate() {
            let expected = if (2..12).contains(&(i % 16)) && (3..9).contains(&(i / 16)) {
                [64, 0, 191, 255]
            } else {
                [0, 0, 255, 255]
            };
            if rgba.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                return Err(js(format!(
                    "background layer pixel {i} expected {expected:?}, got {rgba:?}"
                )));
            }
        }

        // Exercise an A8 upload with padding, an alpha-only target, and
        // both solid and sampled fills under the same opacity mask.
        let mask = d
            .create_bitmap(
                [4, 2],
                PixelFormat::A8Unorm,
                alpha,
                [96.; 2],
                Some((&[0, 64, 128, 255, 77, 0, 0, 0, 0], 5)),
            )
            .map_err(js)?;
        let red = d.create_solid_color_brush([1., 0., 0., 0.5]);
        let green = d
            .create_bitmap(
                [4, 4],
                format,
                alpha,
                [96.; 2],
                Some((&[0, 255, 0, 255].repeat(16), 16)),
            )
            .map_err(js)?;
        let paint = d.create_bitmap_brush(Some(&green), [0; 2], 0).map_err(js)?;
        let rect = factory
            .create_rectangle_geometry([2., 6., 6., 9.])
            .map_err(js)?;
        // The 4x4 source occupies only part of an 8x8 allocation. Padding
        // must not leak through the image-brush chain.
        target.set_rendering_controls(d2::RenderingControls {
            buffer_precision: 1,
            tile_size: [8; 2],
        });
        target.set_antialias_mode(d2::Antialias::Aliased);
        target.set_target(Some(&mask));
        target.begin_draw();
        target.fill_rectangle([0., 1., 4., 2.], &red);
        target.set_target(Some(&output));
        target.clear([0.; 4]);
        target.draw_bitmap(
            &mask,
            [0., 0., 4., 2.],
            None,
            1.,
            d2::Interpolation::Nearest,
        );
        target.fill_opacity_mask(
            &mask,
            &d.create_solid_color_brush([1., 0., 0., 1.]),
            Some([0., 2., 4., 3.]),
            Some([0., 0., 4., 1.]),
        );
        target.fill_opacity_mask(
            &mask,
            &paint,
            Some([0., 3., 4., 4.]),
            Some([0., 0., 4., 1.]),
        );
        target.fill_geometry_with_opacity(&rect, &paint, &red);
        target.end_draw(renderer).map_err(js)?;

        // Copy the mesh before the final clear. The shared diagonal should
        // receive the translucent brush exactly once.
        let mesh = d.create_mesh();
        let mut sink = mesh.open().map_err(js)?;
        sink.add_triangles(&[
            [[1., 1.], [5., 1.], [5., 5.]],
            [[1., 1.], [5., 5.], [1., 5.]],
        ]);
        sink.close().map_err(js)?;
        let mut compatible = target
            .create_compatible_render_target(None, Some([6, 6]), None)
            .map_err(js)?;
        compatible.set_antialias_mode(d2::Antialias::Aliased);
        compatible.begin_draw();
        compatible.clear([0.; 4]);
        compatible.fill_device_mesh(&mesh, &red);
        output
            .copy_from_render_target(renderer, [8, 9], &mut compatible, [0, 0, 6, 6])
            .map_err(js)?;
        compatible.clear([0.; 4]);
        compatible.end_draw(renderer).map_err(js)?;
        staging
            .copy_from_bitmap(renderer, [0, 0], &output, [0, 0, 16, 16])
            .map_err(js)?;
        let mapped = staging.map_read(renderer).await.map_err(js)?;
        let pixels = mapped.read(<[u8]>::to_vec).map_err(js)?;
        mapped.unmap();
        for (i, rgba) in pixels.chunks_exact(4).enumerate() {
            let x = i % 16;
            let a = [0, 64, 128, 255].get(x).copied().unwrap_or(0);
            let expected = match i / 16 {
                0 => [0, 0, 0, a],
                1 if x < 4 => [0, 0, 0, 128],
                2 => [a, 0, 0, a],
                3 => [0, a, 0, a],
                6..=8 if (2..6).contains(&x) => [0, 128, 0, 128],
                10..=13 if (9..13).contains(&x) => [128, 0, 0, 128],
                _ => [0; 4],
            };
            if rgba.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                return Err(js(format!(
                    "mask and mesh pixel {i} expected {expected:?}, got {rgba:?}"
                )));
            }
        }
        Ok(())
    }

    pub async fn verify_bitmap_readback(&mut self) -> Result<u32, JsValue> {
        verify_bitmap_maps(&mut self.renderer).await
    }
}

async fn verify_bitmap_maps(renderer: &mut Renderer) -> Result<u32, JsValue> {
    use ringdx::{
        direct3d11::{
            Error,
            abi::{Export, Interface, Process, ReturnValue},
            creation::{DRIVER_HARDWARE, SDK_VERSION},
            qualify_feature_level,
        },
        dxgi::{AdapterDesc, Factory},
        graphics::PointerWidth,
    };
    let mut host = FeatureLevelGuest {
        width: PointerWidth::Bits64,
        memory: [0; 2048],
        interfaces: Vec::new(),
        window: None,
    };
    let mut process = Process::new(Factory::new(vec![AdapterDesc::new(204)]).map_err(js)?);
    macro_rules! call {
        ($o:expr, $s:expr, $a:expr) => {
            process
                .invoke(&mut host, renderer, $o, $s, $a)
                .await
                .map_err(js)?
        };
    }
    // The D2D bitmap round trip needs a DXGI device. Let D3D11 select its
    // highest default level, and report which level actually ran these checks.
    let create = host.export_frame(&[0, DRIVER_HARDWARE, 0, 0, 0, 0, SDK_VERSION, 24, 8, 0]);
    let result = process
        .invoke_export(&mut host, renderer, Export::D3D11CreateDevice, create)
        .await
        .map_err(js)?;
    if result.value == ReturnValue::HResult(Error::UNSUPPORTED.0)
        && qualify_feature_level(renderer, None) == Err(Error::UNSUPPORTED)
        && host.pointer(24).map_err(js)? == 0
        && host.interfaces.is_empty()
    {
        return Ok(0);
    }
    if result.value != ReturnValue::HResult(0) {
        return Err(js(format!("Readback D3D11 device returned {result:?}")));
    }
    let level = u32::from_le_bytes(host.memory[8..12].try_into().unwrap());
    let d3d = host.pointer(24).map_err(js)?;
    host.memory[256..272].copy_from_slice(&Interface::DxgiDevice.iid());
    call!(d3d, 0, &[256, 32]);
    let dxgi = host.pointer(32).map_err(js)?;
    let create = host.export_frame(&[dxgi as u32, 0, 40, 0]);
    let result = process
        .invoke_export(&mut host, renderer, Export::D2D1CreateDevice, create)
        .await
        .map_err(js)?;
    if result.value != ReturnValue::HResult(0) {
        return Err(js(format!("Readback D2D device returned {result:?}")));
    }
    let device = host.pointer(40).map_err(js)?;
    call!(device, 4, &[0, 48]);
    let ctx = host.pointer(48).map_err(js)?;
    for (flags, out) in [(1, 56), (6, 64)] {
        host.words(320, &[28, 1, 0, 0, flags, 0, 0, 0]);
        call!(ctx, 57, &[3 | 2u64 << 32, 0, 0, 320, out]);
    }
    let target = host.pointer(56).map_err(js)?;
    let staging = host.pointer(64).map_err(js)?;
    // Both native bitmap allocations must survive a DXGI round trip. A
    // second view sees the same writes and reuses the same mapped revision.
    let mut views = [0; 2];
    for (bitmap, view) in [target, staging].into_iter().zip(&mut views) {
        call!(bitmap, 13, &[112]);
        let surface = host.pointer(112).map_err(js)?;
        call!(ctx, 62, &[surface, 0, 120]);
        *view = host.pointer(120).map_err(js)?;
        if call!(*view, 12, &[]) != call!(bitmap, 12, &[]) {
            return Err(js("DXGI bitmap options changed on import"));
        }
        call!(surface, 2, &[]);
    }
    let [target_view, staging_view] = views;
    call!(ctx, 74, &[target]);
    for color in [[255u8, 0, 0, 255], [0, 0, 255, 255]] {
        let reads = renderer.statistics().readbacks;
        host.words(360, &color.map(|v| (f32::from(v) / 255.).to_bits()));
        call!(ctx, 48, &[]);
        call!(ctx, 47, &[360]);
        call!(staging, 9, &[0, ctx, 0]);
        call!(ctx, 49, &[0, 0]);
        for staging in [staging, staging_view] {
            call!(staging, 14, &[1, 72]);
            let address = host.pointer(80).map_err(js)?;
            let span = host.span(address, 24).map_err(js)?;
            if host.memory[72..76] != 12u32.to_le_bytes()
                || host.memory[span] != color.repeat(6)
                || renderer.statistics().readbacks != reads + 1
            {
                return Err(js(format!(
                    "Guest bitmap map expected six {color:?} pixels and one transfer"
                )));
            }
            call!(staging, 15, &[]);
        }
    }
    // Pixel centers are at the first stop, midpoint and last stop. The
    // transparent blue endpoint contributes only under straight interpolation.
    host.words(
        400,
        &[0f32, 0.5, 0., 0., 1., 1., 0., 0., 1., 0.].map(f32::to_bits),
    );
    host.words(448, &[0.5f32, 0., 2.5, 0.].map(f32::to_bits));
    for (pre, post, precision, start, straight, premultiplied) in [
        (2, 1, 4, 188u8, [68u8, 0, 94, 128], [94u8, 0, 0, 128]),
        (1, 2, 4, 55, [6, 0, 27, 128], [27, 0, 0, 128]),
        (1, 1, 1, 128, [32, 0, 64, 128], [64, 0, 0, 128]),
    ] {
        call!(ctx, 48, &[]);
        call!(ctx, 47, &[0]);
        for mode in [0u64, 1] {
            call!(ctx, 64, &[400, 2, pre, post, precision, 0, mode, 96]);
            let stops = host.pointer(96).map_err(js)?;
            call!(ctx, 10, &[448, 0, stops, 104]);
            let brush = host.pointer(104).map_err(js)?;
            let y = mode as f32;
            host.words(464, &[0., y, 3., y + 1.].map(f32::to_bits));
            call!(ctx, 17, &[464, brush]);
            call!(brush, 2, &[]);
            call!(stops, 2, &[]);
        }
        call!(ctx, 49, &[0, 0]);
        call!(staging, 8, &[0, target_view, 0]);
        call!(staging, 14, &[1, 72]);
        let address = host.pointer(80).map_err(js)?;
        let span = host.span(address, 24).map_err(js)?;
        let first = [start, 0, 0, 255];
        let expected = [first, straight, [0; 4], first, premultiplied, [0; 4]];
        for (pixel, (rgba, color)) in host.memory[span].chunks_exact(4).zip(expected).enumerate() {
            if rgba.iter().zip(color).any(|(a, b)| a.abs_diff(b) > 1) {
                return Err(js(format!(
                    "Gradient {pre} to {post} precision {precision} pixel {pixel} expected {color:?}, got {rgba:?}"
                )));
            }
        }
        call!(staging, 15, &[]);
    }
    process.retire(&mut host);
    Ok(level)
}
