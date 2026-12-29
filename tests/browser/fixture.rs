#[cfg(target_arch = "wasm32")]
mod browser {
    use ringdx::{
        direct3d as d3d, directdraw as dd,
        graphics::{Clear, Image, PixelFormat, Rect, Renderer as _},
        webgpu::Renderer,
    };
    use wasm_bindgen::prelude::*;

    include!("bump_stages.rs");
    include!("checks.rs");
    include!("retained.rs");
    mod corpus {
        include!("../../benches/support/shader_corpus.rs");
    }
    #[wasm_bindgen]
    pub fn corpus_shader(variant: u16) -> Result<String, JsValue> {
        use ringdx::shaders::{
            PipelineShader, ShaderModule, ShaderVersionPolicy::D3d8, VertexLayout,
        };
        if variant >= 4096 {
            return Err(js("variant out of range"));
        }
        let function = ShaderModule::parse(D3d8, &corpus::pixel_function(variant)).map_err(js)?;
        let layout = VertexLayout::from_fvf(D3d8, 0x42).map_err(js)?;
        let program = PipelineShader::assemble(None, Some(&function), &layout).map_err(js)?;
        Ok(program.source().to_owned())
    }

    include!("programmable.rs");
    include!("timestamp_query.rs");
    include!("viewport_checks.rs");
    include!("texture_keys.rs");
    include!("shared_texture.rs");
    include!("programmed_raster.rs");
    include!("multisample.rs");
    include!("polygon_fill.rs");
    include!("vertex_blending.rs");
    include!("process_readback.rs");
    include!("draw_uploads.rs");
    include!("dxgi_d3d11.rs");
    include!("dxgi_history_workload.rs");
    include!("dxgi_capture.rs");
    include!("dxgi_media.rs");
    include!("modern_d3d11.rs");
    include!("d3d11_feature_level.rs");
    include!("browser_profiles.rs");
    include!("shared_fences.rs");
    include!("queue_present.rs");
    include!("d3d11_4.rs");
    include!("d3d11on12.rs");
    include!("d3d9on12.rs");
    include!("overlay.rs");
    include!("d2d_window.rs");
    include!("effects.rs");
    mod d3d12 {
        include!("d3d12.rs");
    }
    include!("d3d10.rs");
    include!("modern_video_textures.rs");
    include!("mips_d3d11.rs");
    include!("modern_casts.rs");
    include!("modern_texture_shapes.rs");
    include!("modern_resource_lod.rs");
    include!("tiled_texture_sampling.rs");
    include!("modern_outputs.rs");
    include!("sampled_atlas.rs");
    include!("modern_clip_distances.rs");
    include!("software_raster.rs");
    include!("software_msaa.rs");
    include!("tiled_attachments.rs");
    include!("modern_depth_views.rs");
    include!("modern_color_ms_arrays.rs");
    include!("modern_native_msaa_slabs.rs");
    include!("modern_sample_patterns.rs");
    include!("tessellation.rs");
    include!("modern_occlusion.rs");
    include!("modern_verification.rs");
    include!("modern_predication.rs");
    include!("modern_null_input.rs");
    include!("modern_vertex_bounds.rs");
    include!("modern_constants.rs");
    include!("modern_clear_present.rs");
    include!("modern_uniform_indexing.rs");
    include!("class_linkage.rs");
    include!("modern_streams.rs");
    include!("modern_compute.rs");
    include!("modern_extended_uavs.rs");
    include!("modern_wide_typed_uavs.rs");
    include!("modern_compute_coherence.rs");
    include!("modern_compute_srvs.rs");
    include!("tiled_buffer_reads.rs");
    include!("d3d11_mapped_texture.rs");
    include!("d3d11_2_workload.rs");
    include!("d3d11_3_workload.rs");
    include!("modern_pipeline_statistics.rs");
    include!("modern_primitive_id.rs");
    include!("modern_compute_textures.rs");
    include!("tiled_buffer_target.rs");
    include!("tiled_uav.rs");
    include!("modern_typed_uav.rs");
    include!("modern_pixel_uav.rs");
    include!("modern_preraster_texture_uav.rs");

    include!("modern_uav_counters.rs");
    include!("modern_indirect_draw.rs");
    include!("geometry_d3d11.rs");
    include!("geometry_stream_output.rs");
    include!("d3d10_draw_auto.rs");
    include!("present_workloads.rs");
    include!("cube_faces.rs");
    include!("texture_borders.rs");
    include!("execute_workload.rs");
    include!("workloads.rs");
    include!("programmed_workloads.rs");
    include!("dd_workloads.rs");

    fn js(e: impl std::fmt::Debug) -> JsValue {
        JsValue::from_str(&format!("{e:?}"))
    }

    async fn observe_query<T>(
        renderer: &mut Renderer,
        mut read: impl FnMut() -> Result<Option<T>, ringdx::direct3d11::Error>,
    ) -> Result<Option<T>, JsValue> {
        for _ in 0..32 {
            let result = read().map_err(js)?;
            if result.is_some() {
                return Ok(result);
            }
            renderer.wait().await.map_err(js)?;
        }
        read().map_err(js)
    }

    #[wasm_bindgen]
    pub struct Probe {
        renderer: Renderer,
        device: d3d::Device,
        target: dd::Surface,
        texture: Image,
        meshes: Vec<Vec<u8>>,
    }

    #[wasm_bindgen]
    pub async fn setup(canvas: web_sys::HtmlCanvasElement) -> Result<Probe, JsValue> {
        let renderer = Renderer::new(Some(canvas)).await.map_err(js)?;
        let dd = dd::DirectDraw::new(dd::Version::V7);
        dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
            .map_err(js)?;
        let target = dd
            .create_surface(dd::SurfaceDesc::render_target(
                64,
                64,
                PixelFormat::Argb8888,
            ))
            .map_err(js)?;
        let texture = dd
            .create_surface(dd::SurfaceDesc::texture(1, 1, PixelFormat::Argb8888))
            .map_err(js)?;
        let tex = texture.texture_image().map_err(js)?;
        tex.try_write(|b| b.fill(255)).map_err(js)?;
        let mut device = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
        device.set_render_state(22, 1).map_err(js)?;
        device.set_render_state(19, 5).map_err(js)?;
        device.set_render_state(20, 6).map_err(js)?;
        device.set_texture(0, Some(&texture)).map_err(js)?;
        let meshes = (0..100)
            .map(|i| {
                let x = (i % 10 * 6) as f32;
                let y = (i / 10 * 6) as f32;
                let mut bytes = Vec::new();
                for (sx, sy) in [(x, y), (x + 4., y), (x, y + 4.)] {
                    for word in [
                        sx.to_bits(),
                        sy.to_bits(),
                        0.5f32.to_bits(),
                        1f32.to_bits(),
                        0xffff00ff,
                        0,
                        0,
                    ] {
                        bytes.extend_from_slice(&word.to_le_bytes());
                    }
                }
                bytes
            })
            .collect();
        Ok(Probe {
            renderer,
            device,
            target,
            texture: tex,
            meshes,
        })
    }
    #[wasm_bindgen]
    impl Probe {
        pub async fn verify_d3d12(&mut self, phase: &js_sys::Function) -> Result<(), JsValue> {
            d3d12::run(&mut self.renderer, phase).await
        }

        pub fn modern_d3d11_limits(&self) -> Vec<u32> {
            use ringdx::graphics::Renderer as _;
            let limits = self.renderer.device_limits();
            vec![
                limits.texture_2d,
                limits.texture_3d,
                limits.texture_array_layers,
                self.renderer.modern_vertex_streams(),
                limits.render_targets,
                limits.buffer_bytes.min(u32::MAX as u64) as u32,
            ]
        }

        pub fn frame(&mut self, ordered: bool) -> Result<(), JsValue> {
            if ordered {
                self.texture.try_write(|b| b.fill(255)).map_err(js)?;
            }
            self.device.begin_scene().map_err(js)?;
            self.device
                .clear(&mut self.renderer, &[], Some(0xff000000), None, None)
                .map_err(js)?;
            for (i, mesh) in self.meshes.iter().enumerate() {
                if ordered && i == 50 {
                    self.texture
                        .try_write(|b| b.copy_from_slice(&[255, 255, 0, 255]))
                        .map_err(js)?;
                    self.device.set_render_state(27, 1).map_err(js)?;
                }
                self.device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x144,
                        mesh,
                        3,
                        None,
                    )
                    .map_err(js)?;
            }
            if ordered {
                self.device.set_render_state(27, 0).map_err(js)?;
            }
            self.device.end_scene().map_err(js)
        }
        pub fn submit(&mut self) -> Result<(), JsValue> {
            self.renderer.flush().map_err(js)
        }
        pub async fn wait(&mut self) -> Result<(), JsValue> {
            self.renderer.wait().await.map_err(js)
        }
        pub fn present(&mut self) -> Result<(), JsValue> {
            self.renderer
                .present(&self.target.render_image().map_err(js)?)
                .map_err(js)
        }
        pub async fn pixels(&mut self) -> Result<Vec<u8>, JsValue> {
            let img = self.target.render_image().map_err(js)?;
            self.renderer.readback(&img).await.map_err(js)?;
            self.target
                .read_image()
                .map_err(js)?
                .try_read(|b| b.to_owned())
                .map_err(js)
        }
        pub fn stats(&self) -> Vec<u64> {
            let s = self.renderer.statistics();
            vec![
                s.batches,
                s.render_passes,
                s.draws,
                s.texture_uploads,
                s.texture_bytes_uploaded,
                s.readbacks,
                s.geometry_bytes_uploaded,
            ]
        }
        pub async fn overlay_pixels(&mut self, native_key: bool) -> Result<Vec<u8>, JsValue> {
            let dd = dd::DirectDraw::new(dd::Version::V7);
            dd.set_cooperative_level(dd::CooperativeLevel::Normal { window: None })
                .map_err(js)?;
            let format = if native_key {
                PixelFormat::Xrgb8888
            } else {
                PixelFormat::Argb8888
            };
            let primary = dd
                .create_surface(dd::SurfaceDesc {
                    render_target: true,
                    ..dd::SurfaceDesc::primary(64, 64, format)
                })
                .map_err(js)?;
            let image = primary.render_image().map_err(js)?;
            let key = if native_key { 0x45000022 } else { 0xff000022 };
            image
                .try_write(|b| {
                    for (i, p) in b.chunks_exact_mut(4).enumerate() {
                        p.copy_from_slice(
                            &(if i % 64 < 40 { key } else { 0xff000066u32 }).to_le_bytes(),
                        );
                    }
                })
                .map_err(js)?;
            primary.set_color_key(false, Some((key, key))).map_err(js)?;
            let layer = dd
                .create_surface(dd::SurfaceDesc {
                    role: dd::Role::Overlay,
                    ..dd::SurfaceDesc::offscreen(2, 2, PixelFormat::Index8)
                })
                .map_err(js)?;
            let mut entries = [dd::PaletteEntry::default(); 256];
            entries[1].red = 255;
            entries[2].green = 255;
            entries[3].blue = 255;
            layer
                .set_palette(Some(dd::Palette::new(4, &entries).map_err(js)?))
                .map_err(js)?;
            layer
                .backing_image()
                .map_err(js)?
                .try_write(|b| {
                    b[0] = 1;
                    b[1] = 2;
                    b[4] = 3;
                    b[5] = 1;
                })
                .map_err(js)?;
            layer.set_color_key(true, Some((2, 2))).map_err(js)?;
            layer
                .update_overlay(
                    &primary,
                    dd::Rect::new(0, 0, 2, 2),
                    dd::Rect::new(-3, 4, 57, 59),
                    true,
                    true,
                )
                .map_err(js)?;
            let mut ramp = std::array::from_fn(|_| std::array::from_fn(|i| i as u16 * 257));
            ramp[0][255] = 0x9900;
            ramp[2][34] = 0x4400;
            primary.set_gamma(ramp).map_err(js)?;
            let mut controls = [0u8; 40];
            controls[..4].copy_from_slice(&40u32.to_le_bytes());
            controls[4..8].copy_from_slice(&8u32.to_le_bytes());
            controls[20..24].copy_from_slice(&6_000i32.to_le_bytes());
            primary.set_color_controls(&controls).map_err(js)?;
            let expected = primary.display_frame().map_err(js)?.rgba8().map_err(js)?;
            {
                self.renderer
                    .clear(Clear {
                        target: &image,
                        depth: None,
                        rects: &[Rect {
                            left: 0,
                            top: 0,
                            right: 1,
                            bottom: 1,
                        }],
                        color: Some([0., 0., 34. / 255., 1.]),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
            }
            let before = self.renderer.statistics().readbacks;
            primary.present(&mut self.renderer).await.map_err(js)?;
            if self.renderer.statistics().readbacks != before || image.cpu_is_current() {
                return Err(js("presentation forced GPU readback"));
            }
            Ok(expected)
        }
        pub async fn verify_native_copy(&mut self) -> Result<(), JsValue> {
            for (fmt, mask) in [
                (PixelFormat::Xrgb8888, 0xff000000u32),
                (PixelFormat::Rgb555, 0x8000),
            ] {
                let source = Image::new(5, 2, fmt).map_err(js)?;
                let dest = Image::new(5, 2, fmt).map_err(js)?;
                let bpp = fmt.bytes_per_pixel() as usize;
                let source_word = |i: u32| {
                    if bpp == 4 {
                        (i + 1) << 24 | 0x00112233
                    } else {
                        (i % 2) << 15 | 0x1234
                    }
                };
                let dest_word = if bpp == 4 { 0xff334455 } else { 0x8011u32 };
                for (img, input) in [(&source, true), (&dest, false)] {
                    img.try_write(|data| {
                        for (y, row) in data.chunks_exact_mut(img.pitch() as usize).enumerate() {
                            for (x, p) in row[..5 * bpp].chunks_exact_mut(bpp).enumerate() {
                                let n = if input {
                                    source_word((y * 5 + x) as u32)
                                } else {
                                    dest_word
                                };
                                p.copy_from_slice(&n.to_le_bytes()[..bpp]);
                            }
                        }
                    })
                    .map_err(js)?;
                }
                let red = if bpp == 4 { 0x00ff0000 } else { 0x7c00 };
                self.renderer
                    .clear(Clear {
                        target: &source,
                        depth: None,
                        rects: &[Rect {
                            left: 1,
                            top: 0,
                            right: 3,
                            bottom: 1,
                        }],
                        color: Some([1., 0., 0., 1.]),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
                self.renderer
                    .copy_rect(
                        &source,
                        Rect {
                            left: 0,
                            top: 0,
                            right: 4,
                            bottom: 2,
                        },
                        &dest,
                        1,
                        0,
                    )
                    .map_err(js)?;
                self.renderer
                    .copy_rect(
                        &dest,
                        Rect {
                            left: 1,
                            top: 0,
                            right: 4,
                            bottom: 1,
                        },
                        &dest,
                        2,
                        0,
                    )
                    .map_err(js)?;
                self.renderer.readback(&dest).await.map_err(js)?;
                let words = dest
                    .try_read(|b| {
                        b.chunks_exact(dest.pitch() as usize)
                            .flat_map(|r| r[..5 * bpp].chunks_exact(bpp))
                            .map(|p| {
                                let mut n = [0u8; 4];
                                n[..bpp].copy_from_slice(p);
                                u32::from_le_bytes(n)
                            })
                            .collect::<Vec<_>>()
                    })
                    .map_err(js)?;
                let src = |i: u32| {
                    if i == 1 || i == 2 {
                        (source_word(i) & mask) | red
                    } else {
                        source_word(i)
                    }
                };
                let wanted = [
                    dest_word,
                    src(0),
                    src(0),
                    src(1),
                    src(2),
                    dest_word,
                    src(5),
                    src(6),
                    src(7),
                    src(8),
                ];
                if words != wanted {
                    return Err(js(format!(
                        "{fmt:?} native tagged copy {words:x?} vs {wanted:x?}"
                    )));
                }
            }
            Ok(())
        }
        pub async fn verify_pitch(&mut self) -> Result<(), JsValue> {
            for format in [PixelFormat::Argb8888, PixelFormat::Bgr24, PixelFormat::Z16] {
                let bpp = format.bytes_per_pixel() as usize;
                let pitch = (2 * bpp + 1) as u32;
                let img = Image::with_pitch(2, 2, format, pitch).map_err(js)?;
                img.try_write(|b| b.fill(0x79)).map_err(js)?;
                let color = Image::new(2, 2, PixelFormat::Argb8888).map_err(js)?;
                let depth = format == PixelFormat::Z16;
                self.renderer
                    .clear(Clear {
                        target: if depth { &color } else { &img },
                        depth: depth.then_some(&img),
                        rects: &[Rect {
                            left: 1,
                            right: 2,
                            top: 0,
                            bottom: 1,
                        }],
                        color: (!depth).then_some([1., 1., 1., 1.]),
                        z: depth.then_some(1.),
                        stencil: None,
                    })
                    .map_err(js)?;
                self.renderer.readback(&img).await.map_err(js)?;
                let bytes = img.try_read(|b| b.to_owned()).map_err(js)?;
                for (i, n) in bytes.iter().enumerate() {
                    let want = if (bpp..2 * bpp).contains(&i) {
                        255
                    } else {
                        0x79
                    };
                    if *n != want {
                        return Err(js(format!(
                            "pitched {format:?} native byte {i}: {n} vs {want}"
                        )));
                    }
                }
            }
            Ok(())
        }
        pub async fn verify_cull(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let target = dd
                .create_surface(dd::SurfaceDesc::render_target(6, 6, PixelFormat::Argb8888))
                .map_err(js)?;
            let mut device = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
            let mut verts = Vec::new();
            for (x, y) in [(0f32, 0f32), (5., 0.), (0., 5.)] {
                for n in [x, y, 0.5, 1.] {
                    verts.extend(n.to_le_bytes());
                }
                verts.extend(u32::MAX.to_le_bytes());
            }
            for (mode, expected) in [(2, 0), (3, 255)] {
                device.set_render_state(22, mode).map_err(js)?;
                device.begin_scene().map_err(js)?;
                device
                    .clear(&mut self.renderer, &[], Some(0xff000000), None, None)
                    .map_err(js)?;
                device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x44,
                        &verts,
                        3,
                        None,
                    )
                    .map_err(js)?;
                device.end_scene().map_err(js)?;
                let img = target.render_image().map_err(js)?;
                self.renderer.readback(&img).await.map_err(js)?;
                let actual = img.try_read(|b| b[28]).map_err(js)?;
                if actual != expected {
                    return Err(js(format!("cull mode {mode}: {actual} vs {expected}")));
                }
            }
            Ok(())
        }
        pub async fn verify_stencil(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let target = dd
                .create_surface(dd::SurfaceDesc::render_target(6, 6, PixelFormat::Argb8888))
                .map_err(js)?;
            let depth = dd
                .create_surface(dd::SurfaceDesc::depth(6, 6, PixelFormat::Z24S8))
                .map_err(js)?;
            target.attach_depth(&depth).map_err(js)?;
            let mut device = d3d::Device::new(d3d::Version::V7, target.clone()).map_err(js)?;
            for (key, value) in [(22, 1), (52, 1), (55, 3), (56, 8), (57, 0x2a)] {
                device.set_render_state(key, value).map_err(js)?;
            }
            device.begin_scene().map_err(js)?;
            device
                .clear(
                    &mut self.renderer,
                    &[],
                    Some(0xff000000),
                    Some(1.0),
                    Some(0),
                )
                .map_err(js)?;
            for (i, color) in [0xffff0000u32, 0xff00ff00, 0xff0000ff]
                .into_iter()
                .enumerate()
            {
                if i == 1 {
                    device.set_render_state(55, 1).map_err(js)?;
                    device.set_render_state(56, 3).map_err(js)?;
                }
                if i == 2 {
                    device.set_render_state(57, 0).map_err(js)?;
                }
                let mut mesh = Vec::new();
                for (x, y) in [(0f32, 0f32), (5., 0.), (0., 5.)] {
                    for n in [x, y, 0.5, 1.] {
                        mesh.extend(n.to_le_bytes());
                    }
                    mesh.extend(color.to_le_bytes());
                }
                device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x44,
                        &mesh,
                        3,
                        None,
                    )
                    .map_err(js)?;
            }
            device.end_scene().map_err(js)?;
            let color = target.render_image().map_err(js)?;
            self.renderer.readback(&color).await.map_err(js)?;
            let pixel = color.try_read(|b| b[28..32].to_owned()).map_err(js)?;
            let z = target.depth_image().map_err(js)?.unwrap();
            self.renderer.readback(&z).await.map_err(js)?;
            let s = z.try_read(|b| b[28]).map_err(js)?;
            if pixel != [0, 255, 0, 255] || s != 0x2a {
                return Err(js(format!("stencil result {s:x} with color {pixel:?}")));
            }
            Ok(())
        }
        pub async fn verify_stages(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let surface = dd
                .create_surface(dd::SurfaceDesc::render_target(18, 6, PixelFormat::Argb8888))
                .map_err(js)?;
            let mut device = d3d::Device::new(d3d::Version::V7, surface.clone()).map_err(js)?;
            let mut images = Vec::new();
            for stage in 0..2 {
                let tex = dd
                    .create_surface(dd::SurfaceDesc::texture(2, 1, PixelFormat::Argb8888))
                    .map_err(js)?;
                images.push(tex.texture_image().map_err(js)?);
                device.set_texture(stage, Some(&tex)).map_err(js)?;
            }
            device.set_render_state(22, 1).map_err(js)?;
            for (stage, key, value) in [
                (0, 1, 2),
                (0, 13, 3),
                (1, 1, 7),
                (1, 4, 2),
                (1, 16, 2),
                (1, 17, 2),
            ] {
                device.set_stage_state(stage, key, value).map_err(js)?;
            }
            images[0]
                .try_write(|b| b.copy_from_slice(&[0, 0, 255, 255, 0, 255, 0, 255]))
                .map_err(js)?;
            images[1]
                .try_write(|b| b.copy_from_slice(&[255, 0, 0, 255, 0, 0, 0, 255]))
                .map_err(js)?;
            device.begin_scene().map_err(js)?;
            for i in 0..3 {
                if i == 1 {
                    images[0]
                        .try_write(|b| b[4..8].copy_from_slice(&[0, 0, 255, 255]))
                        .map_err(js)?;
                }
                if i == 2 {
                    images[1].try_write(|b| b[0] = 0).map_err(js)?;
                }
                let x = (i * 6) as f32;
                let mut bytes = Vec::new();
                for (sx, sy) in [(x, 0f32), (x + 5., 0.), (x, 5.)] {
                    for n in [sx, sy, 0.5, 1.] {
                        bytes.extend(n.to_le_bytes());
                    }
                    bytes.extend(u32::MAX.to_le_bytes());
                    for n in [1.25f32, 0.5, 0.5, 0.5] {
                        bytes.extend(n.to_le_bytes());
                    }
                }
                device
                    .draw_primitive(
                        &mut self.renderer,
                        d3d::Primitive::Triangles,
                        0x244,
                        &bytes,
                        3,
                        None,
                    )
                    .map_err(js)?;
            }
            device.end_scene().map_err(js)?;
            let img = surface.render_image().map_err(js)?;
            self.renderer.readback(&img).await.map_err(js)?;
            let row = img
                .try_read(|b| b[img.pitch() as usize..2 * img.pitch() as usize].to_owned())
                .map_err(js)?;
            for (i, expected) in [[128u8, 255, 0, 255], [128, 0, 255, 255], [0, 0, 255, 255]]
                .into_iter()
                .enumerate()
            {
                let start = (6 * i + 1) * 4;
                let pixel = &row[start..start + 4];
                if pixel.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                    return Err(js(format!(
                        "texture stage sample {i}: {pixel:?} vs {expected:?}"
                    )));
                }
            }
            self.verify_premodulate().await
        }
        pub async fn verify_packed(&mut self) -> Result<(), JsValue> {
            use ringdx::graphics::{Draw, DrawVertex};
            for (fmt, green) in [(PixelFormat::Rgb555, 5), (PixelFormat::Rgb565, 6)] {
                let img = Image::new(4, 2, fmt).map_err(js)?;
                self.renderer
                    .clear(Clear {
                        target: &img,
                        depth: None,
                        rects: &[],
                        color: Some([1., 0., 0., 1.]),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
                let vertices = [[-1., 1.], [1., 1.], [-1., -1.]].map(|[x, y]| DrawVertex {
                    clip_position: [x, y, 0., 1.],
                    color: [0., 0.33, 1., 1.],
                    texcoord: [0.; 2],
                    specular_fog: [0., 0., 0., 1.],
                    ..Default::default()
                });
                self.renderer
                    .draw(Draw {
                        target: &img,
                        depth: None,
                        stages: Default::default(),
                        stencil_reference: 0,
                        texture_factor: u32::MAX,
                        fog_color: 0,
                        vertices: &vertices,
                        indices: &[],
                        state: Default::default(),
                    })
                    .map_err(js)?;
                self.renderer.readback(&img).await.map_err(js)?;
                let expected: u16 = (if green == 5 { 10 } else { 21 }) << 5 | 31;
                let values = img
                    .try_read(|b| {
                        b.chunks_exact(2)
                            .map(|p| u16::from_le_bytes([p[0], p[1]]))
                            .collect::<Vec<_>>()
                    })
                    .map_err(js)?;
                if values[0] != expected || values[7] != (31 << (5 + green)) {
                    return Err(js(format!("{fmt:?} pixels {values:x?}")));
                }
                self.renderer
                    .clear(Clear {
                        target: &img,
                        depth: None,
                        rects: &[],
                        color: Some([0., 0., 0., 1.]),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
                let vertices = vertices.map(|v| DrawVertex {
                    color: [1., 0., 0., 5. / 255.],
                    ..v
                });
                self.renderer
                    .draw(Draw {
                        target: &img,
                        depth: None,
                        stages: Default::default(),
                        texture_factor: u32::MAX,
                        fog_color: 0,
                        stencil_reference: 0,
                        vertices: &vertices,
                        indices: &[0, 1, 2, 0, 1, 2],
                        state: ringdx::graphics::DrawState {
                            blend: Some((
                                ringdx::graphics::BlendFactor::SrcAlpha,
                                ringdx::graphics::BlendFactor::InvSrcAlpha,
                            )),
                            ..Default::default()
                        },
                    })
                    .map_err(js)?;
                self.renderer.readback(&img).await.map_err(js)?;
                let word = img
                    .try_read(|b| u16::from_le_bytes([b[0], b[1]]))
                    .map_err(js)?;
                if word != 2 << (5 + green) {
                    return Err(js(format!(
                        "overlapping {fmt:?} packed blends yielded {word:x}"
                    )));
                }
            }
            Ok(())
        }
        pub async fn verify_depth(&mut self) -> Result<(), JsValue> {
            let target = Image::new(4, 2, PixelFormat::Argb8888).map_err(js)?;
            for format in [PixelFormat::Z16, PixelFormat::Z24S8] {
                let z = Image::new(4, 2, format).map_err(js)?;
                let word = format.bytes_per_pixel() as usize;
                z.try_write(|bytes| {
                    for (i, p) in bytes.chunks_exact_mut(word).enumerate() {
                        let value = if word == 2 {
                            12345u32 + i as u32
                        } else {
                            0x33445501 + i as u32 * 0x101
                        };
                        p.copy_from_slice(&value.to_le_bytes()[..word]);
                    }
                })
                .map_err(js)?;
                let expected = z.try_read(|b| b.to_owned()).map_err(js)?;
                self.renderer
                    .clear(Clear {
                        target: &target,
                        depth: Some(&z),
                        rects: &[Rect {
                            left: 1,
                            top: 0,
                            right: 3,
                            bottom: 1,
                        }],
                        color: None,
                        z: Some(1.),
                        stencil: (word == 4).then_some(0xcf),
                    })
                    .map_err(js)?;
                self.renderer.readback(&z).await.map_err(js)?;
                let result = z.try_read(|b| b.to_owned()).map_err(js)?;
                for (i, (a, b)) in result
                    .chunks_exact(word)
                    .zip(expected.chunks_exact(word))
                    .enumerate()
                {
                    let changed = if word == 2 {
                        &[255, 255][..]
                    } else {
                        &[0xcf, 255, 255, 255][..]
                    };
                    let want = if (1..3).contains(&i) { changed } else { b };
                    if a != want {
                        return Err(js(format!(
                            "{format:?} pixel {i}: {a:?}, expected {want:?}"
                        )));
                    }
                }
            }
            Ok(())
        }
        pub async fn verify_copy(&mut self) -> Result<(), JsValue> {
            let dd = self.target.creator();
            let dest = dd
                .create_surface(dd::SurfaceDesc::render_target(
                    64,
                    64,
                    PixelFormat::Argb8888,
                ))
                .map_err(js)?;
            let rect = dd::Rect::new(0, 0, 6, 6);
            dest.blt_with_renderer(
                &mut self.renderer,
                Some(dd::Rect::new(6, 6, 12, 12)),
                Some(&self.target),
                Some(rect),
                dd::Blit::default(),
            )
            .map_err(js)?;
            if dest.read_image().is_ok() {
                return Err(js("stale CPU copy was visible"));
            }
            let img = dest.render_image().map_err(js)?;
            self.renderer.readback(&img).await.map_err(js)?;
            let value = img
                .try_read(|b| {
                    let p = 7 * 256 + 7 * 4;
                    b[p..p + 4].to_owned()
                })
                .map_err(js)?;
            if value != [255, 0, 255, 255] {
                return Err(js(format!("GPU copy returned {value:?}")));
            }
            Ok(())
        }
    }
}
