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
        verify_stream_output_formats(renderer, &device).await?;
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
        let source_layout = layout.clone();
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

        let predicate = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&predicate).map_err(js)?;
        context.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
        context.set_render_target(None).map_err(js)?;
        context.set_geometry_shader(Some(&capture)).map_err(js)?;
        context.set_input_layout(Some(&source_layout)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
        for execute in [false, true] {
            let feedback = make(10)?;
            let staging = device.create_buffer(BufferDesc {
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
                ..feedback.desc()
            }, None).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
            context.set_predication(Some(&predicate), execute).map_err(js)?;
            context.draw_instanced(renderer, 1, 3, 0, 0).map_err(js)?;
            context.set_predication(None, false).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let mut expected = [marker; 20];
            if execute {
                let red = 1f32.to_bits();
                for primitive in expected[..18].chunks_exact_mut(6) {
                    primitive.copy_from_slice(&[red, red, 0, red, 0, 0]);
                }
            }
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Predicated instanced geometry (execute {execute}): {:x?}", map.bytes().unwrap())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

async fn verify_stream_output_formats(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode, StreamOutputElement,
            StreamOutputTarget, queries::FORMAT_SO_BUFFER,
        },
        graphics::programmable::Assembly,
    };

    let values = [
        [0x3f00_0000, 0xbf80_0000, 0x8000_0000, 0x7f80_0000],
        [0xfedc_ba98, 77, 0x8000_0001, u32::MAX],
        [(-77i32) as u32, (-1i32) as u32, i32::MIN as u32, i32::MAX as u32],
    ];
    let bytecode = modern_shader_bytes::stream_output_format_shader(values);
    let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
    let context = device.immediate_context();
    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
    context.set_topology(Some(Assembly::Points)).map_err(js)?;

    let guard = [0xa234_5678u32; 10];
    let desc = BufferDesc {
        byte_width: size_of_val(&guard) as u32,
        bind: BufferBind::STREAM_OUTPUT | BufferBind::VERTEX,
        usage: BufferUsage::Default,
    };
    let make_target = || device.create_buffer(desc, Some(bytemuck::bytes_of(&guard))).map_err(js);
    let staging = device.create_buffer(BufferDesc {
        bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
    }, None).map_err(js)?;

    for (components, formats) in (1..=4).zip([[41, 42, 43], [16, 17, 18], [6, 7, 8], [2, 3, 4]]) {
        let elements = std::array::from_fn::<_, 3, _>(|slot| StreamOutputElement {
            semantic: Some(["FLOAT", "UINT", "SINT"][slot]), semantic_index: 0, first_component: 0,
            components, output_slot: slot as u8,
        });
        let geometry = device.create_geometry_shader_with_stream_output(
            &bytecode, &elements, &[u32::from(components) * 4; 3], false,
        ).map_err(js)?;
        let mut targets = [make_target()?, make_target()?, make_target()?];
        let bound = targets.each_ref().map(|buffer| Some(StreamOutputTarget { buffer, offset: 4 }));
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_stream_output_targets(&bound).map_err(js)?;
        if components == 4 {
            let packet = device.create_indirect_buffer(
                BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[u32::MAX, 0u32, 1, 7, 3])),
            ).map_err(js)?;
            let count = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
            let producer = device.create_compute_shader(
                &modern_shader_bytes::compute_add_structured_word(2),
            ).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &packet, 4).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.set_vertex_buffer(0, Some(&targets[0]), 16, 4).map_err(js)?;
            let next = [make_target()?, make_target()?, make_target()?];
            let bound = next.each_ref().map(|buffer| Some(StreamOutputTarget { buffer, offset: 4 }));
            context.set_stream_output_targets(&bound).map_err(js)?;
            context.draw_auto(renderer).map_err(js)?;
            context.set_vertex_buffer(0, None, 0, 0).map_err(js)?;
            targets = next;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque null stream output or DrawAuto mapped GPU arguments"));
            }
        } else {
            context.draw(renderer, 2, 0).map_err(js)?;
        }
        context.set_stream_output_targets(&[]).map_err(js)?;
        for ((target, format), values) in targets.iter().zip(formats).zip(values) {
            if device.check_format_support(format).map_err(js)? & FORMAT_SO_BUFFER == 0 {
                return Err(js(format!("Stream output role missing for format {format}")));
            }
            context.copy_buffer_with_renderer(renderer, &staging, target).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let lanes = usize::from(components);
            let mut expected = guard;
            expected[1..1+lanes].copy_from_slice(&values[..lanes]);
            expected[1+lanes..1+2*lanes].copy_from_slice(&values[..lanes]);
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Stream output bytes differ for format {format}: {:x?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
    }
    context.clear_state().map_err(js)?;
    Ok(())
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_draw_auto_resident_geometry(&mut self, activity: &js_sys::Function) -> Result<js_sys::Array, JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(106)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let bytecode = modern_shader_bytes::geometry_vertex_shader();
        let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
        let capture = device.create_geometry_shader_with_stream_output(&bytecode, &[
            StreamOutputElement { semantic: Some("SV_Position"), semantic_index: 0, first_component: 0, components: 3, output_slot: 0 },
            StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 4, output_slot: 0 },
        ], &[28], false).map_err(js)?;
        let geometry = device.create_geometry_shader(&modern_shader_bytes::geometry_point_to_quad_shader(128)).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.])).map_err(js)?;
        let input = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0, format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12, format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let point = [0.25f32, -0.25, 0.5, 1., 0., 0., 1.];
        let source = device.create_buffer(BufferDesc { byte_width: 28, bind: BufferBind::VERTEX,
            usage: BufferUsage::Immutable }, Some(bytemuck::bytes_of(&point))).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let image = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        let sample = || -> Result<[f64; 3], JsValue> {
            let counts = js_sys::Array::from(&activity.call0(&JsValue::UNDEFINED)?);
            Ok(std::array::from_fn(|i| counts.get(i as u32).as_f64().unwrap()))
        };
        let mut costs = [[0.; 2]; 2];
        for (case, capacity) in [256, 1 << 20].into_iter().enumerate() {
            let feedback = device.create_buffer(BufferDesc { byte_width: capacity,
                bind: BufferBind::VERTEX | BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
            }, None).map_err(js)?;
            context.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
            context.set_geometry_shader(Some(&capture)).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
            context.draw(renderer, 1, 0).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.set_vertex_buffer(0, Some(&feedback), 28, 0).map_err(js)?;
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let [submitted, allocated, maps] = sample()?;
            let reads = renderer.statistics().readbacks;
            context.draw_auto(renderer).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let [after_submit, after_allocate, after_maps] = sample()?;
            if after_maps != maps || renderer.statistics().readbacks != reads {
                return Err(js("Attributed DrawAuto geometry mapped GPU state"));
            }
            costs[case] = [after_submit - submitted, after_allocate - allocated];
            context.copy_texture_2d(renderer, &staging, &image).map_err(js)?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            for (y, row) in map.bytes().unwrap().chunks(map.row_pitch() as usize).take(8).enumerate() {
                for (x, pixel) in row[..32].chunks_exact(4).enumerate() {
                    let color = if (3..7).contains(&x) && (3..7).contains(&y) { [0, 255, 0, 255] } else { [0, 0, 255, 255] };
                    if pixel != color {
                        return Err(js(format!("Attributed DrawAuto pixel ({x}, {y}) with {capacity}-byte feedback: {pixel:?}, expected {color:?}")));
                    }
                }
            }
            map.unmap().map_err(js)?;
        }
        if costs[1][0] != costs[0][0] || costs[1][1] > costs[0][1] {
            return Err(js(format!("DrawAuto queue submissions and allocated bytes by feedback capacity: {costs:?}")));
        }
        Ok(costs.into_iter().flatten().map(JsValue::from_f64).collect())
    }

    pub async fn verify_opaque_null_patch_stream_output(&mut self, map_requests: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                StreamOutputElement, StreamOutputTarget},
            dxgi::{AdapterDesc, Factory},
            graphics::{modern::VertexFormat, programmable::IndexWidth},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(105)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let bytecode = modern_shader_bytes::geometry_vertex_shader();
        let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
        let capture = device.create_geometry_shader_with_stream_output(&bytecode, &[
            StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 1, output_slot: 0 },
        ], &[4], false).map_err(js)?;
        let input = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0, format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12, format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let initial = 0x8123_4567u32;
        let controls: [[f32; 7]; 32] = std::array::from_fn(|i| [0., 0., 0.5, (i+1) as f32, 0., 0., 1.]);
        let indices: Vec<_> = [99u16, 0, 1, u16::MAX].into_iter().chain(0..32).chain([0, 1]).collect();
        let immutable = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Immutable,
        }, Some(bytes)).map_err(js);
        let source = immutable(bytemuck::bytes_of(&controls), BufferBind::VERTEX)?;
        let indices = immutable(bytemuck::cast_slice(&indices), BufferBind::INDEX)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&capture)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
        context.set_patch_topology(Some(32)).map_err(js)?;
        let maps = || map_requests.call0(&JsValue::UNDEFINED).map(|value| value.as_f64());
        for (indexed, count, capacity, accepted, patches, written) in [
            (false, 32, 32, 32, 1, 1), (true, 37, 32, 36, 1, 1), (false, 32, 31, 32, 1, 0),
            (false, 3, 32, 0, 0, 0), (true, 3, 32, 2, 0, 0),
        ] {
            let feedback_desc = BufferDesc { byte_width: capacity * 4,
                bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default };
            let output = device.create_buffer(feedback_desc,
                Some(bytemuck::cast_slice(&vec![initial; capacity as usize]))).map_err(js)?;
            let staging = device.create_buffer(BufferDesc { bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read), ..feedback_desc }, None).map_err(js)?;
            context.set_index_buffer(indexed.then_some(&indices), IndexWidth::U16, 0).map_err(js)?;
            let words = [0u32, 1, u32::from(indexed), 0, 0];
            let arguments = device.create_indirect_buffer(BufferDesc {
                byte_width: if indexed { 20 } else { 16 }, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::cast_slice(&words[..4 + usize::from(indexed)]))).map_err(js)?;
            let first_word = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
            let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(count)).map_err(js)?;
            context.set_compute_shader(Some(&produce)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&first_word)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &output, offset: 0 })]).map_err(js)?;
            let stream = device.create_stream_output_statistics(None).map_err(js)?;
            let pipe = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_stream_output_statistics(&stream).map_err(js)?;
            context.begin_pipeline_statistics(&pipe).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            let before = maps()?;
            if indexed {
                context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 0).await
            } else {
                context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await
            }.map_err(js)?;
            context.end_stream_output_statistics(renderer, &stream).map_err(js)?;
            context.end_pipeline_statistics(renderer, &pipe).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if reads != renderer.statistics().readbacks || before != maps()? {
                return Err(js(format!("NULL GS patch indexed={indexed} count={count} mapped GPU state")));
            }
            let stream = observe_query(renderer, || context.get_stream_output_statistics_data(&stream)).await?;
            let pipe = observe_query(renderer, || context.get_pipeline_statistics(&pipe)).await?;
            if stream.is_none_or(|s| s.primitives_written != written || s.primitives_storage_needed != patches)
                || pipe.is_none_or(|p| p.ia_vertices != accepted || p.ia_primitives != patches
                    || p.vs_invocations != patches * 32 || p.gs_invocations != 0 || p.ps_invocations != 0)
            {
                return Err(js(format!("NULL GS patch {count} into {capacity} counters: {stream:?}, {pipe:?}")));
            }
            context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let expected: Vec<_> = (1..=capacity).map(|vertex| if written != 0 { (vertex as f32).to_bits() } else { initial }).collect();
            if map.bytes().unwrap() != bytemuck::cast_slice(&expected) {
                return Err(js(format!("NULL GS patch {count} into {capacity} output: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_opaque_null_tessellation_stream_output(&mut self, map_requests: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, DepthStencilDesc, Device, InputElement, MapMode,
                StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::IndexWidth},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(104)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(1.);
        let capture = |raster| device.create_geometry_shader_with_stream_output(&domain, &[
            StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 1, components: 1, output_slot: 0 },
        ], &[4], raster).map_err(js);
        let capture_only = capture(false)?;
        let capture_and_raster = capture(true)?;
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let input = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0, format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12, format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let positions = [
            [-1f32, 1., 0.5, 1., 0., 0., 1.], [0., 1., 0.5, 1., 0., 0., 1.], [-1., -1., 0.5, 1., 0., 0., 1.],
            [0., 1., 0.5, 0., 1., 0., 1.], [1., 1., 0.5, 0., 1., 0., 1.], [1., -1., 0.5, 0., 1., 0., 1.],
        ];
        let immutable = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Immutable,
        }, Some(bytes)).map_err(js);
        let positions = immutable(bytemuck::bytes_of(&positions), BufferBind::VERTEX)?;
        let indices = immutable(bytemuck::bytes_of(&[0u16, 1, 2, u16::MAX, 3, 4, 5]), BufferBind::INDEX)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&positions), 28, 0).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        let texture_desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let image = device.create_texture_2d(texture_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        let pixels = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..texture_desc }, None).map_err(js)?;
        let feedback_desc = BufferDesc {
            byte_width: 24, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        };
        let staged = device.create_buffer(BufferDesc { bind: BufferBind(0),
            usage: BufferUsage::Staging(CpuAccess::Read), ..feedback_desc }, None).map_err(js)?;
        let maps = || map_requests.call0(&JsValue::UNDEFINED).map(|value| value.as_f64());
        let depth_disabled = device.create_depth_stencil_state(DepthStencilDesc {
            depth_enable: false,
            depth_write: false,
            ..Default::default()
        }).map_err(js)?;
        for (declares_raster, raster, indexed, alias) in [
            (false, false, false, false),
            (true, false, false, false),
            (true, true, false, true),
            (true, true, true, false),
        ] {
            let disables_raster = declares_raster && !raster;
            context.set_geometry_shader(Some(if declares_raster { &capture_and_raster } else { &capture_only })).map_err(js)?;
            context.set_pixel_shader((!disables_raster).then_some(&pixel)).map_err(js)?;
            context.set_depth_stencil_state(disables_raster.then_some(&depth_disabled), 0).map_err(js)?;
            context.set_render_target(declares_raster.then_some(&target)).map_err(js)?;
            context.set_index_buffer(indexed.then_some(&indices), IndexWidth::U16, 0).map_err(js)?;
            let packet = device.create_indirect_buffer(feedback_desc, None,
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0, 0, 0]))).map_err(js)?;
            let feedback = if alias { packet.clone() } else { device.create_buffer(feedback_desc, None).map_err(js)? };
            let count_buffer = device.create_storage_buffer(BufferDesc { byte_width: 4,
                bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, BufferLayout::Structured { stride: 4 }, None).map_err(js)?;
            let count = device.create_buffer_unordered_access_view(&count_buffer, 0..1).map_err(js)?;
            let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(6 + u32::from(indexed))).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            context.copy_buffer_region_with_renderer(renderer, &packet, 0, &count_buffer, 0..4).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
            let capture_query = device.create_stream_output_statistics(None).map_err(js)?;
            let pipeline_query = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_stream_output_statistics(&capture_query).map_err(js)?;
            context.begin_pipeline_statistics(&pipeline_query).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            let before = maps()?;
            if indexed {
                context.draw_indexed_instanced_indirect_with_readback(renderer, &packet, 0).await
            } else {
                context.draw_instanced_indirect_with_readback(renderer, &packet, 0).await
            }.map_err(|error| js(format!("Tessellated NULL GS raster={raster}, indexed={indexed}: {error:?}")))?;
            context.end_stream_output_statistics(renderer, &capture_query).map_err(js)?;
            context.end_pipeline_statistics(renderer, &pipeline_query).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if reads != renderer.statistics().readbacks || before != maps()? {
                return Err(js(format!("Tessellated NULL GS mapped GPU state, raster={raster}, indexed={indexed}")));
            }
            let capture = observe_query(renderer, || context.get_stream_output_statistics_data(&capture_query)).await?;
            let pipeline = observe_query(renderer, || context.get_pipeline_statistics(&pipeline_query)).await?;
            if capture.is_none_or(|stats| stats.primitives_written != 2 || stats.primitives_storage_needed != 2)
                || pipeline.is_none_or(|stats| stats.ia_vertices != 6 || stats.ia_primitives != 2 || stats.vs_invocations != 6
                    || stats.hs_invocations != 2 || stats.ds_invocations != 6 || stats.gs_invocations != 0
                    || stats.gs_primitives != 0 || (stats.ps_invocations != 0) != raster)
            {
                return Err(js(format!("Tessellated NULL GS counts raster={raster}, indexed={indexed}: {capture:?}, {pipeline:?}")));
            }
            context.copy_buffer_with_renderer(renderer, &staged, &feedback).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staged, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&[0f32, 0., 0., 1., 1., 1.]) {
                return Err(js(format!("Tessellated NULL GS emitted incorrect vertices: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            context.copy_texture_2d(renderer, &pixels, &image).map_err(js)?;
            let map = context.map_texture_2d(renderer, &pixels, 0, 0, MapMode::Read).await.map_err(js)?;
            let row = map.row_pitch() as usize;
            let bytes = map.bytes().unwrap();
            let left = if raster { [255, 0, 0, 255] } else { [0, 0, 255, 255] };
            let right = if raster { [0, 255, 0, 255] } else { [0, 0, 255, 255] };
            if bytes[row + 4..row + 8] != left || bytes[row + 24..row + 28] != right {
                return Err(js(format!("Tessellated NULL GS raster={raster}, indexed={indexed}: {:?} {:?}", &bytes[row + 4..row + 8], &bytes[row + 24..row + 28])));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_null_geometry_stream_output(&mut self, map_requests: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                SamplerDesc, StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi,
            graphics::{AddressMode, Cull, modern::{Filter, VertexFormat, Viewport}, programmable::{Assembly, IndexWidth}},
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(103)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let bytecode = modern_shader_bytes::geometry_vertex_shader();
        let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let elements = [
            StreamOutputElement { semantic: Some("SV_Position"), semantic_index: 0, first_component: 0, components: 3, output_slot: 0 },
            StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 3, output_slot: 0 },
            StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 3, components: 1, output_slot: 1 },
        ];
        let null = device.create_geometry_shader_with_stream_output(&bytecode, &elements, &[24, 4], false)
            .map_err(|error| js(format!("create VS-bytecode stream output: {error:?}")))?;
        let draw_and_capture = device.create_geometry_shader_with_stream_output(&bytecode, &elements, &[24, 4], true)
            .map_err(js)?;
        let layout = |color| device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12,
                format: color, per_instance: false },
        ], &vertex).map_err(js);
        let source_layout = layout(VertexFormat::Float4)?;
        let feedback_layout = layout(VertexFormat::Float3)?;
        let vertices = [
            [-1f32, 1., 0.5, 1., 0., 0., 1.],
            [0.,    1., 0.5, 1., 0., 0., 1.],
            [-1.,  -1., 0.5, 1., 0., 0., 1.],
            [0.,    1., 0.5, 0., 1., 0., 1.],
            [1.,    1., 0.5, 0., 1., 0., 1.],
            [1.,   -1., 0.5, 0., 1., 0., 1.],
        ];
        let buffer = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Default,
        }, Some(bytes)).map_err(js);
        let feedback_bind = BufferBind::STREAM_OUTPUT | BufferBind::VERTEX;
        let input = buffer(bytemuck::bytes_of(&vertices), BufferBind::VERTEX)?;
        let mut reserved = vertices.map(|row| <[f32; 6]>::try_from(&row[..6]).unwrap());
        reserved[..3].fill([2.; 6]);
        let feedback = buffer(bytemuck::bytes_of(&reserved), feedback_bind)?;
        let marker = 0x8123_4567u32;
        let short = buffer(bytemuck::bytes_of(&[marker; 5]), BufferBind::STREAM_OUTPUT)?;
        let stream_outputs = [
            Some(StreamOutputTarget { buffer: &feedback, offset: 0 }),
            Some(StreamOutputTarget { buffer: &short, offset: 0 }),
        ];
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
        deferred.set_geometry_shader(Some(&null)).map_err(js)?;
        deferred.set_input_layout(Some(&source_layout)).map_err(js)?;
        deferred.set_vertex_buffer(0, Some(&input), 28, 0).map_err(js)?;
        deferred.set_patch_topology(Some(3)).map_err(js)?;
        deferred.set_stream_output_targets(&stream_outputs).map_err(js)?;
        deferred.draw(6, 0).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.execute_command_list(renderer, &commands).map_err(js)?;

        let desc = Texture2DDesc {
            width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let color = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&feedback_layout)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&feedback), 24, 0).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;

        for raster_and_capture in [false, true] {
            context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
            if raster_and_capture {
                context.set_geometry_shader(Some(&draw_and_capture)).map_err(js)?;
                context.set_input_layout(Some(&source_layout)).map_err(js)?;
                context.set_vertex_buffer(0, Some(&input), 28, 0).map_err(js)?;
                context.set_stream_output_targets(&stream_outputs).map_err(js)?;
                context.draw(renderer, 6, 0).map_err(js)?;
            } else {
                context.draw_auto(renderer).map_err(js)?;
            }
            context.copy_texture_2d(renderer, &staging, &color).map_err(js)?;
            if !raster_and_capture && renderer.statistics().readbacks != reads {
                return Err(js("NULL GS or DrawAuto read an intermediate GPU count"));
            }
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let row = map.row_pitch() as usize;
            let pixels = map.bytes().unwrap();
            let right = if raster_and_capture { [0, 255, 0, 255] } else { [0, 0, 255, 255] };
            if pixels[row + 4..row + 8] != [255, 0, 0, 255] || pixels[row + 24..row + 28] != right {
                return Err(js(format!("NULL GS pixels on rasterized {raster_and_capture}: {:?}, {:?}", &pixels[row + 4..row+8], &pixels[row+24..row+28])));
            }
            map.unmap().map_err(js)?;
        }
        context.set_stream_output_targets(&[]).map_err(js)?;
        let combined = device.create_geometry_shader_with_stream_output(&bytecode, &[
            StreamOutputElement { first_component: 1, output_slot: 0, ..elements[2] },
        ], &[4], true).map_err(js)?;
        context.set_geometry_shader(Some(&combined)).map_err(js)?;
        let maps = || map_requests.call0(&JsValue::UNDEFINED).map(|result| result.as_f64());
        let feedback_stage = device.create_buffer(BufferDesc {
            byte_width: 24, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let indices = buffer(bytemuck::bytes_of(&[0u16, 1, 2, u16::MAX, 3, 4, 5]), BufferBind::INDEX)?;
        for (indexed, aliased, auto) in [(false, true, false), (true, false, false), (false, false, true)] {
            let arguments = device.create_indirect_buffer(BufferDesc {
                byte_width: 24, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
            }, None, Some(bytemuck::bytes_of(&[0u32, 1, 0, 0, 0, 0]))).map_err(js)?;
            let feedback_output = if aliased { arguments.clone() } else {
                buffer(bytemuck::bytes_of(&[marker; 6]), BufferBind::STREAM_OUTPUT)?
            };
            let count = device.create_storage_buffer(BufferDesc {
                byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, BufferLayout::Structured { stride: 4 }, None).map_err(js)?;
            let write = device.create_buffer_unordered_access_view(&count, 0..1).map_err(js)?;
            let boost = if indexed { 7 } else { 6 };
            let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(boost)).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&write)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            context.copy_buffer_region_with_renderer(renderer, &arguments, 0, &count, 0..4).map_err(js)?;
            context.set_index_buffer(indexed.then_some(&indices), IndexWidth::U16, 0).map_err(js)?;
            if auto {
                context.set_input_layout(Some(&feedback_layout)).map_err(js)?;
                context.set_vertex_buffer(0, Some(&feedback), 24, 0).map_err(js)?;
            }
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback_output, offset: 0 })]).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
            let stats = device.create_pipeline_statistics_query().map_err(js)?;
            let stream_stats = device.create_stream_output_statistics(None).map_err(js)?;
            context.begin_stream_output_statistics(&stream_stats).map_err(js)?;
            if indexed {
                context.begin_pipeline_statistics(&stats).map_err(js)?;
            }
            let reads = renderer.statistics().readbacks;
            let before = maps()?;
            if indexed {
                context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 0).await
            } else if auto {
                context.draw_auto(renderer)
            } else {
                context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await
            }.map_err(|error| js(format!("NULL GS opaque capture+raster indexed={indexed}, auto={auto}: {error:?}")))?;
            if indexed {
                context.end_pipeline_statistics(renderer, &stats).map_err(js)?;
            }
            context.end_stream_output_statistics(renderer, &stream_stats).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != reads || before != maps()? {
                return Err(js(format!("NULL GS indexed={indexed}, DrawAuto={auto} mapped GPU arguments")));
            }
            if indexed {
                let measured = observe_query(renderer, || context.get_pipeline_statistics(&stats)).await?;
                if measured.is_none_or(|stats| stats.ia_vertices != 6 || stats.ia_primitives != 2
                    || stats.vs_invocations != 6 || stats.gs_invocations != 0 || stats.ps_invocations == 0)
                {
                    return Err(js(format!("NULL GS measured frontend twice: {measured:?}")));
                }
            }
            let captured = observe_query(renderer, || context.get_stream_output_statistics_data(&stream_stats)).await?;
            let primitives = if auto { 1 } else { 2 };
            if captured.is_none_or(|stats| stats.primitives_written != primitives
                || stats.primitives_storage_needed != primitives)
            {
                return Err(js(format!("NULL GS opaque stream output primitives: {captured:?}")));
            }
            context.copy_buffer_with_renderer(renderer, &feedback_stage, &feedback_output).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &feedback_stage, MapMode::Read).await.map_err(js)?;
            let last = if auto { marker } else { 1f32.to_bits() };
            if map.bytes().unwrap() != bytemuck::bytes_of(&[0u32, 0, 0, last, last, last]) {
                return Err(js(format!("NULL GS opaque stream output data: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &color).map_err(js)?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let row = map.row_pitch() as usize;
            let pixels = map.bytes().unwrap();
            let right = if auto { [0, 0, 255, 255] } else { [0, 255, 0, 255] };
            if pixels[row + 4..row + 8] != [255, 0, 0, 255] || pixels[row + 24..row + 28] != right {
                return Err(js(format!("NULL GS opaque pixels indexed={indexed}, auto={auto}: {:?}, {:?}", &pixels[row + 4..row+8], &pixels[row+24..row+28])));
            }
            map.unmap().map_err(js)?;
        }

        let staging = device.create_buffer(BufferDesc {
            byte_width: 20, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &short).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let one = 1f32.to_bits();
        if map.bytes().unwrap() != bytemuck::bytes_of(&[one, one, one, marker, marker]) {
            return Err(js("NULL GS stream output store crossed its complete-primitive capacity"));
        }
        map.unmap().map_err(js)?;

        let capture_alpha = device.create_geometry_shader_with_stream_output(&bytecode, &[
            StreamOutputElement { output_slot: 0, ..elements[2] },
        ], &[4], false).map_err(js)?;
        let mut distinct = vertices;
        for (index, row) in distinct.iter_mut().enumerate() {
            row[3] = 10.0 + index as f32;
            row[6] = row[3];
        }
        let input = buffer(bytemuck::bytes_of(&distinct), BufferBind::VERTEX)?;
        let mut strip = vec![u16::MAX; 8202];
        strip[8194..].copy_from_slice(&[2, 3, 4, 5, u16::MAX, 1, 2, 3]);
        let strip = buffer(bytemuck::cast_slice(&strip), BufferBind::INDEX)?;
        let list = buffer(bytemuck::cast_slice(&[1u32, 2, u32::MAX, 3, 4, 5, u32::MAX, 6, 5]), BufferBind::INDEX)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 44, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.set_geometry_shader(Some(&capture_alpha)).map_err(js)?;
        context.set_input_layout(Some(&source_layout)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&input), 28, 0).map_err(js)?;
        let cases: [(_, _, &[f32]); 4] = [
            (Assembly::TriangleStrip, None, &[11., 12., 13., 12., 14., 13.]),
            (Assembly::TriangleStrip, Some((&strip, IndexWidth::U16, 4, 8197, 3)),
                &[11., 12., 13., 12., 14., 13., 10., 11., 12.]),
            (Assembly::Triangles, Some((&list, IndexWidth::U32, 0, 9, 0)), &[12., 13., 14.]),
            (Assembly::LineStrip, None, &[11., 12., 12., 13., 13., 14.]),
        ];
        for (topology, indices, expected) in cases {
            let target = buffer(bytemuck::bytes_of(&[marker; 11]), BufferBind::STREAM_OUTPUT)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &target, offset: 0 })]).map_err(js)?;
            context.set_topology(Some(topology)).map_err(js)?;
            if let Some((indices, width, offset, count, first)) = indices {
                context.set_index_buffer(Some(indices), width, offset).map_err(js)?;
                context.draw_indexed(renderer, count, first, -1).map_err(js)?;
            } else {
                context.draw(renderer, 4, 1).map_err(js)?;
            }
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &target).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let mut data = [marker; 11];
            for (slot, value) in data.iter_mut().zip(expected) {
                *slot = value.to_bits();
            }
            if map.bytes().unwrap() != bytemuck::bytes_of(&data) {
                return Err(js(format!("NULL GS {topology:?} primitive order: {:x?}", map.bytes().unwrap())));
            }
            map.unmap().map_err(js)?;
        }
        let strip_geometry = device.create_geometry_shader_with_stream_output(
            &modern_shader_bytes::tessellated_triangle_geometry_shader(), &[
                StreamOutputElement { first_component: 0, components: 1, output_slot: 0, ..elements[2] },
                StreamOutputElement { output_slot: 0, ..elements[2] },
            ], &[8], false).map_err(js)?;
        context.set_geometry_shader(Some(&strip_geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::TriangleStrip)).map_err(js)?;
        context.set_index_buffer(Some(&strip), IndexWidth::U16, 4).map_err(js)?;
        let target = buffer(bytemuck::bytes_of(&[marker; 38]), BufferBind::STREAM_OUTPUT)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 152, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &target, offset: 0 })]).map_err(js)?;
        context.draw_indexed_instanced(renderer, 8197, 2, 3, -1, 0).map_err(js)?;
        context.set_stream_output_targets(&[]).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &target).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let mut expected = [[marker; 2]; 19];
        for vertex in 0..18 {
            let order = [11f32, 12., 13., 12., 14., 13., 10., 11., 12.];
            expected[vertex] = [order[vertex % 9].to_bits(), ((vertex % 9 / 3) as f32).to_bits()];
        }
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Indexed strip Geometry Shader vertices or PrimitiveID: {:x?}", map.bytes().unwrap())));
        }
        map.unmap().map_err(js)?;

        let texture = device.create_texture_2d(Texture2DDesc {
            width: 2, height: 2, mip_levels: 2, format: PixelFormat::Xrgb8888,
            bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
        }, Some(&[
            TextureData { bytes: &[0; 16], row_pitch: 8 },
            TextureData { bytes: &[255; 4], row_pitch: 4 },
        ])).map_err(js)?;
        let srv = device.create_shader_resource_view(&texture, 0, 2).map_err(js)?;
        let sampler = device.create_sampler_state(SamplerDesc {
            min: Filter::Point, mag: Filter::Point, mip: Filter::Point,
            u: AddressMode::Clamp, v: AddressMode::Clamp, w: AddressMode::Clamp,
            lod_min: 0., lod_max: f32::MAX,
        }).map_err(js)?;
        context.set_shader_resource(ShaderStage::Vertex, 4, Some(&srv)).map_err(js)?;
        context.set_sampler(ShaderStage::Vertex, 2, Some(&sampler)).map_err(js)?;
        let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(1.);
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let output = StreamOutputElement { first_component: 0, components: 4, output_slot: 0, ..elements[2] };
        let staging = device.create_buffer(BufferDesc {
            byte_width: 64, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for tessellated in [false, true] {
            if tessellated {
                context.update_texture_2d(renderer, &texture, 1, None, TextureData {
                    bytes: &[255, 0, 255, 0], row_pitch: 4,
                }).map_err(js)?;
                context.set_hull_shader(Some(&hull)).map_err(js)?;
                context.set_domain_shader(Some(&domain)).map_err(js)?;
                context.set_patch_topology(Some(3)).map_err(js)?;
            } else {
                context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
            }
            for sample in [false, true] {
                let bytecode = modern_shader_bytes::textured_vertex_shader(sample);
                let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
                let layout = device.create_input_layout(&[InputElement {
                    semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                    format: VertexFormat::Float3, per_instance: false,
                }], &vertex).map_err(js)?;
                let capture = device.create_geometry_shader_with_stream_output(&bytecode, &[output], &[16], false).map_err(js)?;
                let feedback = buffer(bytemuck::bytes_of(&[marker; 16]), BufferBind::STREAM_OUTPUT)?;
                context.set_input_layout(Some(&layout)).map_err(js)?;
                context.set_vertex_shader(Some(&vertex)).map_err(js)?;
                context.set_geometry_shader(Some(&capture)).map_err(js)?;
                context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                context.set_stream_output_targets(&[]).map_err(js)?;
                context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
                let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                let color = [f32::from(u8::from(sample)), f32::from(u8::from(sample && !tessellated)), f32::from(u8::from(sample)), 1.];
                let mut expected = [[marker; 4]; 4];
                expected[..3].fill(color.map(f32::to_bits));
                if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                    return Err(js(format!("Textured VS capture (tessellated {tessellated}, sample {sample}): {:x?}", map.bytes().unwrap())));
                }
                map.unmap().map_err(js)?;
            }
        }
        context.set_geometry_shader(None).map_err(js)?;
        context.set_hull_shader(None).map_err(js)?;
        context.set_domain_shader(None).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        let multisample = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let target = device.create_render_target_view(&multisample).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.resolve_texture_2d(renderer, (&color, 0, 0), (&multisample, 0, 0)).map_err(js)?;
        let readback = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        context.copy_texture_2d(renderer, &readback, &color).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        let row = map.row_pitch() as usize;
        let bytes = map.bytes().unwrap();
        if bytes[row + 4..row + 8] != [255, 0, 255, 255] || bytes[row + 24..row + 28] != [0, 0, 255, 255] {
            return Err(js("Software-rasterized VS capture lost the bound SRV or sampler"));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_adjacency(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{Adjacency, BufferBind, BufferDesc, BufferUsage, CpuAccess, Device,
                InputElement, MapMode, StreamOutputElement, StreamOutputTarget, Texture2DDesc,
                TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::IndexWidth},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(244)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex_bytecode = modern_shader_bytes::geometry_vertex_shader();
        let vertex = device.create_vertex_shader(&vertex_bytecode).map_err(js)?;
        let layout = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12,
                format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let inputs: [[f32; 7]; 12] = std::array::from_fn(|index| [0., 0., 0.5, 0., 0., 0., index as f32]);
        let buffer = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Default,
        }, Some(bytes)).map_err(js);
        let input = buffer(bytemuck::bytes_of(&inputs), BufferBind::VERTEX)?;
        let mut restart = vec![u16::MAX; 8193];
        restart[8185..].copy_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7]);
        let restart = buffer(bytemuck::cast_slice(&restart), BufferBind::INDEX)?;
        let make = |bytecode: &[u8], semantic| device.create_geometry_shader_with_stream_output(bytecode, &[
            StreamOutputElement { semantic: Some(semantic), semantic_index: 0, first_component: 3,
                components: 1, output_slot: 0 },
        ], &[4], false).map_err(js);
        let null = make(&vertex_bytecode, "COLOR")?;
        let line = make(&modern_shader_bytes::geometry_adjacency_shader(false), "VALUE")?;
        let triangle = make(&modern_shader_bytes::geometry_adjacency_shader(true), "VALUE")?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&input), 28, 0).map_err(js)?;
        let marker = 0x8123_4567;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 80, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let cases: [(_, _, _, &[u16], &[u16]); 5] = [
            (Adjacency::LineList, &line, 8, &[0, 1, 2, 3, 4, 5, 6, 7], &[1, 2, 5, 6]),
            (Adjacency::LineStrip, &line, 5, &[0, 1, 2, 3, 1, 2, 3, 4], &[1, 2, 2, 3]),
            (Adjacency::TriangleList, &triangle, 12, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11], &[0, 2, 4, 6, 8, 10]),
            (Adjacency::TriangleStrip, &triangle, 11, &[0, 1, 2, 6, 4, 3, 2, 5, 6, 8, 4, 0, 4, 2, 6, 9, 8, 7], &[0, 2, 4, 2, 6, 4, 4, 6, 8]),
            (Adjacency::TriangleStrip, &triangle, 8193, &[0, 1, 2, 6, 4, 3, 2, 5, 6, 7, 4, 0], &[0, 2, 4, 2, 6, 4]),
        ];
        for (topology, shader, count, all, interior) in cases {
            context.set_adjacency_topology(Some(topology)).map_err(js)?;
            if context.adjacency_topology() != Some(topology) {
                return Err(js("D3D11 adjacency topology was not retained"));
            }
            for (shader, expected) in [(shader, all), (&null, interior)] {
                let target = buffer(bytemuck::bytes_of(&[marker; 20]), BufferBind::STREAM_OUTPUT)?;
                context.set_geometry_shader(Some(shader)).map_err(js)?;
                context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &target, offset: 0 })]).map_err(js)?;
                if count > 12 {
                    context.set_index_buffer(Some(&restart), IndexWidth::U16, 0).map_err(js)?;
                    context.draw_indexed(renderer, count, 0, 0).map_err(js)?;
                } else {
                    context.draw(renderer, count, 0).map_err(js)?;
                }
                context.set_stream_output_targets(&[]).map_err(js)?;
                context.copy_buffer_with_renderer(renderer, &staging, &target).map_err(js)?;
                let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                let mut words = [marker; 20];
                for (target, value) in words.iter_mut().zip(expected) {
                    *target = f32::from(*value).to_bits();
                }
                if map.bytes().unwrap() != bytemuck::bytes_of(&words) {
                    return Err(js(format!("D3D11 adjacency {topology:?} #{count} ({} inputs): {:x?}", expected.len(), map.bytes().unwrap())));
                }
                map.unmap().map_err(js)?;
            }
        }
        context.set_geometry_shader(None).map_err(js)?;
        context.set_adjacency_topology(Some(Adjacency::TriangleList)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let geometry: [[f32; 7]; 6] = [
            [-1., 1., 0.5, 1., 0., 0., 1.],
            [1., 1., 0.5, 0., 1., 0., 1.],
            [0., 1., 0.5, 1., 0., 0., 1.],
            [1., -1., 0.5, 0., 1., 0., 1.],
            [-1., -1., 0.5, 1., 0., 0., 1.],
            [1., 1., 0.5, 0., 1., 0., 1.],
        ];
        let input = buffer(bytemuck::bytes_of(&geometry), BufferBind::VERTEX)?;
        context.set_vertex_buffer(0, Some(&input), 28, 0).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let color = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
        context.draw(renderer, 6, 0).map_err(js)?;
        context.copy_texture_2d(renderer, &staging, &color).map_err(js)?;
        let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        let row = map.row_pitch() as usize;
        let pixels = map.bytes().unwrap();
        if pixels[row + 4..row + 8] != [255, 0, 0, 255] || pixels[row + 24..row + 28] != [0, 0, 255, 255] {
            return Err(js("D3D11 adjacency rasterization included adjacent vertices"));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_stream_output_queries(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, StreamOutputElement, StreamOutputStatistics, StreamOutputTarget},
            dxgi::{AdapterDesc, Factory},
            graphics::{modern::VertexFormat, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(105)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let bytecode = modern_shader_bytes::geometry_vertex_shader();
        let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
        let layout = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12,
                format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let stream_shader = |code: &[u8]| device.create_geometry_shader_with_stream_output(code, &[
            StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 3,
                components: 1, output_slot: 0 },
        ], &[4], false).map_err(js);
        let null = stream_shader(&bytecode)?;
        let real = stream_shader(&modern_shader_bytes::geometry_point_to_quad_shader(4))?;
        let make = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Default,
        }, Some(bytes)).map_err(js);
        let vertices = [[0f32, 0., 0.5, 1., 0., 0., 1.]; 6];
        let source = make(bytemuck::bytes_of(&vertices), BufferBind::VERTEX)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 24, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let marker = 0xcafe_4321u32;
        let streams = [None, Some(0), Some(1), Some(2), Some(3)];
        for (shader, topology, count, storage_needed) in [
            (&null, Assembly::Triangles, 6, 4),
            (&real, Assembly::Points, 2, 8),
        ] {
            let counters = streams.map(|stream| device.create_stream_output_statistics(stream).unwrap());
            let predicates = streams.map(|stream| device.create_stream_output_overflow_predicate(stream).unwrap());
            let short = make(bytemuck::bytes_of(&[marker; 4]), BufferBind::STREAM_OUTPUT)?;
            let mut deferred = device.create_deferred_context().map_err(js)?;
            deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
            deferred.set_geometry_shader(Some(shader)).map_err(js)?;
            deferred.set_input_layout(Some(&layout)).map_err(js)?;
            deferred.set_topology(Some(topology)).map_err(js)?;
            deferred.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
            deferred.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &short, offset: 0 })]).map_err(js)?;
            for (counter, predicate) in counters.iter().zip(&predicates) {
                deferred.begin_stream_output_statistics(counter).map_err(js)?;
                deferred.begin_occlusion_predicate(predicate).map_err(js)?;
            }
            deferred.draw(count, 0).map_err(js)?;
            deferred.draw(count, 0).map_err(js)?;
            for (counter, predicate) in counters.iter().zip(&predicates) {
                deferred.end_stream_output_statistics(counter).map_err(js)?;
                deferred.end_occlusion_predicate(predicate).map_err(js)?;
            }
            let command = deferred.finish_command_list().map_err(js)?;
            context.execute_command_list(renderer, &command).map_err(js)?;

            let gated = make(bytemuck::bytes_of(&[marker; 6]), BufferBind::STREAM_OUTPUT)?;
            context.set_vertex_shader(Some(&vertex)).map_err(js)?;
            context.set_geometry_shader(Some(&null)).map_err(js)?;
            context.set_input_layout(Some(&layout)).map_err(js)?;
            context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
            context.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &gated, offset: 0 })]).map_err(js)?;
            context.set_predication(Some(&predicates[0]), false).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.set_predication(Some(&predicates[1]), true).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.set_predication(None, false).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &gated).map_err(js)?;
            let mapped = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let one = 1f32.to_bits();
            if mapped.bytes().unwrap() != bytemuck::bytes_of(&[one, one, one, marker, marker, marker]) {
                return Err(js("SO overflow predicate did not gate the GPU before its result was read by the CPU"));
            }
            mapped.unmap().map_err(js)?;
            for (index, (counter, predicate)) in counters.iter().zip(&predicates).enumerate() {
                let expected = if index < 2 {
                    StreamOutputStatistics { primitives_written: 1, primitives_storage_needed: storage_needed }
                } else { StreamOutputStatistics::default() };
                let actual = observe_query(renderer, || context.get_stream_output_statistics_data(counter)).await?;
                let overflow = observe_query(renderer, || context.get_occlusion_predicate_data(predicate)).await?;
                if actual != Some(expected) || overflow != Some(index < 2) {
                    return Err(js(format!("Stream output query {topology:?}, {:?}: {actual:?}/{overflow:?}, expected {expected:?}", streams[index])));
                }
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_geometry_multi_streams(
        &mut self, gpu_packet: bool, maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, StreamOutputElement, StreamOutputStatistics, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(107)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let code = modern_shader_bytes::geometry_multi_stream_shader();
        let element = |stream, name, output_slot| (stream, StreamOutputElement {
            semantic: Some(name), semantic_index: 0, first_component: 3, components: 1, output_slot,
        });
        let declaration = [
            element(3, "VALUE3", 0), element(2, "VALUE2", 1), element(1, "COLOR", 2), element(0, "VALUE0", 3),
        ];
        let geometry = device.create_geometry_shader_with_streams(&code, &declaration, &[], Some(1)).map_err(js)?;
        let capture = gpu_packet.then(|| device.create_geometry_shader_with_streams(&code, &declaration, &[], None))
            .transpose().map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader()).map_err(js)?;
        let vertex_id = gpu_packet.then(|| device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)))
            .transpose().map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let layout = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12,
                format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let make = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Default,
        }, Some(bytes)).map_err(js);
        let source = make(bytemuck::bytes_of(&[0f32; 7]), BufferBind::VERTEX)?;
        let marker = 0x4123_4567u32;
        let targets = (0..4).map(|_| make(bytemuck::bytes_of(&[marker; 4]), BufferBind::STREAM_OUTPUT)).collect::<Result<Vec<_>, _>>()?;
        let bindings: [_; 4] = std::array::from_fn(|slot| Some(StreamOutputTarget {
            buffer: &targets[slot], offset: if slot == 3 { 12 } else { 0 },
        }));
        let staging = device.create_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let color = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let pixels = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_geometry_shader(capture.as_ref().or(Some(&geometry))).map_err(js)?;
        context.set_vertex_shader(vertex_id.as_ref().or(Some(&vertex))).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout((!gpu_packet).then_some(&layout)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        let streams = [None, Some(0), Some(1), Some(2), Some(3)];
        let counts = streams.map(|stream| device.create_stream_output_statistics(stream).unwrap());
        let predicates = streams.map(|stream| device.create_stream_output_overflow_predicate(stream).unwrap());
        let blue = [0., 0., 1., 1.];
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        context.set_stream_output_targets(&bindings).map_err(js)?;
        let readbacks = renderer.statistics().readbacks;
        let map_count = || maps.call0(&JsValue::UNDEFINED);
        let before = map_count()?;
        for (count, predicate) in counts.iter().zip(&predicates) {
            context.begin_stream_output_statistics(count).map_err(js)?;
            context.begin_occlusion_predicate(predicate).map_err(js)?;
        }
        let mut pipeline = None;
        if gpu_packet {
            let arguments = device.create_indirect_buffer(BufferDesc {
                byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
            let view = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
            let compute = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(1)).map_err(js)?;
            context.set_compute_shader(Some(&compute)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            let query = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_pipeline_statistics(&query).map_err(js)?;
            context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await.map_err(js)?;
            context.end_pipeline_statistics(renderer, &query).map_err(js)?;
            pipeline = Some(query);
        } else {
            context.draw(renderer, 1, 0).map_err(js)?;
        }
        for (count, predicate) in counts.iter().zip(&predicates) {
            context.end_stream_output_statistics(renderer, count).map_err(js)?;
            context.end_occlusion_predicate(renderer, predicate).map_err(js)?;
        }
        context.set_stream_output_targets(&[]).map_err(js)?;
        if renderer.statistics().readbacks != readbacks || map_count()? != before {
            return Err(js("Multi-stream output read geometry back to the CPU"));
        }
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        for (gate, draws) in [(None, !gpu_packet), (Some(&predicates[0]), false), (Some(&predicates[4]), true)] {
            if let Some(gate) = gate {
                context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
                context.set_predication(Some(gate), true).map_err(js)?;
                context.draw(renderer, 1, 0).map_err(js)?;
                context.set_predication(None, false).map_err(js)?;
            }
            context.copy_texture_2d(renderer, &pixels, &color).map_err(js)?;
            let map = context.map_texture_2d(renderer, &pixels, 0, 0, MapMode::Read).await.map_err(js)?;
            let pitch = map.row_pitch() as usize;
            let bytes = map.bytes().unwrap();
            let expected = if draws { [0, 255, 0, 255] } else { [0, 0, 255, 255] };
            if bytes[pitch + 24..pitch + 28] != expected || bytes[pitch + 4..pitch + 8] != [0, 0, 255, 255] {
                return Err(js(format!("Multi-stream raster stream/predicate: {:?}, {:?}", &bytes[pitch + 4..pitch + 8], &bytes[pitch + 24..pitch + 28])));
            }
            map.unmap().map_err(js)?;
        }
        let expected = [
            [10f32.to_bits(), 13f32.to_bits(), 16f32.to_bits(), marker],
            [14f32.to_bits(), marker, marker, marker],
            [12f32.to_bits(), marker, marker, marker],
            [marker, marker, marker, 11f32.to_bits()],
        ];
        for (buffer, expected) in targets.iter().zip(expected) {
            context.copy_buffer_with_renderer(renderer, &staging, buffer).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Multi-stream output vertex order: {:x?}", map.bytes().unwrap())));
            }
            map.unmap().map_err(js)?;
        }
        if let Some(pipeline) = pipeline {
            let actual = observe_query(renderer, || context.get_pipeline_statistics(&pipeline)).await?;
            if actual.is_none_or(|s| s.ia_vertices != 1 || s.gs_invocations != 1 || s.gs_primitives != 7) {
                return Err(js(format!("Multi-stream geometry counters: {actual:?}")));
            }
        }
        for (index, (written, needed)) in [(6, 7), (1, 2), (1, 1), (1, 1), (3, 3)].into_iter().enumerate() {
            let actual = observe_query(renderer, || context.get_stream_output_statistics_data(&counts[index])).await?;
            let overflow = observe_query(renderer, || context.get_occlusion_predicate_data(&predicates[index])).await?;
            if actual != Some(StreamOutputStatistics { primitives_written: written, primitives_storage_needed: needed })
                || overflow != Some(index < 2) {
                return Err(js(format!("Multi-stream counts for {:?}: {actual:?}/{overflow:?}", streams[index])));
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_stream_output_overflow_append(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                STREAM_OUTPUT_APPEND, StreamOutputElement, StreamOutputStatistics,
                StreamOutputTarget,
            },
            graphics::programmable::Assembly,
        };
        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(103)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let value = 37u32;
        let source = modern_shader_bytes::stream_output_format_shader([[value; 4]; 3]);
        let vertex = device.create_vertex_shader(&source).map_err(js)?;
        let element = StreamOutputElement {
            semantic: Some("UINT"),
            semantic_index: 0,
            first_component: 0,
            components: 1,
            output_slot: 0,
        };
        let wide = device
            .create_geometry_shader_with_stream_output(&source, &[element], &[16], false)
            .map_err(js)?;
        let narrow = device
            .create_geometry_shader_with_stream_output(&source, &[element], &[4], false)
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;

        let initial = [0x75757575u32; 6];
        let output = device
            .create_buffer(
                BufferDesc {
                    byte_width: 24,
                    bind: BufferBind::STREAM_OUTPUT,
                    usage: BufferUsage::Default,
                },
                Some(bytemuck::bytes_of(&initial)),
            )
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 24,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let make_packet = |renderer: &mut Renderer, vertices| {
            let packet = device
                .create_indirect_buffer(
                    BufferDesc {
                        byte_width: 16,
                        bind: BufferBind::UNORDERED_ACCESS,
                        usage: BufferUsage::Default,
                    },
                    Some(BufferLayout::Structured { stride: 4 }),
                    Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
                )
                .map_err(js)?;
            let view = device
                .create_buffer_unordered_access_view(&packet, 0..1)
                .map_err(js)?;
            let shader = device
                .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(vertices))
                .map_err(js)?;
            context.set_compute_shader(Some(&shader)).map_err(js)?;
            context
                .set_compute_unordered_access_view(0, Some(&view))
                .map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context
                .set_compute_unordered_access_view(0, None)
                .map_err(js)?;
            Ok::<_, JsValue>(packet)
        };
        let packets = [make_packet(renderer, 1)?, make_packet(renderer, 2)?];
        let draw = |renderer: &mut Renderer, count, opaque| {
            if opaque {
                context.draw_instanced_indirect(renderer, &packets[count as usize - 1], 0)
            } else {
                context.draw(renderer, count, 0)
            }
            .map_err(js)
        };
        let bind = |offset| {
            context
                .set_stream_output_targets(&[Some(StreamOutputTarget {
                    buffer: &output,
                    offset,
                })])
                .map_err(js)
        };
        let map_count = || {
            maps.call0(&JsValue::UNDEFINED)
                .map(|count| count.as_f64().unwrap())
        };

        for (wide_opaque, narrow_opaque) in
            [(false, false), (true, true), (false, true), (true, false)]
        {
            for (offset, count, overflowed) in [(0, 2, true), (12, 1, true), (0, 1, false)] {
                let label = format!(
                    "SO wide opaque={wide_opaque}, narrow opaque={narrow_opaque}, offset={offset}, count={count}"
                );
                context
                    .update_buffer(&output, bytemuck::bytes_of(&initial))
                    .map_err(js)?;
                context.set_geometry_shader(Some(&wide)).map_err(js)?;
                bind(offset)?;
                let before = map_count()?;
                let reads = renderer.statistics().readbacks;
                draw(renderer, count, wide_opaque)?;
                context.set_stream_output_targets(&[]).map_err(js)?;
                context.set_geometry_shader(Some(&narrow)).map_err(js)?;
                bind(STREAM_OUTPUT_APPEND)?;
                let stats = device
                    .create_stream_output_statistics(Some(0))
                    .map_err(js)?;
                context.begin_stream_output_statistics(&stats).map_err(js)?;
                draw(renderer, 1, narrow_opaque)?;
                context
                    .end_stream_output_statistics(renderer, &stats)
                    .map_err(js)?;
                bind(20)?;
                draw(renderer, 1, narrow_opaque)?;
                renderer.wait().await.map_err(js)?;
                if renderer.statistics().readbacks != reads || map_count()? != before {
                    return Err(js(format!(
                        "{label}: stream output mapped its cursor or arguments"
                    )));
                }
                let measured = observe_query(renderer, || {
                    context.get_stream_output_statistics_data(&stats)
                })
                .await?;
                let expected = StreamOutputStatistics {
                    primitives_written: u64::from(!overflowed),
                    primitives_storage_needed: 1,
                };
                if measured != Some(expected) {
                    return Err(js(format!(
                        "{label}: append after overflow={overflowed} gave {measured:?}, expected {expected:?}"
                    )));
                }
                context
                    .copy_buffer_with_renderer(renderer, &staging, &output)
                    .map_err(js)?;
                let map = context
                    .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                    .await
                    .map_err(js)?;
                let mut expected = initial;
                if offset == 0 {
                    expected[0] = value;
                }
                if !overflowed {
                    expected[4] = value;
                }
                expected[5] = value;
                if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                    return Err(js(format!(
                        "{label}: changed the wrong stream output bytes: {:?}",
                        map.bytes()
                    )));
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}


#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_wide_stream_output(&mut self, maps: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                StreamOutputElement, StreamOutputTarget},
            graphics::programmable::Assembly,
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(207)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let registers = 17;
        let bytes = registers * 16 + 4;
        let declaration: Vec<_> = (0..2).flat_map(|stream| {
            (0..registers).map(move |register| (stream, StreamOutputElement {
                semantic: Some("VALUE"), semantic_index: register, first_component: 0,
                components: 4, output_slot: stream,
            }))
        }).collect();
        let geometry = device.create_geometry_shader_with_streams(
            &modern_shader_bytes::wide_multistream_geometry_shader(registers),
            &declaration, &[bytes - 4; 2], None,
        ).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        let initial = vec![u32::MAX; bytes as usize / 4];
        let create = || device.create_buffer(BufferDesc {
            byte_width: bytes, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        }, Some(bytemuck::cast_slice(&initial))).map_err(js);
        let targets = [create()?, create()?];
        let bindings = targets.each_ref().map(|buffer| Some(StreamOutputTarget { buffer, offset: 4 }));
        context.set_stream_output_targets(&bindings).map_err(js)?;
        let arguments = device.create_indirect_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
        let compute = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(1)).map_err(js)?;
        context.set_compute_shader(Some(&compute)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED);
        let before = map_count()?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await.map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if map_count()? != before || renderer.statistics().readbacks != reads {
            return Err(js("Wide stream output mapped the indirect packet"));
        }
        context.set_stream_output_targets(&[]).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: bytes, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for (stream, target) in targets.iter().enumerate() {
            context.copy_buffer_with_renderer(renderer, &staging, target).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let mut expected = vec![u32::MAX];
            expected.extend((1..=registers * 4).map(|word| stream as u32 * 1000 + word));
            if map.bytes().unwrap() != bytemuck::cast_slice::<_, u8>(&expected) {
                return Err(js(format!("Wide stream {stream} did not capture its complete declaration")));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_paged_stream_output(
        &mut self, maps: &js_sys::Function, pages: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                StreamOutputElement, StreamOutputTarget},
            graphics::programmable::Assembly,
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(208)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex_code = modern_shader_bytes::terminal_vertex_id_patch_input(0);
        let vertex = device.create_vertex_shader(&vertex_code).map_err(js)?;
        let element = |semantic, first_component, output_slot| StreamOutputElement {
            semantic, semantic_index: 0, first_component, components: 1, output_slot,
        };
        let geometry = device.create_geometry_shader_with_stream_output(&vertex_code, &[
            element(Some("COLOR"), 1, 0), element(None, 0, 0),
            element(Some("SV_Position"), 3, 0), element(Some("SV_Position"), 2, 1),
        ], &[16, 4], false).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        let boundary = 16 * 1024 * 1024 - 256;
        let size = 132 * 1024 * 1024;
        let marker = 0x43aa_4422u32;
        let make = |bytes: &[u32]| device.create_buffer(BufferDesc {
            byte_width: size_of_val(bytes) as u32,
            bind: BufferBind::STREAM_OUTPUT,
            usage: BufferUsage::Default,
        }, Some(bytemuck::cast_slice(bytes))).map_err(js);
        let target = device.create_buffer(BufferDesc {
            byte_width: size, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        }, None).map_err(js)?;
        let direct = make(&[marker; 16])?;
        let initial = make(&[marker; 16])?;
        context.copy_buffer_region_with_renderer(renderer, &target, boundary - 8, &initial, 0..64).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 64, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let arguments = device.create_indirect_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
        let so = [
            Some(StreamOutputTarget { buffer: &target, offset: boundary - 4 }),
            Some(StreamOutputTarget { buffer: &direct, offset: 0 }),
        ];
        let maps = || maps.call0(&JsValue::UNDEFINED);
        for count in [0u32, 2] {
            let compute = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(count)).map_err(js)?;
            context.set_compute_shader(Some(&compute)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            context.set_stream_output_targets(&so).map_err(js)?;
            let statistics = device.create_stream_output_statistics(Some(0)).map_err(js)?;
            context.begin_stream_output_statistics(&statistics).map_err(js)?;
            let before = maps()?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await.map_err(js)?;
            context.end_stream_output_statistics(renderer, &statistics).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if maps()? != before || renderer.statistics().readbacks != reads {
                return Err(js("Paged stream output mapped its indirect packet or progress"));
            }
            context.set_stream_output_targets(&[]).map_err(js)?;
            for (buffer, start, large) in [(&target, boundary - 8, true), (&direct, 0, false)] {
                context.copy_buffer_region_with_renderer(renderer, &staging, 0, buffer, start..start + 64).map_err(js)?;
                let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                let mut expected = [marker; 16];
                if count != 0 {
                    if large {
                        for word in [1, 3, 5, 7] { expected[word] = 1.0f32.to_bits(); }
                    } else {
                        expected[0] = 0.5f32.to_bits();
                        expected[1] = 0.5f32.to_bits();
                    }
                }
                if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                    return Err(js(format!("Stream output page preservation, large={large}, count={count}: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            let counters = observe_query(renderer, || context.get_stream_output_statistics_data(&statistics)).await?;
            if counters.is_none_or(|s| s.primitives_written != u64::from(count) || s.primitives_storage_needed != u64::from(count)) {
                return Err(js(format!("Paged stream output counters: {counters:?}")));
            }
        }
        let allocations = pages.call0(&JsValue::UNDEFINED)?.as_f64();
        if allocations != Some(1.) {
            return Err(js(format!("Paged stream output expected one writable texture, observed {allocations:?}")));
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_finite_large_stream_output(
        &mut self,
        window: u32,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, MapMode,
                STREAM_OUTPUT_APPEND, StreamOutputElement, StreamOutputStatistics,
                StreamOutputTarget,
            },
            graphics::programmable::Assembly,
        };
        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(237)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let values = [17u32, 31, 0, 0];
        let source = modern_shader_bytes::stream_output_format_shader([values; 3]);
        let vertex = device.create_vertex_shader(&source).map_err(js)?;
        let gap = StreamOutputElement {
            semantic: None,
            semantic_index: 0,
            first_component: 0,
            components: 1,
            output_slot: 0,
        };
        let geometry = device
            .create_geometry_shader_with_stream_output(
                &source,
                &[
                    gap,
                    StreamOutputElement {
                        semantic: Some("UINT"),
                        components: 2,
                        ..gap
                    },
                ],
                &[16],
                false,
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;

        let target = device
            .create_buffer(
                BufferDesc {
                    byte_width: window + 128,
                    bind: BufferBind::STREAM_OUTPUT,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let initial = [0x75757575u32; 16];
        let guard = window - 16;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        context
            .update_buffer_region(renderer, &target, guard, bytemuck::bytes_of(&initial))
            .map_err(js)?;
        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                },
                None,
                Some(bytemuck::bytes_of(&[1u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let bind = |offset| {
            context
                .set_stream_output_targets(&[Some(StreamOutputTarget {
                    buffer: &target,
                    offset,
                })])
                .map_err(js)
        };
        bind(window - 8)?;
        let statistics = device
            .create_stream_output_statistics(Some(0))
            .map_err(js)?;
        let map_count = || {
            maps.call0(&JsValue::UNDEFINED)
                .map(|count| count.as_f64().unwrap())
        };
        let maps_before = map_count()?;
        let reads = renderer.statistics().readbacks;
        context
            .begin_stream_output_statistics(&statistics)
            .map_err(js)?;
        context
            .draw(renderer, 2, 0)
            .map_err(|error| js(format!("Finite large stream output: {error:?}")))?;
        context.set_stream_output_targets(&[]).map_err(js)?;
        bind(STREAM_OUTPUT_APPEND)?;
        context
            .draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("CPU-known indirect large stream output: {error:?}")))?;
        context
            .end_stream_output_statistics(renderer, &statistics)
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if map_count()? != maps_before || renderer.statistics().readbacks != reads {
            return Err(js("Large stream output read back cursor or arguments"));
        }

        let counted = observe_query(renderer, || {
            context.get_stream_output_statistics_data(&statistics)
        })
        .await?;
        if counted
            != Some(StreamOutputStatistics {
                primitives_written: 3,
                primitives_storage_needed: 3,
            })
        {
            return Err(js(format!(
                "Large stream output query did not count each vertex once: {counted:?}"
            )));
        }
        context
            .copy_buffer_region_with_renderer(renderer, &staging, 0, &target, guard..guard + 64)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let mut expected = initial;
        for vertex in [3, 7, 11] {
            expected[vertex..vertex + 2].copy_from_slice(&values[..2]);
        }
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "Finite stream output crossed the window incorrectly: {:?}",
                map.bytes()
            )));
        }
        map.unmap().map_err(js)?;
        let explicit_maps = map_count()? - maps_before;
        let explicit_buffers = renderer.statistics().readbacks - reads;
        if explicit_maps != 2. || explicit_buffers != 1 {
            return Err(js(format!(
                "Expected two explicit maps and one buffer readback, got {explicit_maps} and {explicit_buffers}",
            )));
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_paged_stream_output_indices(
        &mut self, maps: &js_sys::Function, pages: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                StreamOutputElement, StreamOutputTarget},
            graphics::programmable::{Assembly, IndexWidth},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(209)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex_code = modern_shader_bytes::terminal_vertex_id_patch_input(0);
        let vertex = device.create_vertex_shader(&vertex_code).map_err(js)?;
        let geometry = device.create_geometry_shader_with_stream_output(&vertex_code, &[
            StreamOutputElement { semantic: Some("SV_Position"), semantic_index: 0,
                first_component: 0, components: 1, output_slot: 0 },
        ], &[4], false).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        let info = |byte_width, bind| BufferDesc { byte_width, bind, usage: BufferUsage::Default };
        let indices = device.create_buffer(info(132 * 1024 * 1024, BufferBind::INDEX), None).map_err(js)?;
        let values = device.create_buffer(info(4, BufferBind::INDEX),
            Some(bytemuck::bytes_of(&[1u16, 2]))).map_err(js)?;
        let start = 128 * 1024 * 1024;
        context.copy_buffer_region_with_renderer(renderer, &indices, start, &values, 0..4).map_err(js)?;
        context.set_index_buffer(Some(&indices), IndexWidth::U16, 0).map_err(js)?;
        let target = device.create_buffer(info(16, BufferBind::STREAM_OUTPUT), None).map_err(js)?;
        context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &target, offset: 4 })]).map_err(js)?;
        let arguments = device.create_indirect_buffer(info(20, BufferBind::UNORDERED_ACCESS),
            Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, start / 2, 0, 0]))).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
        let compute = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(2)).map_err(js)?;
        context.set_compute_shader(Some(&compute)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let before = maps.call0(&JsValue::UNDEFINED)?;
        let reads = renderer.statistics().readbacks;
        context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 0).await.map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if maps.call0(&JsValue::UNDEFINED)? != before || renderer.statistics().readbacks != reads {
            return Err(js("Stream output read back its paged index inputs"));
        }
        let allocations = pages.call0(&JsValue::UNDEFINED)?.as_f64();
        if allocations != Some(1.) {
            return Err(js(format!("Paged stream output indices expected one input texture, saw {allocations:?}")));
        }
        context.set_stream_output_targets(&[]).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &target).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&[0f32, 0.5, -0.5, 0.]) {
            return Err(js(format!("Stream output fetched incorrect paged indices: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}
