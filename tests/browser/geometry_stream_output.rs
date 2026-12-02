#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_stream_output(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                RasterizerDesc, STREAM_OUTPUT_APPEND, StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull, SignedRect,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };

        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(234)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader())
            .map_err(js)?;
        let geometry = device
            .create_geometry_shader_with_stream_output(
                &modern_shader_bytes::geometry_point_to_quad_shader(4),
                &[
                    StreamOutputElement {
                        semantic: Some("COLOR"),
                        semantic_index: 0,
                        first_component: 0,
                        components: 1,
                        output_slot: 0,
                    },
                    StreamOutputElement {
                        semantic: None,
                        semantic_index: 0,
                        first_component: 0,
                        components: 1,
                        output_slot: 0,
                    },
                    StreamOutputElement {
                        semantic: Some("SV_Position"),
                        semantic_index: 0,
                        first_component: 0,
                        components: 2,
                        output_slot: 1,
                    },
                ],
                &[8, 8],
                true,
            )
            .map_err(js)?;
        let element = |semantic, offset, format| InputElement {
            semantic,
            semantic_index: 0,
            slot: 0,
            offset,
            format,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(
                &[
                    element("POSITION", 0, VertexFormat::Float3),
                    element("COLOR", 12, VertexFormat::Float4),
                ],
                &vertex,
            )
            .map_err(js)?;
        let points = [
            [-0.5f32, 0., 0.5, 1., 0., 0., 1.],
            [0.5, 0., 0.5, 0., 1., 0., 1.],
        ];
        let source = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&points) as u32,
                    usage: BufferUsage::Immutable,
                    bind: BufferBind::VERTEX,
                },
                Some(bytemuck::bytes_of(&points)),
            )
            .map_err(js)?;
        let marker = 0x8a99_cff1u32;
        let make = |vertices: usize| {
            let initial = vec![marker; vertices * 2];
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: (vertices * 8) as u32,
                        usage: BufferUsage::Default,
                        bind: BufferBind::STREAM_OUTPUT | BufferBind::VERTEX,
                    },
                    Some(bytemuck::cast_slice(&initial)),
                )
                .map_err(js)
        };
        let colors = make(15)?;
        let positions = make(10)?;
        let targets = |offset| {
            [
                Some(StreamOutputTarget {
                    buffer: &colors,
                    offset,
                }),
                Some(StreamOutputTarget {
                    buffer: &positions,
                    offset,
                }),
            ]
        };

        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&source), 28, 0)
            .map_err(js)?;
        context
            .set_vertex_buffer(1, Some(&colors), 8, 0)
            .map_err(js)?;
        context
            .set_stream_output_targets(&[targets(8)[0], None])
            .map_err(js)?;
        if context.vertex_buffer(1).is_some()
            || !context.stream_output_targets()[0]
                .as_ref()
                .is_some_and(|buffer| buffer.same_object(&colors))
        {
            return Err(js(
                "stream output did not remove the overlapping IA binding",
            ));
        }
        context
            .set_vertex_buffer(1, Some(&colors), 8, 0)
            .map_err(js)?;
        if context.vertex_buffer(1).is_some() {
            return Err(js("input binding displaced a stream output target"));
        }
        let color = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 8,
                    height: 8,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::RENDER_TARGET,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let surface = device.create_render_target_view(&color).map_err(js)?;
        context.set_render_target(Some(&surface)).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 8.,
                height: 8.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        let raster = device
            .create_rasterizer_state(RasterizerDesc {
                scissor_enable: true,
                ..RasterizerDesc::default()
            })
            .map_err(js)?;
        context.set_rasterizer_state(Some(&raster)).map_err(js)?;
        context
            .set_scissor_rect(Some(SignedRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            }))
            .map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.draw(renderer, 1, 0).map_err(js)?;
        context
            .set_stream_output_targets(&[targets(STREAM_OUTPUT_APPEND)[0], targets(8)[1]])
            .map_err(js)?;
        context.draw(renderer, 1, 0).map_err(js)?;
        context.set_stream_output_targets(&[]).map_err(js)?;

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
        deferred.set_geometry_shader(Some(&geometry)).map_err(js)?;
        deferred.set_input_layout(Some(&layout)).map_err(js)?;
        deferred.set_topology(Some(Assembly::Points)).map_err(js)?;
        deferred
            .set_vertex_buffer(0, Some(&source), 28, 0)
            .map_err(js)?;
        deferred
            .set_stream_output_targets(&targets(STREAM_OUTPUT_APPEND))
            .map_err(js)?;
        deferred.draw(1, 1).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        context
            .execute_command_list(renderer, &commands)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("stream output read intermediate GPU data"));
        }

        let expected_pos = [
            [-1f32, -0.5],
            [0., -0.5],
            [-1., 0.5],
            [0., -0.5],
            [0., 0.5],
            [-1., 0.5],
            [0., -0.5],
            [1., -0.5],
            [0., 0.5],
        ];
        let mut expected_positions = vec![marker; 20];
        expected_positions[2..].copy_from_slice(bytemuck::cast_slice(&expected_pos));
        let mut expected_colors = vec![marker; 30];
        for (row, red) in [1f32, 1., 0., 1., 0., 0., 0., 0., 0.]
            .into_iter()
            .enumerate()
        {
            expected_colors[(row + 1) * 2] = red.to_bits();
        }
        for (source, expected) in [(&colors, expected_colors), (&positions, expected_positions)] {
            let staging = device
                .create_buffer(
                    BufferDesc {
                        bind: BufferBind(0),
                        usage: BufferUsage::Staging(CpuAccess::Read),
                        ..source.desc()
                    },
                    None,
                )
                .map_err(js)?;
            context
                .copy_buffer_with_renderer(renderer, &staging, source)
                .map_err(js)?;
            let map = context
                .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap() != bytemuck::cast_slice(&expected) {
                return Err(js(format!(
                    "stream output bytes differed: {:?}",
                    map.bytes()
                )));
            }
            map.unmap().map_err(js)?;
        }
        let tex_desc = Texture2DDesc {
            width: 8,
            height: 8,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let color = device.create_texture_2d(tex_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..tex_desc
                },
                None,
            )
            .map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::id_vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::extrema_pixel_shader())
            .map_err(js)?;
        let layout = device
            .create_input_layout(&[element("POSITION", 0, VertexFormat::Float2)], &vertex)
            .map_err(js)?;
        context.set_stream_output_targets(&[]).map_err(js)?;
        context.set_geometry_shader(None).map_err(js)?;
        context.set_rasterizer_state(None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&positions), 8, 8)
            .map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 8.,
                height: 8.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.draw_auto(renderer).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &color)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("DrawAuto read the stream output cursor on the CPU"));
        }
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        for (x, y, expected) in [
            (1, 4, [32, 64, 191, 255]),
            (5, 5, [32, 64, 191, 255]),
            (7, 2, [0, 0, 255, 255]),
        ] {
            let offset = y * map.row_pitch() as usize + x * 4;
            let sample = &map.bytes().unwrap()[offset..offset + 4];
            if sample != expected {
                return Err(js(format!(
                    "DrawAuto pixel {x},{y}: {sample:?}, expected {expected:?}"
                )));
            }
        }
        map.unmap().map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader())
            .map_err(js)?;
        let layout = device
            .create_input_layout(
                &[
                    element("POSITION", 0, VertexFormat::Float2),
                    InputElement {
                        slot: 1,
                        ..element("COLOR", 0, VertexFormat::Float4)
                    },
                ],
                &vertex,
            )
            .map_err(js)?;
        let flat = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let short = device
            .create_buffer(
                BufferDesc {
                    byte_width: 12,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&[1f32, 1., 1.])),
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&flat)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(1, Some(&short), 16, 0)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        context.draw_auto(renderer).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &color)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let center = 4 * map.row_pitch() as usize + 4;
        if map.bytes().unwrap()[center..center + 4] != [0, 0, 0, 0] {
            return Err(js(
                "DrawAuto lost valid positions while repairing an out-of-bounds secondary stream",
            ));
        }
        map.unmap().map_err(js)?;

        let feedback = make(150)?;
        let capture = device
            .create_geometry_shader_with_stream_output(
                &modern_shader_bytes::geometry_point_to_quad_shader(4),
                &[StreamOutputElement {
                    semantic: Some("COLOR"),
                    semantic_index: 0,
                    first_component: 0,
                    components: 1,
                    output_slot: 0,
                }],
                &[4],
                false,
            )
            .map_err(js)?;
        let mut update = device.create_deferred_context().map_err(js)?;
        update.set_vertex_shader(Some(&vertex)).map_err(js)?;
        update.set_geometry_shader(Some(&capture)).map_err(js)?;
        update.set_input_layout(Some(&layout)).map_err(js)?;
        update.set_topology(Some(Assembly::Points)).map_err(js)?;
        update
            .set_vertex_buffer(0, Some(&colors), 8, 8)
            .map_err(js)?;
        update
            .set_stream_output_targets(&[Some(StreamOutputTarget {
                buffer: &feedback,
                offset: 0,
            })])
            .map_err(js)?;
        update.draw_auto().map_err(js)?;
        let list = update.finish_command_list().map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.execute_command_list(renderer, &list).map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    ..feedback.desc()
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &feedback)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js(
                "geometry feedback through DrawAuto read its count on the CPU",
            ));
        }
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let mut expected = vec![marker; feedback.desc().byte_width as usize / 4];
        expected[..54].fill(0);
        if map.bytes().unwrap() != bytemuck::cast_slice(&expected) {
            return Err(js(
                "DrawAuto geometry feedback ignored the GPU-filled count",
            ));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}
