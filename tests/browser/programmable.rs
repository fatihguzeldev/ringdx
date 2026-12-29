#[wasm_bindgen]
impl Probe {
    pub async fn verify_programmable(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            graphics::{
                AddressMode,
                programmable::{
                    Assembly, Backend, BufferData, Draw, Elements, IndexWidth, Samples, Stream,
                },
            },
            shaders::{
                PipelineShader, ShaderModule, ShaderUniforms, ShaderVersionPolicy::D3d9,
                VertexLayout,
            },
        };
        use std::rc::Rc;
        let color = || Image::new(4, 4, PixelFormat::Argb8888).map_err(js);
        let target = color()?;
        let colors = [Some(target.clone())];
        let make_shader = |words: &[u32], fvf| {
            let bytes = words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>();
            let ps = ShaderModule::parse(D3d9, &bytes).map_err(js)?;
            let layout = VertexLayout::from_fvf(D3d9, fvf).map_err(js)?;
            Ok::<_, JsValue>(Rc::new(
                PipelineShader::assemble(None, Some(&ps), &layout).map_err(js)?,
            ))
        };
        let vertices = |uv: [f32; 3]| {
            let data = [[-2., -2.], [12., -2.], [-2., 12.]]
                .into_iter()
                .flat_map(|[x, y]| [x, y, 0.5, 1., uv[0], uv[1], uv[2]])
                .flat_map(|n| n.to_le_bytes())
                .collect::<Vec<_>>();
            Stream {
                slot: 0,
                data: BufferData::Host(Rc::from(data)),
                byte_offset: 0,
                stride: 28,
                per_instance: false,
            }
        };
        let indices = Elements {
            data: BufferData::Host(Rc::from([99, 0, 0, 0, 1, 0, 2, 0])),
            byte_offset: 2,
            format: IndexWidth::U16,
        };
        let mut shader = make_shader(
            &[0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff],
            0x10104,
        )?;
        let mut streams = [vertices([0., 0., 0.])];
        let vs = Rc::new(ShaderUniforms::default());
        let mut ps = ShaderUniforms::default();
        ps.float[0] = [1., 0., 0., 1.];
        let red = Rc::new(ps);
        ps.float[0] = [0., 0., 1., 1.];
        let blue = Rc::new(ps);
        let before = self.renderer.statistics();
        for (constants, rect) in [
            (&red, None),
            (
                &blue,
                Some(Rect {
                    left: 1,
                    top: 1,
                    right: 3,
                    bottom: 3,
                }),
            ),
        ] {
            Backend::draw(
                &mut self.renderer,
                &Draw {
                    colors: &colors,
                    depth: None,
                    shader: &shader,
                    fixed: None,
                    registers: [&vs, constants],
                    streams: &streams,
                    indices: Some(&indices),
                    primitive: Assembly::Triangles,
                    range: 0..3,
                    base_vertex: 0,
                    instances: 1,
                    textures: &[],
                    raster: Default::default(),
                    viewport: None,
                    points: None,
                    scissor: rect,
                    stencil_reference: 0,
                    blend_constant: None,
                },
            )
            .map_err(js)?;
        }
        self.renderer.readback(&target).await.map_err(js)?;
        let after = self.renderer.statistics();
        if after.render_passes - before.render_passes != 1 || after.draws - before.draws != 2 {
            return Err(js("programmable draw submission boundaries"));
        }
        let pixels = target.try_read(|b| b.to_vec()).map_err(js)?;
        for y in 0..4 {
            for x in 0..4 {
                let expected = if (1..3).contains(&x) && (1..3).contains(&y) {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                if pixels[4 * (4 * y + x)..4 * (4 * y + x + 1)] != expected {
                    return Err(js(("shader constants or scissor", x, y, &pixels)));
                }
            }
        }
        // ps_2_0 dcl t0; dcl_{2d,cube,volume} s0; texld oC0,t0,s0.
        for (kind, layers, uv, expected_layer, gpu_write) in [
            (2u32, 1, [0.5, 0.5, 0.], 0, false),
            (3, 6, [0., 0., 1.], 4, false),
            (4, 2, [0.5, 0.5, 0.75], 1, false),
            (4, 2, [0.5, 0.5, 0.75], 1, true),
        ] {
            shader = make_shader(
                &[
                    0xffff0200,
                    0x0200001f,
                    0x80000000,
                    0xb00f0000,
                    0x0200001f,
                    0x80000000 | (kind << 27),
                    0xa00f0800,
                    0x03000042,
                    0x800f0000,
                    0xb0e40000,
                    0xa0e40800,
                    0x02000001,
                    0x800f0800,
                    0x80e40000,
                    0xffff,
                ],
                0x10104,
            )?;
            streams[0] = vertices(uv);
            let samples = (0..layers)
                .map(|i| {
                    let plane = Image::new(1, 1, PixelFormat::Argb8888).map_err(js)?;
                    plane
                        .try_write(|b| b.copy_from_slice(&[10 + i as u8, 20 + i as u8, 31, 255]))
                        .map_err(js)?;
                    Ok::<_, JsValue>(plane)
                })
                .collect::<Result<Vec<_>, _>>()?;
            if gpu_write {
                // Leave the second slice on the GPU while the first is still CPU-authored.
                self.renderer
                    .clear(Clear {
                        target: &samples[1],
                        depth: None,
                        rects: &[],
                        color: Some([0., 1., 0., 1.]),
                        z: None,
                        stencil: None,
                    })
                    .map_err(js)?;
            }
            let textures = [Samples {
                images: samples,
                layers,
                sampler: Default::default(),
                address_w: AddressMode::Clamp,
                mipmapped: false,
                options: Default::default(),
                srgb: false,
            }];
            let draw = Draw {
                colors: &colors,
                depth: None,
                shader: &shader,
                fixed: None,
                registers: [&vs, &red],
                streams: &streams,
                indices: None,
                primitive: Assembly::Triangles,
                range: 0..3,
                base_vertex: 0,
                instances: 1,
                textures: &textures,
                raster: Default::default(),
                viewport: None,
                points: None,
                scissor: None,
                stencil_reference: 0,
                blend_constant: None,
            };
            Backend::draw(&mut self.renderer, &draw).map_err(js)?;
            if kind == 2 {
                let mut invalid = textures.clone();
                invalid[0].options.max_anisotropy = 0;
                for _ in 0..3 {
                    let mut bank = Rc::new(ShaderUniforms::default());
                    let rejected = Draw {
                        registers: [&bank, &bank],
                        textures: &invalid,
                        raster: draw.raster.clone(),
                        range: draw.range.clone(),
                        ..draw
                    };
                    let result = Backend::draw_transient(&mut self.renderer, &rejected);
                    if result != Err(ringdx::graphics::RenderError::InvalidCall)
                        || Rc::get_mut(&mut bank).is_none()
                    {
                        return Err(js("rejected draw retained its constant snapshot"));
                    }
                }
            }

            self.renderer.readback(&target).await.map_err(js)?;
            let actual = target
                .try_read(|b| <[u8; 4]>::try_from(&b[..4]).unwrap())
                .map_err(js)?;
            let expected = if gpu_write {
                [0, 255, 0, 255]
            } else {
                [10 + expected_layer, 20 + expected_layer, 31, 255]
            };
            if actual != expected {
                return Err(js(("sampled slice", kind, gpu_write, actual)));
            }
            if kind == 4 {
                let plane = &textures[0].images[0];
                if !self.renderer.image_resident(plane) {
                    return Err(js("sampled volume slice lost residency"));
                }
                self.renderer.evict(plane).map_err(js)?;
                if self.renderer.image_resident(plane) {
                    return Err(js("evicted volume slice still resident"));
                }
            }
        }
        // An indexed two-pixel point sprite covers four pixel centers, with a different texel at each.
        let atlas = Image::new(2, 2, PixelFormat::Argb8888).map_err(js)?;
        let pattern = [
            [1, 0, 0, 255],
            [2, 0, 0, 255],
            [3, 0, 0, 255],
            [4, 0, 0, 255],
        ];
        atlas
            .try_write(|b| b.copy_from_slice(pattern.as_flattened()))
            .map_err(js)?;
        let ps = ShaderModule::parse(
            D3d9,
            &[
                0xffff0200u32,
                0x0200001f,
                0x80000000,
                0xb00f0000,
                0x0200001f,
                0x90000000,
                0xa00f0800,
                0x03000042,
                0x800f0000,
                0xb0e40000,
                0xa0e40800,
                0x02000001,
                0x800f0800,
                0x80e40000,
                0xffff,
            ]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
        )
        .map_err(js)?;
        let shader = Rc::new(
            PipelineShader::assemble_with_points(
                None,
                Some(&ps),
                &VertexLayout::from_fvf(D3d9, 4).map_err(js)?,
                true,
            )
            .map_err(js)?,
        );
        let target = color()?;
        let data = [9.0f32, 9., 0., 1., 1.5, 1.5, 0., 1.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let stream = Stream {
            slot: 0,
            data: BufferData::Host(data.into()),
            stride: 16,
            byte_offset: 0,
            per_instance: false,
        };
        Backend::draw(
            &mut self.renderer,
            &Draw {
                colors: &[Some(target.clone())],
                depth: None,
                shader: &shader,
                fixed: None,
                registers: [&vs, &red],
                streams: &[stream],
                indices: Some(&Elements {
                    data: BufferData::Host(Rc::from([1, 0])),
                    byte_offset: 0,
                    format: IndexWidth::U16,
                }),
                primitive: Assembly::Points,
                range: 0..1,
                base_vertex: 0,
                instances: 1,
                textures: &[Samples {
                    images: vec![atlas],
                    layers: 1,
                    sampler: Default::default(),
                    address_w: AddressMode::Clamp,
                    mipmapped: false,
                    options: Default::default(),
                    srgb: false,
                }],
                raster: ringdx::graphics::programmable::Raster {
                    cull: ringdx::graphics::Cull::Clockwise,
                    ..Default::default()
                },
                viewport: None,
                points: Some(ringdx::graphics::programmable::PointSize {
                    size: 2.,
                    min: 1.,
                    max: 4.,
                }),
                scissor: None,
                stencil_reference: 0,
                blend_constant: None,
            },
        )
        .map_err(js)?;
        self.renderer.readback(&target).await.map_err(js)?;
        let pixels = target.try_read(|b| b.to_vec()).map_err(js)?;
        for y in 0..4 {
            for x in 0..4 {
                let expected = if (1..3).contains(&x) && (1..3).contains(&y) {
                    pattern[(y - 1) * 2 + x - 1]
                } else {
                    [0; 4]
                };
                if pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4] != expected {
                    return Err(js(("point sprite", x, y, &pixels)));
                }
            }
        }
        // Three overlapping draws separate alpha-less color, MRT output, shader depth and discard.
        let rgb = Image::new(4, 4, PixelFormat::Xrgb8888).map_err(js)?;
        let rgba = color()?;
        let z = Image::new(6, 5, PixelFormat::Z16).map_err(js)?;
        self.renderer
            .clear(Clear {
                target: &rgb,
                depth: Some(&z),
                rects: &[],
                color: Some([0.; 4]),
                z: Some(1.),
                stencil: None,
            })
            .map_err(js)?;
        let mrt = make_shader(
            &[
                0xffff0300, 0x02000001, 0x800f0000, 0xa0e40002, 0x01000041, 0x800f0000, 0x02000001,
                0x800f0800, 0xa0e40000, 0x02000001, 0x800f0802, 0xa0e40001, 0x02000001, 0x90010800,
                0xa0e40003, 0xffff,
            ],
            0x10104,
        )?;
        let triangle = [vertices([0., 0., 0.])];
        let colors = [Some(rgb.clone()), None, Some(rgba.clone())];
        for (red, green, kill, depth) in
            [(1., 1., 1., 0.5), (0., 0., 1., 0.75), (0., 0., -1., 0.125)]
        {
            let mut u = ShaderUniforms::default();
            u.float[0] = [red, 0., 0., 0.];
            u.float[1] = [0., green, 0., 0.];
            u.float[2] = [kill; 4];
            u.float[3] = [depth; 4];
            Backend::draw(
                &mut self.renderer,
                &Draw {
                    colors: &colors,
                    depth: Some(&z),
                    shader: &mrt,
                    registers: [&vs, &Rc::new(u)],
                    fixed: None,
                    streams: &triangle,
                    indices: None,
                    primitive: Assembly::Triangles,
                    range: 0..3,
                    base_vertex: 0,
                    instances: 1,
                    textures: &[],
                    raster: ringdx::graphics::programmable::Raster {
                        depth_test: ringdx::graphics::Compare::Less,
                        depth_write: true,
                        ..Default::default()
                    },
                    viewport: None,
                    points: None,
                    scissor: None,
                    stencil_reference: 0,
                    blend_constant: None,
                },
            )
            .map_err(js)?;
        }
        let sampled = color()?;
        let read_x = make_shader(
            &[
                0xffff0200, 0x0200001f, 0x80000000, 0xb00f0000, 0x0200001f, 0x90000000, 0xa00f0800,
                0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40800, 0x02000001, 0x800f0800, 0x80e40000,
                0xffff,
            ],
            0x10104,
        )?;
        Backend::draw(
            &mut self.renderer,
            &Draw {
                colors: &[Some(sampled.clone())],
                depth: None,
                shader: &read_x,
                registers: [&vs, &red],
                fixed: None,
                streams: &triangle,
                indices: None,
                primitive: Assembly::Triangles,
                range: 0..3,
                base_vertex: 0,
                instances: 1,
                textures: &[Samples {
                    images: vec![rgb.clone()],
                    layers: 1,
                    sampler: Default::default(),
                    address_w: AddressMode::Clamp,
                    mipmapped: false,
                    options: Default::default(),
                    srgb: false,
                }],
                raster: Default::default(),
                viewport: None,
                points: None,
                scissor: None,
                stencil_reference: 0,
                blend_constant: None,
            },
        )
        .map_err(js)?;
        for (image, expected) in [
            (&sampled, [0, 0, 255, 255]),
            (&rgb, [0, 0, 255, 0]),
            (&rgba, [0, 255, 0, 0]),
        ] {
            self.renderer.readback(image).await.map_err(js)?;
            if !image
                .try_read(|b| b.chunks_exact(4).all(|p| p == expected))
                .map_err(js)?
            {
                return Err(js((
                    "multiple render targets, depth or discard",
                    expected,
                    image.try_read(|b| b[..4].to_vec()).map_err(js)?,
                )));
            }
        }
        self.renderer.readback(&z).await.map_err(js)?;
        let ok = z
            .try_read(|b| {
                b.chunks_exact(z.pitch() as usize)
                    .enumerate()
                    .all(|(y, row)| {
                        row.chunks_exact(2).enumerate().all(|(x, p)| {
                            let word = u16::from_le_bytes(p.try_into().unwrap());
                            if x < 4 && y < 4 {
                                word.abs_diff(32768) <= 1
                            } else {
                                word == 0
                            }
                        })
                    })
            })
            .map_err(js)?;
        if !ok {
            return Err(js(
                "clear or discarded fragment modified the wrong depth texels",
            ));
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_conditional_shader_outputs(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, Pool, PresentationParameters, Primitive, SurfaceKind, Version,
        };
        use ringdx::shaders::ShaderStage::{Pixel, Vertex};
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(1, 1, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let first = d.back_buffer(0).map_err(js)?;
        let second = d
            .create_surface(
                1,
                1,
                PixelFormat::Argb8888,
                SurfaceKind::RenderTarget,
                Pool::Default,
                false,
            )
            .map_err(js)?;
        let read = d
            .create_surface(
                1,
                1,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        d.set_render_target(1, Some(&second)).map_err(js)?;
        d.set_fvf(2).map_err(js)?;
        let vs = d
            .create_shader(
                Vertex,
                &shader_words(&[
                    0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, 0x0200001f, 0x80000000,
                    0xe00f0000, 0x02000001, 0xe00f0000, 0x90e40000, 0xffff,
                ]),
            )
            .map_err(js)?;
        let ps = d
            .create_shader(
                Pixel,
                &shader_words(&[
                    // Each branch calls the same routine, which swaps red and blue in r0.
                    0xffff0300, 0x01000028, 0xe0e40800, 0x02000001, 0x800f0000, 0xa0e40000,
                    0x01000019, 0xa0e41000, 0x02000001, 0x800f0800, 0x80e40000, 42, 0x02000001,
                    0x800f0000, 0xa0e40001, 0x01000019, 0xa0e41000, 0x02000001, 0x800f0801,
                    0x80e40000, 43, 28, 0x0100001e, 0xa0e41000, 0x02000001, 0x800f0000, 0x80c60000,
                    28, 0xffff,
                ]),
            )
            .map_err(js)?;
        d.set_shader(Vertex, Some(&vs)).map_err(js)?;
        d.set_shader(Pixel, Some(&ps)).map_err(js)?;
        d.set_float_constants(Pixel, 0, &[[0., 0., 1., 1.], [0., 1., 0., 1.]])
            .map_err(js)?;
        for (k, v) in [(7, 0), (14, 0), (22, 1)] {
            d.set_render_state(k, v).map_err(js)?;
        }
        d.clear(&mut self.renderer, &[], Some([0., 0., 1., 1.]), None, None)
            .map_err(js)?;
        let verts: Vec<u8> = [[-1., -3., 0.5], [-1., 3., 0.5], [3., 0., 0.5]]
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect();
        for b in [false, true] {
            d.set_bool_constants(Pixel, 0, &[b]).map_err(js)?;
            d.begin_scene().map_err(js)?;
            d.draw_primitive_up(&mut self.renderer, Primitive::Triangles, 1, &verts, 12)
                .map_err(js)?;
            d.end_scene().map_err(js)?;
            for (surface, expected) in [
                (
                    &first,
                    if b {
                        [0, 0, 255, 255]
                    } else {
                        [255, 0, 0, 255]
                    },
                ),
                (&second, [0, 255, 0, 255]),
            ] {
                d.get_render_target_data(&mut self.renderer, surface, &read)
                    .await
                    .map_err(js)?;
                if !read.image().try_read(|p| p[..4] == expected).map_err(js)? {
                    return Err(js(
                        "a conditional shader write changed the inactive render target",
                    ));
                }
            }
        }
        Ok(())
    }
}
