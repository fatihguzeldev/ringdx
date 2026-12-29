#[wasm_bindgen]
impl Probe {
    pub async fn verify_geometry_gpu_indirect(
        &mut self,
        submissions: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                Adjacency, BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                MapMode, STREAM_OUTPUT_APPEND, StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{Cull, StreamOutputStatistics, modern::Viewport, programmable::Assembly},
        };

        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(99)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 8,
            height: 8,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let readback = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_geometry_input(
                4096,
            ))
            .map_err(js)?;
        let geometry = device
            .create_geometry_shader(&modern_shader_bytes::geometry_point_to_quad_shader(128))
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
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
        let make_arguments = |count, first_vertex, first_instance| {
            device
                .create_indirect_buffer(
                    BufferDesc {
                        byte_width: 20,
                        bind: BufferBind::UNORDERED_ACCESS,
                        usage: BufferUsage::Default,
                    },
                    Some(BufferLayout::Structured { stride: 4 }),
                    Some(bytemuck::bytes_of(&[
                        0xdeadbeefu32,
                        count,
                        1,
                        first_vertex,
                        first_instance,
                    ])),
                )
                .map_err(js)
        };
        let ordinary = make_arguments(0, 17, 9)?;
        let opaque_extent = make_arguments(0, u32::MAX, u32::MAX)?;
        let known_extent = make_arguments(4097, u32::MAX, u32::MAX)?;
        for (arguments, delta, reused, asynchronous, expected) in [
            (&ordinary, Some(4097), false, false, [0, 255, 0, 255]),
            (&ordinary, None, true, false, [0, 255, 0, 255]),
            (&ordinary, Some(u32::MAX), false, true, [0, 0, 255, 255]),
            (&opaque_extent, Some(4097), false, false, [0, 255, 0, 255]),
            (&known_extent, None, false, false, [0, 255, 0, 255]),
        ] {
            if let Some(delta) = delta {
                let count = device
                    .create_buffer_unordered_access_view(arguments, 1..2)
                    .map_err(js)?;
                let producer = device
                    .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(delta))
                    .map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context
                    .set_compute_unordered_access_view(0, Some(&count))
                    .map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context
                    .set_compute_unordered_access_view(0, None)
                    .map_err(js)?;
            }
            context
                .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
                .map_err(js)?;
            let reads = renderer.statistics().readbacks;
            let before = submissions.call0(&JsValue::UNDEFINED)?.as_f64();
            if asynchronous {
                context
                    .draw_instanced_indirect_with_readback(renderer, arguments, 4)
                    .await
            } else {
                context.draw_instanced_indirect(renderer, arguments, 4)
            }
            .map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Geometry mapped GPU-written arguments"));
            }
            if reused && submissions.call0(&JsValue::UNDEFINED)?.as_f64() != before {
                return Err(js(
                    "Geometry submitted another argument pass for the same buffer revision",
                ));
            }
            context
                .copy_texture_2d(renderer, &readback, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let offset = 5 * map.row_pitch() as usize + 3 * 4;
            let actual = &map.bytes().unwrap()[offset..offset + 4];
            if actual != expected {
                return Err(js(format!(
                    "Indirect geometry pixel {actual:?}, expected {expected:?}"
                )));
            }
            map.unmap().map_err(js)?;
        }

        let blue = [0., 0., 1., 1.];
        let solid = device
            .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.]))
            .map_err(js)?;
        context.set_pixel_shader(Some(&solid)).map_err(js)?;
        for (topology, adjacency, [kind, corners, corner, terminal, count, removed]) in [
            (Some(Assembly::Lines), None, [2, 2, 0, 8192, 8194, 1]),
            (Some(Assembly::LineStrip), None, [2, 2, 1, 4097, 4098, 1]),
            (Some(Assembly::Triangles), None, [3, 3, 2, 12290, 12291, 1]),
            (Some(Assembly::TriangleStrip), None, [3, 3, 2, 4098, 4099, 1]),
            (None, Some(Adjacency::LineList), [6, 4, 3, 16387, 16388, 1]),
            (None, Some(Adjacency::LineStrip), [6, 4, 3, 4098, 4099, 1]),
            (None, Some(Adjacency::TriangleList), [7, 6, 5, 24581, 24582, 1]),
            // The odd trailing vertex does not feed the final, complete adjacency primitive.
            (None, Some(Adjacency::TriangleStrip), [7, 6, 3, 8197, 8199, 2]),
        ] {
            let vertex = device.create_vertex_shader(
                &modern_shader_bytes::terminal_vertex_id_geometry_input(terminal),
            ).map_err(js)?;
            let geometry = device.create_geometry_shader(
                &modern_shader_bytes::geometry_input_corner_shader(kind, corners, corner),
            ).map_err(js)?;
            context.set_vertex_shader(Some(&vertex)).map_err(js)?;
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            if let Some(adjacency) = adjacency {
                context.set_adjacency_topology(Some(adjacency)).map_err(js)?;
            } else {
                context.set_topology(topology).map_err(js)?;
            }
            let arguments = make_arguments(0, u32::MAX, u32::MAX)?;
            let count_view = device.create_buffer_unordered_access_view(&arguments, 1..2).map_err(js)?;
            for (delta, visible) in [(count, true), (0u32.wrapping_sub(removed), false)] {
                let producer = device.create_compute_shader(
                    &modern_shader_bytes::compute_add_structured_word(delta),
                ).map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&count_view)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                context.draw_instanced_indirect(renderer, &arguments, 4).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Geometry IA expansion read back its arguments"));
                }
                context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
                let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
                let pitch = map.row_pitch() as usize;
                let found = map.bytes().unwrap().chunks(pitch).take(8)
                    .flat_map(|row| row[..32].chunks_exact(4))
                    .any(|pixel| pixel == [0, 255, 0, 255]);
                map.unmap().map_err(js)?;
                if found != visible {
                    return Err(js(format!("Indirect geometry lost or duplicated terminal input ({topology:?}, {adjacency:?}, {visible})")));
                }
            }
        }

        let stream_shader = device.create_geometry_shader_with_stream_output(
            &modern_shader_bytes::geometry_line_system_ids_shader(),
            &[StreamOutputElement { semantic: Some("VALUE"), semantic_index: 0, first_component: 0,
                components: 4, output_slot: 0 }],
            &[16],
            false,
        ).map_err(js)?;
        let vertex = device.create_vertex_shader(
            &modern_shader_bytes::terminal_vertex_id_geometry_input(2),
        ).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&stream_shader)).map_err(js)?;
        context.set_topology(Some(Assembly::Lines)).map_err(js)?;
        let untouched = 0xa5a5_a5a5u32;
        let feedback = device.create_buffer(BufferDesc {
            byte_width: 64,
            bind: BufferBind::VERTEX | BufferBind::STREAM_OUTPUT,
            usage: BufferUsage::Default,
        }, Some(bytemuck::bytes_of(&[untouched; 16]))).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 64,
            bind: BufferBind(0),
            usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 16 })]).map_err(js)?;
        let arguments = make_arguments(0, 17, 9)?;
        let count_view = device.create_buffer_unordered_access_view(&arguments, 1..2).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(8196)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count_view)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let statistics = device.create_stream_output_statistics(None).map_err(js)?;
        let overflow = device.create_stream_output_overflow_predicate(None).map_err(js)?;
        context.begin_stream_output_statistics(&statistics).map_err(js)?;
        context.begin_occlusion_predicate(&overflow).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect(renderer, &arguments, 4)
            .map_err(|error| js(format!("Opaque stream output draw: {error:?}")))?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Indirect stream output read back GPU control data"));
        }
        context.end_stream_output_statistics(renderer, &statistics).map_err(js)?;
        context.end_occlusion_predicate(renderer, &overflow).map_err(js)?;
        context.set_stream_output_targets(&[Some(StreamOutputTarget {
            buffer: &feedback, offset: STREAM_OUTPUT_APPEND,
        })]).map_err(js)?;

        // The consumer uses GPU state before the application observes either result.
        let reads = renderer.statistics().readbacks;
        context.set_predication(Some(&overflow), true)
            .map_err(|error| js(format!("Stream-output overflow predication: {error:?}")))?;
        context.draw_instanced_indirect(renderer, &arguments, 4)
            .map_err(|error| js(format!("Predicated stream output draw: {error:?}")))?;
        context.set_predication(None, false).map_err(js)?;
        context.set_stream_output_targets(&[]).map_err(js)?;
        context.set_vertex_buffer(0, Some(&feedback), 16, 16).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        context.draw_auto(renderer)
            .map_err(|error| js(format!("DrawAuto from the indirect stream-output cursor: {error:?}")))?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Predicated stream output or DrawAuto read back GPU control data"));
        }
        context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let expected = [
            untouched, untouched, untouched, untouched,
            0, 0, 0, 0,
            0, 1, 0, 0,
            1, 0, 0, 0,
        ];
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Opaque stream output wrote the wrong ordered prefix: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let measured = observe_query(renderer, || context.get_stream_output_statistics_data(&statistics)).await?;
        let overflowed = observe_query(renderer, || context.get_occlusion_predicate_data(&overflow)).await?;
        if measured != Some(StreamOutputStatistics {
            primitives_written: 3, primitives_storage_needed: 8196,
        }) || overflowed != Some(true) {
            return Err(js(format!("Opaque stream output measured {measured:?} and overflow {overflowed:?}")));
        }
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        let offset = 5 * map.row_pitch() as usize + 3 * 4;
        if map.bytes().unwrap()[offset..offset + 4] != [0, 255, 0, 255] {
            return Err(js("DrawAuto did not consume the GPU-authored stream output cursor"));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn verify_gpu_indexed_stream_output(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{Adjacency, BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess,
                MapMode, StreamOutputElement, StreamOutputTarget},
            graphics::{PipelineStatistics, StreamOutputStatistics, programmable::{Assembly, IndexWidth}},
        };

        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(166)]).map_err(js)?;
        let device = geometry_device(&factory, renderer)?;
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_geometry_input(0)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        let untouched = 0xcdef_ab89u32;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for (adjacency, [first, second, primitives], format) in [
            (false, [2, 4097, 4097], IndexWidth::U16),
            (true, [7, 4098, 2048], IndexWidth::U32),
        ] {
            let geometry = device.create_geometry_shader_with_stream_output(
                &if adjacency { modern_shader_bytes::geometry_triangle_adjacency_system_ids_shader() }
                    else { modern_shader_bytes::geometry_line_system_ids_shader() },
                &[StreamOutputElement { semantic: Some("VALUE"), semantic_index: 0,
                    first_component: 0, components: 4, output_slot: 0 }],
                &[16], false,
            ).map_err(js)?;
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            if adjacency {
                context.set_adjacency_topology(Some(Adjacency::TriangleStrip)).map_err(js)?;
            } else {
                context.set_topology(Some(Assembly::LineStrip)).map_err(js)?;
            }
            let cut = if format == IndexWidth::U16 { u32::from(u16::MAX) } else { u32::MAX };
            let mut values = vec![0u32; 3];
            values.extend(0..first);
            values.push(cut);
            values.extend(0..second);
            values.extend([cut, 0]);
            let (bytes, width) = if format == IndexWidth::U16 {
                (values.iter().flat_map(|v| (*v as u16).to_le_bytes()).collect::<Vec<_>>(), 2)
            } else {
                (bytemuck::cast_slice(&values).to_vec(), 4)
            };
            let index = device.create_buffer(BufferDesc {
                byte_width: bytes.len() as u32, bind: BufferBind::INDEX, usage: BufferUsage::Immutable,
            }, Some(&bytes)).map_err(js)?;
            context.set_index_buffer(Some(&index), format, width).map_err(js)?;
            let arguments = device.create_indirect_buffer(
                BufferDesc { byte_width: 24, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0x1234_5678u32, 0, 1, 2, (-3i32) as u32, 11])),
            ).map_err(js)?;
            let count_view = device.create_buffer_unordered_access_view(&arguments, 1..2).map_err(js)?;
            for (delta, [vertices, assembled]) in [
                (first + second + 3, [first + second + 1, primitives]),
                (0u32.wrapping_sub(second + 2), [first, 1]),
                (0u32.wrapping_sub(first), [1, 0]),
            ] {
                let needed = assembled * 2;
                let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(delta)).map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&count_view)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                let feedback = device.create_buffer(BufferDesc {
                    byte_width: 48, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
                }, Some(bytemuck::bytes_of(&[untouched; 12]))).map_err(js)?;
                context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
                let query = device.create_stream_output_statistics(Some(0)).map_err(js)?;
                let pipeline = device.create_pipeline_statistics_query().map_err(js)?;
                context.begin_stream_output_statistics(&query).map_err(js)?;
                context.begin_pipeline_statistics(&pipeline).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                context.draw_indexed_instanced_indirect(renderer, &arguments, 4).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Indexed stream output read back GPU argument data"));
                }
                context.end_stream_output_statistics(renderer, &query).map_err(js)?;
                context.end_pipeline_statistics(renderer, &pipeline).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Ending GPU stream output queries triggered a hidden map"));
                }
                context.set_stream_output_targets(&[]).map_err(js)?;
                context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
                let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                let mut expected = [untouched; 12];
                if needed != 0 { expected[..8].copy_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0]); }
                if needed > 2 { expected[8..].copy_from_slice(&[1, 0, 0, 0]); }
                if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                    return Err(js(format!("Indexed stream output lost primitive order across a restart: {format:?}, {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
                let measured = observe_query(renderer, || context.get_stream_output_statistics_data(&query)).await?;
                let expected = StreamOutputStatistics { primitives_written: u64::from(needed.min(3)),
                    primitives_storage_needed: u64::from(needed) };
                if measured != Some(expected) {
                    return Err(js(format!("Indexed stream output statistics {format:?} {measured:?}, expected {expected:?}")));
                }
                let measured = observe_query(renderer, || context.get_pipeline_statistics(&pipeline)).await?;
                let expected = PipelineStatistics {
                    ia_vertices: u64::from(vertices),
                    ia_primitives: u64::from(assembled),
                    vs_invocations: u64::from(assembled) * if adjacency { 6 } else { 2 },
                    gs_invocations: u64::from(needed),
                    gs_primitives: u64::from(needed),
                    ..Default::default()
                };
                if measured != Some(expected) {
                    return Err(js(format!("Indexed stream pipeline statistics {format:?} {measured:?}, expected {expected:?}")));
                }
                if needed > 2 {
                    context.begin_stream_output_statistics(&query).map_err(js)?;
                    let reads = renderer.statistics().readbacks;
                    context.draw_indexed_instanced_indirect(renderer, &arguments, 4).map_err(js)?;
                    context.end_stream_output_statistics(renderer, &query).map_err(js)?;
                    if renderer.statistics().readbacks != reads {
                        return Err(js("Unbound stream output triggered a hidden map"));
                    }
                    let measured = observe_query(renderer, || context.get_stream_output_statistics_data(&query)).await?;
                    let expected = StreamOutputStatistics {
                        primitives_written: 0,
                        primitives_storage_needed: u64::from(needed),
                    };
                    if measured != Some(expected) {
                        return Err(js(format!("Unbound stream output statistics {format:?} {measured:?}, expected {expected:?}")));
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn verify_gpu_geometry_stream_constants(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                MapMode, StreamOutputElement, StreamOutputTarget},
            graphics::{PipelineStatistics, programmable::Assembly},
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(167)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::constant_vertex_to_geometry_shader()).map_err(js)?;
        let geometry = device.create_geometry_shader_with_stream_output(
            &modern_shader_bytes::constant_geometry_shader(),
            &[StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0,
                first_component: 0, components: 4, output_slot: 0 }],
            &[16], false,
        ).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        let constant = |data: [f32; 4]| {
            device.create_buffer(BufferDesc {
                byte_width: 16, bind: BufferBind::CONSTANT, usage: BufferUsage::Immutable,
            }, Some(bytemuck::bytes_of(&data))).map_err(js)
        };
        let red = constant([1. / 32., 0., 0., 0.])?;
        let blue = constant([0., 0., 1. / 16., 0.])?;
        for slot in 0..14 {
            context.set_constant_buffer(ShaderStage::Vertex, slot, Some(&red)).map_err(js)?;
            if slot != 12 {
                context.set_geometry_constant_buffer(slot, Some(&blue)).map_err(js)?;
            }
        }
        let staging = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let feedback = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        }, None).map_err(js)?;
        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
        let fill = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&fill)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        for (slot, set, expected) in [(12, Some(&blue), 14. / 16.), (2, None, 13. / 16.)] {
            context.set_geometry_constant_buffer(slot, set).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
            let pipeline = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_pipeline_statistics(&pipeline).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &packet, 0).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Stream output with 28 stage constants mapped the GPU packet"));
            }
            context.end_pipeline_statistics(renderer, &pipeline).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let expected: [[f32; 4]; 3] = [[14. / 32., 0., expected, 0.]; 3];
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Stream output stage constants: {:?}, expected {expected:?}",
                    bytemuck::cast_slice::<_, f32>(map.bytes().unwrap()))));
            }
            map.unmap().map_err(js)?;
            let measured = observe_query(renderer, || context.get_pipeline_statistics(&pipeline)).await?;
            let expected = PipelineStatistics {
                ia_vertices: 3, ia_primitives: 1, vs_invocations: 3, gs_invocations: 1, gs_primitives: 1,
                ..Default::default()
            };
            if measured != Some(expected) {
                return Err(js(format!("Nonindexed stream pipeline statistics {measured:?}, expected {expected:?}")));
            }
        }
        Ok(())
    }

    pub async fn verify_gpu_geometry_resident_raster(
        &mut self, attributes: bool, tessellated: bool, stream_output: bool, capture_only: bool,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::{Assembly, IndexWidth}},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(168)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let visible_primitive = if tessellated { 2 } else { 1 };
        let modulates_color = attributes && tessellated && stream_output;
        let vertex = device.create_vertex_shader(&if modulates_color {
            modern_shader_bytes::constant_vertex_shader()
        } else if attributes {
            modern_shader_bytes::geometry_vertex_shader()
        } else {
            modern_shader_bytes::terminal_vertex_id_patch_input(visible_primitive)
        }).map_err(js)?;
        if modulates_color {
            let scale = device.create_buffer(BufferDesc { byte_width: 16, bind: BufferBind::CONSTANT,
                usage: BufferUsage::Immutable }, Some(bytemuck::bytes_of(&[1f32, 0.5, 1., 1.]))).map_err(js)?;
            context.set_constant_buffer(ringdx::shaders::ShaderStage::Vertex, 1, Some(&scale)).map_err(js)?;
        }
        let geometry_code = modern_shader_bytes::constant_geometry_shader();
        let color_output = StreamOutputElement {
            semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 4, output_slot: 0,
        };
        let geometry = if stream_output {
            device.create_geometry_shader_with_stream_output(&geometry_code, &[color_output], &[16], !capture_only)
        } else {
            device.create_geometry_shader(&geometry_code)
        }.map_err(js)?;
        let unbound_geometry = stream_output.then(|| device.create_geometry_shader_with_stream_output(
            &geometry_code, &[color_output, StreamOutputElement {
                semantic: Some("SV_Position"), output_slot: 1, ..color_output
            }], &[16, 16], !capture_only,
        )).transpose().map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        if attributes {
            let layout = device.create_input_layout_with_step_rates(&[
                InputElement { semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float3,
                    slot: 0, offset: 0, per_instance: false },
                InputElement { semantic: "COLOR", semantic_index: 0, format: VertexFormat::Float4,
                    slot: 1, offset: 0, per_instance: true },
            ], &[0, 2], &vertex).map_err(js)?;
            context.set_input_layout(Some(&layout)).map_err(js)?;
            let mut positions = vec![[4f32, 0., 0.5]; visible_primitive as usize * 3];
            positions.extend([[-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [-0.5, 0.5, 0.5]]);
            let colors = [[1f32, 0., 0., 1.], [0., 1., 0., 1.]];
            for (slot, stride, bytes) in [(0, 12, bytemuck::cast_slice(&positions)), (1, 16, bytemuck::bytes_of(&colors))] {
                let stream = device.create_buffer(BufferDesc { byte_width: bytes.len() as u32,
                    bind: BufferBind::VERTEX, usage: BufferUsage::Default }, Some(bytes)).map_err(js)?;
                context.set_vertex_buffer(slot, Some(&stream), stride, 0).map_err(js)?;
            }
        }
        if tessellated {
            let (hull, domain) = modern_shader_bytes::varying_triangle_tessellation_shaders();
            let hull = device.create_hull_shader(&hull).map_err(js)?;
            let domain = device.create_domain_shader(&domain).map_err(js)?;
            context.set_hull_shader(Some(&hull)).map_err(js)?;
            context.set_domain_shader(Some(&domain)).map_err(js)?;
            context.set_patch_topology(Some(3)).map_err(js)?;
        } else {
            context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        }
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        let constant = device.create_buffer(BufferDesc { byte_width: 32, bind: BufferBind::CONSTANT,
            usage: BufferUsage::Immutable }, Some(bytemuck::bytes_of(&[[0f32, 0., 0.25, 0.]; 2]))).map_err(js)?;
        context.set_geometry_constant_buffer(13, Some(&constant)).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        let vertex_count = (visible_primitive + 1) * 3;
        let mut index_data = vec![9u16, 0, 1, 2, u16::MAX];
        index_data.extend(3..vertex_count as u16);
        if attributes {
            for raw in index_data.iter_mut().filter(|raw| **raw != u16::MAX) { *raw += 3; }
        }
        let indices = device.create_buffer(BufferDesc { byte_width: (index_data.len() * 2) as u32, bind: BufferBind::INDEX,
            usage: BufferUsage::Immutable }, Some(bytemuck::cast_slice(&index_data))).map_err(js)?;
        for (indexed, count, aliases_arguments, missing) in [
            (false, vertex_count, false, 0), (true, vertex_count + 1, false, 0),
            (false, vertex_count, true, 0), (false, vertex_count, false, 1),
            (false, vertex_count, false, 2),
        ] {
            if (aliases_arguments || missing != 0) && !stream_output { continue; }
            context.set_geometry_shader(if missing == 0 { Some(&geometry) } else { unbound_geometry.as_ref() }).map_err(js)?;
            context.set_index_buffer(indexed.then_some(&indices), IndexWidth::U16, 0).map_err(js)?;
            let mut data = [0u32; 12];
            data[..5].copy_from_slice(&[0, 1, u32::from(indexed), 0, 17]);
            if attributes && indexed { data[3] = (-3i32) as u32; }
            if attributes { data[if indexed { 4 } else { 3 }] = 1; }
            let words = if aliases_arguments { &data[..] } else { &data[..4 + usize::from(indexed)] };
            let bind = if aliases_arguments { BufferBind::STREAM_OUTPUT }
                else { BufferBind::UNORDERED_ACCESS };
            let layout = (!aliases_arguments).then_some(BufferLayout::Structured { stride: 4 });
            let arguments = device.create_indirect_buffer(BufferDesc {
                byte_width: size_of_val(words) as u32, bind,
                usage: BufferUsage::Default,
            }, layout, Some(bytemuck::cast_slice(words))).map_err(js)?;
            let count_source = if aliases_arguments {
                device.create_storage_buffer(BufferDesc { byte_width: 4, bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default }, BufferLayout::Structured { stride: 4 }, None).map_err(js)?
            } else {
                arguments.clone()
            };
            let count_view = device.create_buffer_unordered_access_view(&count_source, 0..1).map_err(js)?;
            let query = device.create_occlusion_query().map_err(js)?;
            let statistics = device.create_pipeline_statistics_query().map_err(js)?;
            for (delta, active) in [(count, true), (2u32.wrapping_sub(count), false)].into_iter().take(if aliases_arguments { 1 } else { 2 }) {
                let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(delta)).map_err(js)?;
                context.set_compute_shader(Some(&produce)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&count_view)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                if aliases_arguments {
                    context.copy_buffer_region_with_renderer(renderer, &arguments, 0, &count_source, 0..4).map_err(js)?;
                }
                context.clear_render_target_view(renderer, &target, [1., 0., 0., 1.]).map_err(js)?;
                let feedback = if stream_output {
                    let buffer = if aliases_arguments { arguments.clone() } else {
                        device.create_buffer(BufferDesc { byte_width: 48, bind: BufferBind::STREAM_OUTPUT,
                            usage: BufferUsage::Default }, None).map_err(js)?
                    };
                    let staging = device.create_buffer(BufferDesc { byte_width: 48, bind: BufferBind(0),
                        usage: BufferUsage::Staging(CpuAccess::Read) }, None).map_err(js)?;
                    let query = device.create_stream_output_statistics(Some(0)).map_err(js)?;
                    let bound = [Some(StreamOutputTarget { buffer: &buffer, offset: 0 })];
                    context.set_stream_output_targets(if missing == 2 { &[] } else { &bound }).map_err(js)?;
                    context.begin_stream_output_statistics(&query).map_err(js)?;
                    Some((buffer, staging, query))
                } else {
                    None
                };
                context.begin_occlusion_query(&query).map_err(js)?;
                context.begin_pipeline_statistics(&statistics).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                let map_count = || maps.call0(&JsValue::UNDEFINED);
                let before = map_count()?;
                if indexed {
                    context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 0).await
                } else {
                    context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await
                }.map_err(js)?;
                context.end_occlusion_query(renderer, &query).map_err(js)?;
                if let Some((_, _, query)) = &feedback {
                    context.end_stream_output_statistics(renderer, query).map_err(js)?;
                    context.set_stream_output_targets(&[]).map_err(js)?;
                }
                context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
                renderer.wait().await.map_err(js)?;
                if renderer.statistics().readbacks != reads || map_count()? != before {
                    return Err(js("Resident geometry raster or query completion mapped GPU state"));
                }
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                let offset = 4 * map.row_pitch() as usize + 3 * 4;
                let actual = &map.bytes().unwrap()[offset..offset + 4];
                let rasterized = active && !capture_only;
                let expected = if rasterized {
                    [0, if modulates_color { 128 } else { 255 }, 128, 255]
                } else { [255, 0, 0, 255] };
                if actual != expected {
                    return Err(js(format!("Resident geometry raster indexed={indexed}, active={active}, attributes={attributes}, tessellated={tessellated}, aliases_arguments={aliases_arguments}: {actual:?}, expected {expected:?}")));
                }
                let image = || map.bytes().unwrap().chunks(map.row_pitch() as usize)
                    .flat_map(|row| row[..32].iter().copied()).collect::<Vec<_>>();
                let opaque_pixels = (tessellated && active).then(image);
                map.unmap().map_err(js)?;
                let samples = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
                if samples.is_none_or(|samples| (samples != 0) != rasterized) {
                    return Err(js(format!("Resident geometry raster indexed={indexed}, active={active}: samples {samples:?}")));
                }
                if let Some((feedback, staging, query)) = feedback {
                    context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
                    let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                    let written = active && missing == 0;
                    let green = if modulates_color { 0.5 } else { 1. };
                    let values: [[f32; 4]; 3] = if written { [[0., green, 0.5, 0.]; 3] } else { [[0.; 4]; 3] };
                    if map.bytes().unwrap() != bytemuck::bytes_of(&values) {
                        return Err(js(format!("Resident combined geometry changed SO capture order for indexed={indexed}, tessellated={tessellated}, active={active}, aliases={aliases_arguments}, missing={missing}: {:?}", map.bytes())));
                    }
                    map.unmap().map_err(js)?;
                    let statistics = observe_query(renderer, || context.get_stream_output_statistics_data(&query)).await?;
                    if statistics.is_none_or(|s| s.primitives_written != u64::from(written)
                        || if active { s.primitives_storage_needed < 2 } else { s.primitives_storage_needed != 0 })
                    {
                        return Err(js(format!("Resident combined geometry stream statistics: {statistics:?}")));
                    }
                }
                {
                    let measured = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?;
                    if tessellated {
                        if measured.is_none_or(|actual| rasterized != (actual.ps_invocations != 0)
                            || (!active && (actual.hs_invocations != 0 || actual.gs_invocations != 0)))
                        {
                            return Err(js(format!("Composed tessellation raster statistics: {measured:?}")));
                        }
                        if let Some(opaque_pixels) = opaque_pixels {
                            context.clear_render_target_view(renderer, &target, [1., 0., 0., 1.]).map_err(js)?;
                            let direct = device.create_pipeline_statistics_query().map_err(js)?;
                            context.begin_pipeline_statistics(&direct).map_err(js)?;
                            context.begin_occlusion_query(&query).map_err(js)?;
                            if indexed {
                                context.draw_indexed_instanced(renderer, count, 1, 1, data[3] as i32, data[4]).map_err(js)?;
                            } else {
                                context.draw_instanced(renderer, count, 1, 0, data[3]).map_err(js)?;
                            }
                            context.end_occlusion_query(renderer, &query).map_err(js)?;
                            context.end_pipeline_statistics(renderer, &direct).map_err(js)?;
                            let reference = observe_query(renderer, || context.get_pipeline_statistics(&direct)).await?;
                            let direct_samples = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
                            let expected_samples = if capture_only { 0 } else { 6 };
                            if measured != reference || samples != Some(expected_samples) || direct_samples != samples
                                || measured.is_none_or(|actual| actual.ps_invocations != expected_samples)
                            {
                                return Err(js(format!("Composed tessellation indexed={indexed}: counters {measured:?}, direct {reference:?}; samples {samples:?}, direct {direct_samples:?}")));
                            }
                            context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                            let direct_pixels = map.bytes().unwrap().chunks(map.row_pitch() as usize)
                                .flat_map(|row| row[..32].iter().copied()).collect::<Vec<_>>();
                            map.unmap().map_err(js)?;
                            if direct_pixels != opaque_pixels {
                                return Err(js(format!("Composed tessellation indexed={indexed} changed raster pixels")));
                            }
                        }
                    } else {
                        let vertices = if active { u64::from(vertex_count) } else { 2 * u64::from(indexed) };
                        let primitives = if active { u64::from(vertex_count / 3) } else { 0 };
                        if measured.is_none_or(|result| result.ia_vertices != vertices
                            || result.ia_primitives != primitives || result.vs_invocations != primitives * 3
                            || result.gs_invocations != primitives || result.gs_primitives != primitives
                            || result.clipping_invocations != if capture_only { 0 } else { primitives }
                            || (result.ps_invocations != 0) != rasterized)
                        {
                            return Err(js(format!("Opaque resident GS counters indexed={indexed}, active={active}: {measured:?}")));
                        }
                    }
                }
            }
        }
        if tessellated && !stream_output && !attributes {
            // Restart words consume index rows but not patch IDs, including across scratch pages.
            for (prefix, expected_samples) in [(1, 0), (2, 6)] {
                let mut words: Vec<u16> = (0..prefix * 3).collect();
                words.extend(std::iter::repeat_n(u16::MAX, 512));
                words.extend([6, 7, 8]);
                let indices = device.create_buffer(BufferDesc {
                    byte_width: (words.len() * 2) as u32,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                }, Some(bytemuck::cast_slice(&words))).map_err(js)?;
                context.set_index_buffer(Some(&indices), IndexWidth::U16, 0).map_err(js)?;
                let query = device.create_occlusion_query().map_err(js)?;
                context.begin_occlusion_query(&query).map_err(js)?;
                context.draw_indexed(renderer, words.len() as u32, 0, 0).map_err(js)?;
                context.end_occlusion_query(renderer, &query).map_err(js)?;
                let samples = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
                if samples != Some(expected_samples) {
                    return Err(js(format!("Paged indexed tessellation patch {prefix} covered {samples:?}, expected {expected_samples}")));
                }
            }
        }
        Ok(())
    }

    pub async fn verify_modern_geometry(
        &mut self,
        submissions: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, RasterizerDesc, StreamOutputElement, StreamOutputTarget, Texture2DDesc, Texture3DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull, SignedRect,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 8,
            height: 8,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let readback = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader())
            .map_err(js)?;
        let geometry = device
            .create_geometry_shader(&modern_shader_bytes::geometry_point_to_quad_shader(4))
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let element = |semantic, offset, format| InputElement {
            semantic,
            semantic_index: 0,
            format,
            slot: 0,
            offset,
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
        let positions: [[f32; 7]; 2] = [
            [-0.5, 0., 0.5, 1., 0., 0., 1.],
            [0.5, 0., 0.5, 0., 1., 0., 1.],
        ];
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&positions) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&positions)),
            )
            .map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&buffer), 28, 0)
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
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
        context.flush(renderer).map_err(js)?;
        let visible = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&visible).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        let submitted = || submissions.call0(&JsValue::UNDEFINED);
        let before = submitted()?.as_f64().unwrap();
        context
            .draw(renderer, 2, 0)
            .map_err(|error| js(format!("geometry draw: {error:?}")))?;
        let geometry_submissions = submitted()?.as_f64().unwrap() - before;
        if geometry_submissions != 1.0 {
            return Err(js(format!(
                "geometry processing used {geometry_submissions} GPU queue submissions"
            )));
        }
        context
            .copy_texture_2d(renderer, &readback, &output)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("geometry processing read intermediate vertices back"));
        }
        context
            .end_occlusion_predicate(renderer, &visible)
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if observe_query(renderer, || context.get_occlusion_predicate_data(&visible)).await? != Some(true) {
            return Err(js(
                "geometry rasterization was omitted from the predicate query",
            ));
        }
        let pixels = [
            (1, 5, [255, 0, 0, 255]),
            (3, 2, [255, 0, 0, 255]),
            (5, 5, [0, 255, 0, 255]),
            (7, 2, [0, 255, 0, 255]),
            (0, 0, [0, 0, 255, 255]),
        ];
        let verify_pixels = |map: &ringdx::direct3d11::TextureMapping| {
            for (x, y, expected) in pixels {
                let offset = y * map.row_pitch() as usize + x * 4;
                let actual = &map.bytes().unwrap()[offset..offset + 4];
                if actual != expected {
                    return Err(js(format!(
                        "geometry output at {x},{y}: {actual:?}, expected {expected:?}"
                    )));
                }
            }
            Ok(())
        };
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        verify_pixels(&map)?;
        map.unmap().map_err(js)?;

        let words = [0u32, 2, 1, 3, 0, 2, 1, -1i32 as u32, 5];
        let arguments = device.create_indirect_buffer(
            BufferDesc {
                byte_width: size_of_val(&words) as u32,
                usage: BufferUsage::Default,
                bind: BufferBind::UNORDERED_ACCESS,
            },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&words)),
        ).map_err(js)?;
        let produce_count = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(1)).map_err(js)?;
        context.set_compute_shader(Some(&produce_count)).map_err(js)?;
        for slot in [0, 4] {
            let count = device.create_buffer_unordered_access_view(&arguments, slot..slot + 1).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        }
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        context.set_compute_shader(None).map_err(js)?;
        let indices = device.create_buffer(
            BufferDesc { byte_width: 4, usage: BufferUsage::Immutable, bind: BufferBind::INDEX },
            Some(bytemuck::bytes_of(&[99u16, 2])),
        ).map_err(js)?;
        let statistics = device.create_pipeline_statistics_query().map_err(js)?;
        for (rewritten, draws) in [
            (false, &[(false, true), (true, true), (false, false), (true, false)][..]),
            (true, &[(false, true), (false, false)][..]),
        ] {
            if rewritten {
                let first_vertex = device.create_buffer_unordered_access_view(&arguments, 2..3).map_err(js)?;
                let produce_first = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(0)).map_err(js)?;
                context.set_compute_shader(Some(&produce_first)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&first_vertex)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                context.set_compute_shader(None).map_err(js)?;
            }
            for &(indexed, asynchronous) in draws {
                context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                context.begin_pipeline_statistics(&statistics).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                if indexed {
                    context.set_index_buffer(Some(&indices), IndexWidth::U16, 0).map_err(js)?;
                    if asynchronous {
                        context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 16).await
                    } else {
                        context.draw_indexed_instanced_indirect(renderer, &arguments, 16)
                    }
                } else if asynchronous {
                    context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await
                } else {
                    context.draw_instanced_indirect(renderer, &arguments, 0)
                }.map_err(|err| js(format!("geometry indirect draw (indexed={indexed}): {err:?}")))?;
                let reads = renderer.statistics().readbacks - reads;
                if reads != 0 {
                    return Err(js(format!("Geometry indirect draw (indexed={indexed}, rewritten={rewritten}) mapped its GPU-written arguments {reads} times")));
                }
                context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
                renderer.wait().await.map_err(js)?;
                context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
                let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
                let blue = [0, 0, 255, 255];
                let pixels = if rewritten {
                    [(1, [255, 0, 0, 255]), (5, blue)]
                } else {
                    [(1, blue), (5, [0, 255, 0, 255])]
                };
                for (x, expected) in pixels {
                    let offset = 5 * map.row_pitch() as usize + x * 4;
                    if map.bytes().unwrap()[offset..offset + 4] != expected {
                        return Err(js(format!("geometry indirect draw (indexed={indexed}, rewritten={rewritten}) pixel {x}: {:?}, expected {expected:?}", &map.bytes().unwrap()[offset..offset + 4])));
                    }
                }
                map.unmap().map_err(js)?;
                let result = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?
                    .ok_or_else(|| js("indirect geometry statistics were unavailable after readback"))?;
                if (result.ia_vertices, result.ia_primitives, result.gs_invocations) != (2, 2, 2) {
                    return Err(js(format!("geometry indirect draw (indexed={indexed}) lost an instance: {result:?}")));
                }
            }
        }
        context.set_index_buffer(None, IndexWidth::U16, 0).map_err(js)?;

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_render_target(Some(&target)).map_err(js)?;
        deferred
            .set_vertex_buffer(0, Some(&buffer), 28, 0)
            .map_err(js)?;
        deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
        deferred.set_geometry_shader(Some(&geometry)).map_err(js)?;
        deferred.set_pixel_shader(Some(&pixel)).map_err(js)?;
        deferred.set_input_layout(Some(&layout)).map_err(js)?;
        deferred.set_topology(Some(Assembly::Points)).map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        deferred
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 8.,
                height: 8.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        deferred
            .clear_render_target_view(&target, [0., 0., 1., 1.])
            .map_err(js)?;
        deferred.draw(2, 0).map_err(js)?;
        let list = deferred.finish_command_list().map_err(js)?;
        context.set_geometry_shader(None).map_err(js)?;
        for _ in 0..2 {
            context.execute_command_list(renderer, &list).map_err(js)?;
            if context.geometry_shader().is_some() {
                return Err(js("deferred geometry leaked into the immediate context"));
            }
            context
                .copy_texture_2d(renderer, &readback, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            verify_pixels(&map)?;
            map.unmap().map_err(js)?;
        }
        let geometry = device
            .create_geometry_shader(&modern_shader_bytes::geometry_point_to_quad_shader(128))
            .map_err(js)?;
        let mut large = vec![[4., 0., 0.5, 1., 0., 1., 1.]; 12_000];
        large[0] = positions[0];
        *large.last_mut().unwrap() = positions[1];
        let input = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(large.as_slice()) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::cast_slice(&large)),
            )
            .map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&input), 28, 0)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        context.draw(renderer, large.len() as u32, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &readback, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        verify_pixels(&map)?;
        map.unmap().map_err(js)?;
        let index_desc = BufferDesc {
            byte_width: 4,
            usage: BufferUsage::Default,
            bind: BufferBind::INDEX,
        };
        let index = device.create_buffer(index_desc, None).map_err(js)?;
        let writer = device
            .create_storage_buffer(
                BufferDesc {
                    bind: BufferBind::UNORDERED_ACCESS,
                    ..index_desc
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(js)?;
        let uav = device
            .create_buffer_unordered_access_view(&writer, 0..1)
            .map_err(js)?;
        let produce = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(1 << 30))
            .map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&uav))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &index, &writer)
            .map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&buffer), 28, 0)
            .map_err(js)?;
        context
            .set_index_buffer(Some(&index), IndexWidth::U32, 0)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        context.draw_indexed(renderer, 1, 0, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &readback, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let offset = 5 * map.row_pitch() as usize + 4;
        if map.bytes().unwrap()[offset..offset + 4] != [255, 0, 0, 255] {
            return Err(js(
                "geometry assembler did not apply 32-bit byte address wrap to GPU indices",
            ));
        }
        map.unmap().map_err(js)?;
        let routed = device
            .create_geometry_shader(&modern_shader_bytes::geometry_viewport_index_shader())
            .map_err(|err| js(format!("viewport selection shader: {err:?}")))?;
        let raster = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                scissor_enable: true,
                ..Default::default()
            })
            .map_err(js)?;
        let points: [[f32; 7]; 4] = [
            [0., 0., 0.5, 0., 1., 0., 1.], // Overlapping right viewport writes first.
            [0., 0., 0.5, 1., 0., 0., 0.],
            [0., 0., 0.5, 1., 1., 1., 2.], // A valid index with no bound viewport.
            [0., 0., 0.5, 1., 0., 1., 16.], // Falls back to viewport zero.
        ];
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&points) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&points)),
            )
            .map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&buffer), 28, 0)
            .map_err(js)?;
        context
            .set_geometry_shader(Some(&routed))
            .map_err(|err| js(format!("viewport selection bind: {err:?}")))?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_rasterizer_state(Some(&raster)).map_err(js)?;
        let left = Viewport {
            x: 0.,
            y: 0.,
            width: 6.,
            height: 8.,
            near: 0.,
            far: 1.,
        };
        let right = Viewport { x: 2., ..left };
        context
            .set_viewports(&[left, right])
            .map_err(|err| js(format!("viewport selection state: {err:?}")))?;
        context
            .set_scissor_rects(&[SignedRect::new(1, 0, 6, 8), SignedRect::new(3, 0, 8, 8)])
            .map_err(|err| js(format!("viewport selection scissor: {err:?}")))?;
        let check =
            async |renderer: &mut Renderer, range: std::ops::Range<u32>, expected: [[u8; 4]; 8]| {
                let count = range.end - range.start;
                let packet = device.create_indirect_buffer(
                    BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                    Some(BufferLayout::Structured { stride: 4 }),
                    Some(bytemuck::bytes_of(&[u32::MAX, 0u32, 1, range.start, 0])),
                ).map_err(js)?;
                let arguments = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
                let producer = device.create_compute_shader(
                    &modern_shader_bytes::compute_add_structured_word(count),
                ).map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&arguments)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                for indirect in [false, true] {
                    context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                    let reads = renderer.statistics().readbacks;
                    if indirect {
                        context.draw_instanced_indirect(renderer, &packet, 4).map_err(js)?;
                    } else {
                        context.draw(renderer, count, range.start).map_err(js)?;
                    }
                    context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
                    if renderer.statistics().readbacks != reads {
                        return Err(js("Opaque viewport selection mapped the draw's arguments"));
                    }
                    let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
                    for (index, pixel) in map.bytes().unwrap().chunks_exact(4).enumerate() {
                        if pixel != expected[index % 8] {
                            return Err(js(format!(
                                "Geometry viewport routing indirect={indirect}, pixel {index}: {pixel:?}"
                            )));
                        }
                    }
                    map.unmap().map_err(js)?;
                }
                Ok(())
            };
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        check(
            renderer,
            0..3,
            [blue, red, red, red, red, red, green, green],
        )
        .await?;
        context
            .set_viewports(&[Viewport { width: 0., ..left }, right])
            .map_err(js)?;
        check(
            renderer,
            0..3,
            [blue, blue, blue, green, green, green, green, green],
        )
        .await?;
        context
            .set_viewports(&[
                left,
                Viewport {
                    x: 2.875,
                    width: 4.875,
                    ..right
                },
            ])
            .map_err(js)?;
        check(
            renderer,
            0..1,
            [blue, blue, blue, green, green, green, green, blue],
        )
        .await?;
        context.set_viewports(&[left, right]).map_err(js)?;
        let index_pixel = device
            .create_pixel_shader(&modern_shader_bytes::system_value_pixel_shader_at(
                "SV_ViewportArrayIndex",
                5,
                2,
                16,
            ))
            .map_err(js)?;
        context.set_pixel_shader(Some(&index_pixel)).map_err(js)?;
        check(
            renderer,
            3..4,
            [blue, green, green, green, green, green, blue, blue],
        )
        .await?;

        let routed = device
            .create_geometry_shader(&modern_shader_bytes::geometry_render_target_index_shader())
            .map_err(js)?;
        let raw_index = device
            .create_pixel_shader(&modern_shader_bytes::system_value_pixel_shader_at(
                "SV_RenderTargetArrayIndex",
                4,
                2,
                16,
            ))
            .map_err(js)?;
        context.set_geometry_shader(Some(&routed)).map_err(js)?;
        context.set_rasterizer_state(None).map_err(js)?;
        context
            .set_cull_mode(Cull::None)
            .map_err(js)?;
        context
            .set_viewports(&[Viewport { width: 8., ..left }])
            .map_err(js)?;
        let make_packet = |renderer: &mut Renderer, count: u32, first: u32| {
            let packet = device.create_indirect_buffer(
                BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, first, 0])),
            ).map_err(js)?;
            let word = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
            let producer = device.create_compute_shader(
                &modern_shader_bytes::compute_add_structured_word(count)
            ).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&word)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            Ok::<_, JsValue>(packet)
        };
        let layered_packet = make_packet(renderer, 2, 0)?;
        let out_of_range_layer_packet = make_packet(renderer, 1, 3)?;
        for samples in [1, 8] {
            let fail = |label, error| js(format!("array routing {samples}x {label}: {error:?}"));
            let layered = if samples == 1 {
                device.create_texture_2d_array(desc, 4, None)
            } else {
                device.create_multisampled_texture_2d_array(desc, samples, 4)
            }
            .map_err(|error| fail("texture", error))?;
            let selected = device
                .create_render_target_view_at_layers(&layered, 0, 1..4)
                .map_err(|error| fail("view", error))?;
            context.set_render_target(Some(&selected)).map_err(|error| fail("binding", error))?;
            let check_layers = async |renderer: &mut Renderer, expected: [[u8; 4]; 4]| {
                for (layer, expected) in expected.into_iter().enumerate() {
                    let layer = layer as u32;
                    if samples == 1 {
                        context.copy_texture_region_at_layer(
                            renderer,
                            (&readback, 0, 0, [0, 0]),
                            (&layered, 0, layer, None),
                        )
                    } else {
                        context.resolve_texture_2d(renderer, (&output, 0, 0), (&layered, 0, layer))
                            .and_then(|()| context.copy_texture_2d(renderer, &readback, &output))
                    }
                    .map_err(|error| fail("transfer", error))?;
                    let map = context
                        .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                        .await
                        .map_err(js)?;
                    if map.bytes().unwrap().chunks_exact(4).any(|pixel| pixel != expected) {
                        return Err(js(format!(
                            "Geometry array routing {samples}x, slice {layer}: {:?}, expected {expected:?}",
                            &map.bytes().unwrap()[..4],
                        )));
                    }
                    map.unmap().map_err(js)?;
                }
                Ok(())
            };
            context.clear_render_target_view(renderer, &selected, [0., 0., 1., 1.]).map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            context.draw(renderer, 2, 0).map_err(|error| fail("draw", error))?;
            check_layers(renderer, [[0; 4], red, green, blue]).await?;

            context.set_pixel_shader(Some(&raw_index)).map_err(js)?;
            context.draw(renderer, 1, 3).map_err(|error| fail("index draw", error))?;
            check_layers(renderer, [[0; 4], green, green, blue]).await?;

            context.clear_render_target_view(renderer, &selected, [0., 0., 1., 1.]).map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            let statistics = device.create_pipeline_statistics_query().map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.begin_pipeline_statistics(&statistics).map_err(js)?;
            context.draw_instanced_indirect(renderer, &layered_packet, 0).map_err(|error| fail("opaque layer draw", error))?;
            context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque layered draw mapped its arguments"));
            }
            check_layers(renderer, [[0; 4], red, green, blue]).await?;
            let statistics = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?;
            if statistics.is_none_or(|stats| stats.ia_vertices != 2 || stats.gs_invocations != 2 || stats.ps_invocations == 0) {
                return Err(js(format!("Opaque layered geometry counted its front end incorrectly: {statistics:?}")));
            }

            context.set_pixel_shader(Some(&raw_index)).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &out_of_range_layer_packet, 0).map_err(|error| fail("opaque fallback layer", error))?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque draw with an invalid array index mapped its arguments"));
            }
            check_layers(renderer, [[0; 4], green, green, blue]).await?;

            if samples == 1 {
                let raster_vertex = context.vertex_shader().ok_or_else(|| js("Missing array vertex shader"))?;
                let raster_layout = context.input_layout().ok_or_else(|| js("Missing array vertex layout"))?;
                let capture_vertex = device.create_vertex_shader(
                    &modern_shader_bytes::terminal_vertex_id_geometry_input(0),
                ).map_err(js)?;
                let capture = device.create_geometry_shader_with_stream_output(
                    &modern_shader_bytes::geometry_render_target_index_shader(),
                    &[StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0,
                        first_component: 0, components: 4, output_slot: 0 }],
                    &[16],
                    true,
                ).map_err(js)?;
                let feedback = device.create_buffer(
                    BufferDesc { byte_width: 16 * 24, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default },
                    None,
                ).map_err(js)?;
                let query = device.create_stream_output_statistics(None).map_err(js)?;
                context.set_vertex_shader(Some(&capture_vertex)).map_err(js)?;
                context.set_input_layout(None).map_err(js)?;
                context.set_geometry_shader(Some(&capture)).map_err(js)?;
                context.set_pixel_shader(Some(&pixel)).map_err(js)?;
                context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
                context.clear_render_target_view(renderer, &selected, [0., 0., 1., 1.]).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                context.begin_stream_output_statistics(&query).map_err(js)?;
                context.draw_instanced_indirect(renderer, &layered_packet, 0).map_err(|error| fail("opaque layered stream output", error))?;
                context.end_stream_output_statistics(renderer, &query).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Opaque layered stream output mapped GPU arguments or counters"));
                }
                check_layers(renderer, [[0; 4], blue, green, blue]).await?;
                let result = observe_query(renderer, || context.get_stream_output_statistics_data(&query)).await?;
                if result.is_none_or(|counts| counts.primitives_written != 2 || counts.primitives_storage_needed != 2) {
                    return Err(js(format!("Layered stream output must publish each primitive once: {result:?}")));
                }
                context.set_stream_output_targets(&[]).map_err(js)?;
                context.set_vertex_shader(Some(&raster_vertex)).map_err(js)?;
                context.set_input_layout(Some(&raster_layout)).map_err(js)?;
                context.set_geometry_shader(Some(&routed)).map_err(js)?;
            }
        }

        let raw = device.create_storage_buffer(
            BufferDesc { byte_width: 8, usage: BufferUsage::Default, bind: BufferBind::UNORDERED_ACCESS },
            BufferLayout::Raw, Some(bytemuck::bytes_of(&[0u32; 2])),
        ).map_err(js)?;
        let uav = device.create_buffer_unordered_access_view(&raw, 0..2).map_err(js)?;
        let staging = device.create_buffer(
            BufferDesc { byte_width: 8, usage: BufferUsage::Staging(CpuAccess::Read), bind: BufferBind(0) },
            None,
        ).map_err(js)?;
        let uav_pixel = device.create_pixel_shader(&modern_shader_bytes::pixel_raw_uav_only_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&uav_pixel)).map_err(js)?;
        context.set_output_merger(Some((&[], None)), Some((0, &[OutputUavSlot {
            view: Some(OutputUav::Buffer(&uav)), initial_count: u32::MAX,
        }]))).map_err(js)?;
        let statistics = device.create_pipeline_statistics_query().map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.begin_pipeline_statistics(&statistics).map_err(js)?;
        context.draw_instanced_indirect(renderer, &layered_packet, 0).map_err(js)?;
        context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &raw).map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Targetless opaque geometry mapped its arguments"));
        }
        let statistics = observe_query(renderer, || context.get_pipeline_statistics(&statistics))
            .await?.ok_or_else(|| js("Missing targetless geometry statistics"))?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let expected = [0u32, (statistics.ps_invocations * 7) as u32];
        if statistics.ia_vertices != 2 || statistics.gs_invocations != 2
            || statistics.ps_invocations == 0 || map.bytes().unwrap() != bytemuck::bytes_of(&expected)
        {
            return Err(js(format!("Targetless opaque geometry result {:?}, statistics {statistics:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        context.set_output_merger(None, Some((0, &[OutputUavSlot {
            view: None, initial_count: u32::MAX,
        }]))).map_err(js)?;

        let volume = device.create_texture_3d(Texture3DDesc {
            width: desc.width * 2, height: desc.height * 2, depth: 8, mip_levels: 2,
            format: desc.format, bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        }, None).map_err(js)?;
        let selected = device.create_volume_render_target_view(&volume, 1, 1, u32::MAX).map_err(js)?;
        let base_srv = device.create_volume_shader_resource_view(&volume, 0, 1).map_err(js)?;
        let selected_srv = device.create_volume_shader_resource_view(&volume, 1, 1).map_err(js)?;
        context.set_shader_resource(ShaderStage::Pixel, 3, Some(&base_srv)).map_err(js)?;
        context.set_shader_resource(ShaderStage::Pixel, 4, Some(&selected_srv)).map_err(js)?;
        context.set_render_target(Some(&selected)).map_err(js)?;
        if context.shader_resource(ShaderStage::Pixel, 4).is_some()
            || !context.shader_resource(ShaderStage::Pixel, 3).is_some_and(|view| view.same_object(&base_srv))
        {
            return Err(js("Volume RTV did not evict only the selected mip's SRV"));
        }
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.clear_render_target_view(&selected, [0., 0., 1., 1.]).map_err(js)?;
        let work = deferred.finish_command_list().map_err(js)?;
        context.execute_command_list_with_state(renderer, &work, true).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.draw(renderer, 2, 0).map_err(js)?;
        context.set_render_target(None).map_err(js)?;

        let output = device.create_storage_buffer(
            BufferDesc {byte_width: 16, usage: BufferUsage::Default, bind: BufferBind::UNORDERED_ACCESS},
            BufferLayout::Structured {stride: 16}, None,
        ).map_err(js)?;
        let output_view = device.create_buffer_unordered_access_view(&output, 0..1).map_err(js)?;
        let staging = device.create_buffer(
            BufferDesc {byte_width: 16, usage: BufferUsage::Staging(CpuAccess::Read), bind: BufferBind(0)}, None,
        ).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&output_view)).map_err(js)?;
        for (srv, slice, expected) in [
            (&base_srv, 1, [0; 4]), (&selected_srv, 0, [0; 4]),
            (&selected_srv, 1, red), (&selected_srv, 2, green), (&selected_srv, 3, blue),
        ] {
            let load = modern_shader_bytes::compute_integer_texture_load_at(5, [3, 3, slice], 0x5555);
            let shader = device.create_compute_shader(&load).map_err(js)?;
            context.set_compute_shader(Some(&shader)).map_err(js)?;
            context.set_compute_texture_resource(4, Some(srv)).map_err(js)?;
            context.dispatch(renderer, [1,1,1]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let words = expected.map(|byte| (f32::from(byte) / 255.0).to_bits());
            if map.bytes().unwrap() != bytemuck::bytes_of(&words) {
                return Err(js(format!("Volume RTV mip {}, slice {slice}: {:?}", srv.most_detailed_mip(), map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_gpu_geometry_buffer_srvs(&mut self, packed: bool, tessellated: bool, capture: bool, paged: bool) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                MapMode, StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, StreamOutputStatistics, modern::Viewport, programmable::Assembly},
            shaders::dxbc::ResourceStage,
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(169)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let gs = if packed { modern_shader_bytes::wide_buffer_geometry_shader() }
            else { modern_shader_bytes::buffer_geometry_shader() };
        let geometry = if capture {
            device.create_geometry_shader_with_stream_output(&gs, &[StreamOutputElement {
                semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 4, output_slot: 0,
            }], &[16], true)
        } else { device.create_geometry_shader(&gs) }.map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        if packed {
            let data = [1f32, 1., 1., 1., 1. / 256.];
            let bytes = if paged { 132 * 1024 * 1024 } else { 20 };
            let storage = device.create_storage_buffer(BufferDesc { byte_width: bytes, bind: BufferBind::SHADER_RESOURCE,
                usage: BufferUsage::Default }, BufferLayout::Raw, (!paged).then_some(bytemuck::bytes_of(&data))).map_err(js)?;
            if paged {
                context.update_buffer_region(renderer, &storage, 16, bytemuck::bytes_of(&data[4])).map_err(js)?;
            }
            let view = device.create_buffer_shader_resource_view(&storage, 4..bytes / 4).map_err(js)?;
            for slot in 0..128 {
                context.set_stage_buffer_resource(ResourceStage::Geometry, slot, Some(&view)).map_err(js)?;
            }
        } else {
            let mut data = [1f32; 12];
            data[9] = 0.5;
            let storage = device.create_storage_buffer(BufferDesc { byte_width: 48, bind: BufferBind::SHADER_RESOURCE,
                usage: BufferUsage::Default }, BufferLayout::Structured { stride: 24 }, Some(bytemuck::bytes_of(&data))).map_err(js)?;
            let view = device.create_buffer_shader_resource_view(&storage, 1..2).map_err(js)?;
            context.set_stage_buffer_resource(ResourceStage::Geometry, 4, Some(&view)).map_err(js)?;
        }
        if tessellated {
            let (hull, domain) = if capture { modern_shader_bytes::buffer_tessellation_shaders() }
                else { modern_shader_bytes::varying_triangle_tessellation_shaders() };
            if capture {
                let hull = [[1f32; 6], [0., 0., 1., 0., 1., 0.], [0., 0., 0., 0., 0., 1.]];
                let domain = [0f32, 0., 0., 0., 0., 1., 0., 0., 1., 1., 1., 1., 1., 1.];
                for (stage, data, layout, range) in [
                    (ResourceStage::Hull, bytemuck::bytes_of(&hull), BufferLayout::Structured { stride: 24 }, 1..3),
                    (ResourceStage::Domain, bytemuck::bytes_of(&domain), BufferLayout::Raw, 4..8),
                ] {
                    let storage = device.create_storage_buffer(BufferDesc {
                        byte_width: data.len() as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
                    }, layout, Some(data)).map_err(js)?;
                    let srv = device.create_buffer_shader_resource_view(&storage, range).map_err(js)?;
                    context.set_stage_buffer_resource(stage, 4, Some(&srv)).map_err(js)?;
                }
            }
            let hull = device.create_hull_shader(&hull).map_err(js)?;
            let domain = device.create_domain_shader(&domain).map_err(js)?;
            context.set_hull_shader(Some(&hull)).map_err(js)?;
            context.set_domain_shader(Some(&domain)).map_err(js)?;
            context.set_patch_topology(Some(3)).map_err(js)?;
        } else {
            context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        }
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.clear_render_target_view(renderer, &target, [1., 0., 0., 1.]).map_err(js)?;
        let arguments = device.create_indirect_buffer(BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default }, Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
        let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let capture = if capture {
            let output = device.create_buffer(BufferDesc { byte_width: 48, bind: BufferBind::STREAM_OUTPUT,
                usage: BufferUsage::Default }, None).map_err(js)?;
            let staging = device.create_buffer(BufferDesc { byte_width: 48, bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read) }, None).map_err(js)?;
            let query = device.create_stream_output_statistics(None).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &output, offset: 0 })]).map_err(js)?;
            context.begin_stream_output_statistics(&query).map_err(js)?;
            Some((output, staging, query))
        } else { None };
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect(renderer, &arguments, 0).map_err(js)?;
        if let Some((output, staging, query)) = &capture {
            context.end_stream_output_statistics(renderer, query).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, staging, output).map_err(js)?;
        }
        if renderer.statistics().readbacks != reads {
            return Err(js("Resident geometry buffers read back the opaque packet"));
        }
        context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        let offset = 4 * map.row_pitch() as usize + 3 * 4;
        let red = if capture.is_some() && tessellated { 255 } else { 0 };
        let bytes = map.bytes().unwrap();
        let expected = [red, 255, 128, 0];
        if (capture.is_none() && bytes[offset..offset + 4] != expected)
            || (capture.is_some() && !bytes.chunks_exact(4).any(|actual| actual == expected))
        {
            return Err(js(format!("Resident geometry buffers packed={packed}, tessellated={tessellated}: {:?}", &bytes[offset..offset + 4])));
        }
        map.unmap().map_err(js)?;
        if let Some((output, staging, query)) = &capture {
            let map = context.map_buffer_with_renderer(renderer, staging, MapMode::Read).await.map_err(js)?;
            let expected = [[f32::from(red) / 255., 1., 0.5, 0.]; 3];
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Streamed geometry buffers packed={packed}, tessellated={tessellated}: {:?}", map.bytes().unwrap())));
            }
            map.unmap().map_err(js)?;
            let statistics = observe_query(renderer, || context.get_stream_output_statistics_data(query)).await?;
            if statistics != Some(StreamOutputStatistics { primitives_written: 1, primitives_storage_needed: 1 }) {
                return Err(js(format!("Streamed geometry buffer statistics: {statistics:?}")));
            }
            if !tessellated {
                let vs_code = modern_shader_bytes::streamed_vertex_buffer_shader(packed);
                let vertex = device.create_vertex_shader(&vs_code).map_err(js)?;
                let passthrough = device.create_geometry_shader_with_stream_output(&vs_code, &[StreamOutputElement {
                    semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 4, output_slot: 0,
                }], &[16], false).map_err(js)?;
                let value = if packed { 1. / 256. } else { 0.5f32 };
                let data = [1f32, 1., 1., 1., value];
                let buffer = device.create_storage_buffer(BufferDesc {
                    byte_width: size_of_val(&data) as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
                }, BufferLayout::Raw, Some(bytemuck::bytes_of(&data))).map_err(js)?;
                let view = device.create_buffer_shader_resource_view(&buffer, 4..5).map_err(js)?;
                for slot in if packed { 0..128 } else { 4..5 } {
                    context.set_stage_buffer_resource(ResourceStage::Vertex, slot, Some(&view)).map_err(js)?;
                }
                context.set_vertex_shader(Some(&vertex)).map_err(js)?;
                context.set_geometry_shader(Some(&passthrough)).map_err(js)?;
                context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: output, offset: 0 })]).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                context.draw_instanced_indirect(renderer, &arguments, 0).map_err(js)?;
                context.set_stream_output_targets(&[]).map_err(js)?;
                context.copy_buffer_with_renderer(renderer, staging, output).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Vertex-only stream output read back the opaque packet"));
                }
                let map = context.map_buffer_with_renderer(renderer, staging, MapMode::Read).await.map_err(js)?;
                if map.bytes().unwrap() != bytemuck::bytes_of(&[[0.5f32, 1., 0., 1.]; 3]) {
                    return Err(js(format!("Streamed vertex buffer packed={packed}: {:?}", map.bytes().unwrap())));
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_gpu_geometry_raster_stream(&mut self, tessellated: bool) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode, StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, modern::Viewport, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(198)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let code = modern_shader_bytes::geometry_multi_stream_shader_with_input(tessellated);
        let vertex_code = if tessellated { modern_shader_bytes::terminal_vertex_id_patch_input(0) }
            else { modern_shader_bytes::terminal_vertex_id_geometry_input(0) };
        let vertex = device.create_vertex_shader(&vertex_code).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        if tessellated {
            let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(1.0);
            let hull = device.create_hull_shader(&hull).map_err(js)?;
            let domain = device.create_domain_shader(&domain).map_err(js)?;
            context.set_hull_shader(Some(&hull)).map_err(js)?;
            context.set_domain_shader(Some(&domain)).map_err(js)?;
            context.set_patch_topology(Some(3)).map_err(js)?;
        } else {
            context.set_topology(Some(Assembly::Points)).map_err(js)?;
        }
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let readback = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        let arguments = device.create_indirect_buffer(BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default }, Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
        let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(
            if tessellated { 3 } else { 1 },
        )).map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        for (stream, expected) in [(None, [255, 0, 0, 255]), (Some(1), [0, 255, 0, 255])] {
            let feedback = stream.map(|_| device.create_buffer(BufferDesc {
                byte_width: 12, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
            }, None)).transpose().map_err(js)?;
            let geometry = if let Some(stream) = stream {
                let declaration = [(3, StreamOutputElement {
                    semantic: Some("VALUE3"), semantic_index: 0, first_component: 3, components: 1, output_slot: 0,
                })];
                device.create_geometry_shader_with_streams(&code, &declaration, &[4], Some(stream))
            } else {
                device.create_geometry_shader(&code)
            }.map_err(js)?;
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            if let Some(feedback) = &feedback {
                context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: feedback, offset: 0 })]).map_err(js)?;
            }
            let pixel_code = if stream.is_some() { modern_shader_bytes::flat_pixel_shader() }
                else { modern_shader_bytes::color_target_pixel_shader([1., 0., 0., 1.]) };
            let pixel = device.create_pixel_shader(&pixel_code).map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
            let statistics = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_pipeline_statistics(&statistics).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &arguments, 0).map_err(js)?;
            context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("GPU-selected geometry raster stream read back indirect arguments"));
            }
            context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
            let bytes = map.bytes().unwrap();
            let pitch = map.row_pitch() as usize;
            for (index, (x, y)) in [(1, 1), (6, 1), (1, 6), (6, 6)].into_iter().enumerate() {
                let actual = &bytes[y * pitch + 4 * x..y * pitch + 4 * x + 4];
                let correct = if index == stream.unwrap_or(0) as usize { expected } else { [0, 0, 255, 255] };
                if actual != correct {
                    return Err(js(format!("Geometry raster stream {stream:?}, tessellated={tessellated}, output {index}: {actual:?}")));
                }
            }
            map.unmap().map_err(js)?;
            if let Some(feedback) = &feedback {
                context.set_stream_output_targets(&[]).map_err(js)?;
                let staging = device.create_buffer(BufferDesc {
                    byte_width: 12, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
                }, None).map_err(js)?;
                context.copy_buffer_with_renderer(renderer, &staging, feedback).map_err(js)?;
                let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                if map.bytes().unwrap() != bytemuck::bytes_of(&[10f32, 13., 16.]) {
                    return Err(js(format!("Other geometry stream was not captured with raster stream {stream:?}, tessellated={tessellated}: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            let actual = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?;
            let clipped = if stream.is_some() { 1 } else { 2 };
            if !actual.is_some_and(|value| value.gs_invocations == 1 && value.gs_primitives == 7
                && value.clipping_invocations == clipped && value.clipping_primitives == clipped)
            {
                return Err(js(format!("Geometry raster stream {stream:?}, tessellated={tessellated}: {actual:?}")));
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_gpu_geometry_sampled_stream_output(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, SamplerDesc, StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind,
                TextureData, TextureUsage},
            graphics::{AddressMode, StreamOutputStatistics, modern::{Filter, VertexFormat}, programmable::Assembly},
            shaders::dxbc::ResourceStage,
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(199)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let sampler = device.create_sampler_state(SamplerDesc {
            min: Filter::Point, mag: Filter::Point, mip: Filter::Point,
            u: AddressMode::Clamp, v: AddressMode::Clamp, w: AddressMode::Clamp,
            lod_min: 0., lod_max: f32::MAX,
        }).map_err(js)?;
        let make = |base: [u8; 4], mip: [u8; 4]| {
            let texture = device.create_texture_2d(Texture2DDesc {
                width: 2, height: 2, mip_levels: 2, format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Immutable,
            }, Some(&[TextureData { bytes: &base.repeat(4), row_pitch: 8 }, TextureData { bytes: &mip, row_pitch: 4 }])).map_err(js)?;
            device.create_shader_resource_view(&texture, 0, 2).map_err(js)
        };
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        let hull_texture = make(red, green)?;
        let domain_texture = make(red, [0; 4])?;
        let geometry_texture = make(red, blue)?;
        let wide_texture = make(blue, [0; 4])?;
        for (stage, texture) in [
            (ResourceStage::Vertex, &hull_texture), (ResourceStage::Hull, &hull_texture),
            (ResourceStage::Domain, &domain_texture), (ResourceStage::Geometry, &geometry_texture),
        ] {
            context.set_stage_shader_resource(stage, 4, Some(texture)).map_err(js)?;
            context.set_stage_sampler(stage, 2, Some(&sampler)).map_err(js)?;
        }
        let arguments = device.create_indirect_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let output = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        }, Some(&[0; 48])).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let geometry = |bytecode: &[u8]| device.create_geometry_shader_with_stream_output(bytecode, &[StreamOutputElement {
            semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 4, output_slot: 0,
        }], &[16], false).map_err(js);
        let native_geometry = geometry(&modern_shader_bytes::sampled_geometry_shader())?;
        let wide_geometry = geometry(&modern_shader_bytes::wide_geometry_texture_shader())?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::textured_vertex_shader(true)).map_err(js)?;
        let input = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0, format: VertexFormat::Float4, per_instance: false,
        }], &vertex).map_err(js)?;
        let positions: [[f32; 4]; 3] = [[-1., 1., 0.5, 1.], [0., 1., 0.5, 1.], [-1., -1., 0.5, 1.]];
        let vertices = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&positions) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&positions))).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertices), 16, 0).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        for (shape, gs, tessellated, attributes, atlas, expected) in [
            ("attributed", &native_geometry, false, true, false, [0f32, 1., 1., 0.]),
            ("atlas", &wide_geometry, false, true, true, [0., 1., 1., 0.]),
            ("tessellated", &native_geometry, true, false, false, [1., 1., 1., 0.]),
            ("tessellated attributes", &native_geometry, true, true, false, [1., 1., 1., 0.]),
        ] {
            if atlas {
                context.set_stage_shader_resource(ResourceStage::Geometry, 4, None).map_err(js)?;
                context.set_stage_shader_resource(ResourceStage::Geometry, 127, Some(&wide_texture)).map_err(js)?;
            }
            if tessellated {
                if attributes {
                    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
                    context.set_input_layout(Some(&input)).map_err(js)?;
                } else {
                    let vertex = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)).map_err(js)?;
                    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
                    context.set_input_layout(None).map_err(js)?;
                }
                let (hull, domain) = modern_shader_bytes::sampled_tessellation_shaders();
                let hull = device.create_hull_shader(&hull).map_err(js)?;
                let domain = device.create_domain_shader(&domain).map_err(js)?;
                context.set_hull_shader(Some(&hull)).map_err(js)?;
                context.set_domain_shader(Some(&domain)).map_err(js)?;
                context.set_patch_topology(Some(3)).map_err(js)?;
                context.set_stage_shader_resource(ResourceStage::Geometry, 4, Some(&geometry_texture)).map_err(js)?;
                context.set_stage_shader_resource(ResourceStage::Geometry, 127, None).map_err(js)?;
            }
            context.set_geometry_shader(Some(gs)).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &output, offset: 0 })]).map_err(js)?;
            let statistics = device.create_stream_output_statistics(None).map_err(js)?;
            context.begin_stream_output_statistics(&statistics).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &arguments, 0).map_err(|error| js(format!("Sampled stream output {shape}: {error:?}")))?;
            context.end_stream_output_statistics(renderer, &statistics).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js(format!("Sampled stream output {shape} read back the opaque packet")));
            }
            let actual = observe_query(renderer, || context.get_stream_output_statistics_data(&statistics)).await?;
            if actual != Some(StreamOutputStatistics { primitives_written: 1, primitives_storage_needed: 1 }) {
                return Err(js(format!("Sampled stream output {shape} statistics {actual:?}")));
            }
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&[expected; 3]) {
                return Err(js(format!("Sampled stream output {shape} values {:?}", map.bytes().unwrap())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_passthrough_adjacency(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                Adjacency, BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage,
                creation::{DeviceOutputs, DeviceRequest, create_device},
            },
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::IndexWidth},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(297)]).map_err(js)?;
        let created = create_device(
            &factory, renderer,
            DeviceRequest { feature_levels: Some(&[0xb000]), ..Default::default() },
            DeviceOutputs { device: true, immediate_context: true },
        ).map_err(js)?;
        let device = created.device.unwrap();
        let context = created.immediate_context.unwrap();
        let front = [-0.65f32, -0.5, 0.5, 1.];
        let right = [0.55, -0.5, 0.5, 1.];
        let top = [-0.65, 0.55, 0.5, 1.];
        let side = [3., 3., 0.5, 1.];
        let positions = [side, front, right, side, front, side, right, side, top, side];
        let stream = device.create_buffer(BufferDesc {
            byte_width: std::mem::size_of_val(&positions) as u32,
            bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&positions))).map_err(js)?;
        let indices = [3u16, 4, 5, 6, 7, 8, 9, 10, 11, 12, u16::MAX, 7, 8, 9, 10, 11, 12];
        let index = device.create_buffer(BufferDesc {
            byte_width: std::mem::size_of_val(&indices) as u32,
            bind: BufferBind::INDEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&indices))).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader()).map_err(js)?;
        let layout = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4, slot: 0,
            offset: 0, per_instance: false,
        }], &vertex).map_err(js)?;
        let pixel = device.create_pixel_shader(
            &modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.]),
        ).map_err(js)?;
        let desc = Texture2DDesc {
            width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let observe = || maps.call0(&JsValue::UNDEFINED).map(|value| value.as_f64().unwrap());
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&stream), 16, 0).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 8., height: 8., near: 0., far: 1.})).map_err(js)?;
        for (topology, start, count) in [
            (Adjacency::LineList, 0, 4), (Adjacency::LineStrip, 0, 4),
            (Adjacency::TriangleList, 4, 6), (Adjacency::TriangleStrip, 4, 6),
        ] {
            context.set_adjacency_topology(Some(topology)).map_err(js)?;
            for indexed in [false, true] {
                let count = if indexed && topology == Adjacency::TriangleStrip { 13 } else { count };
                context.set_index_buffer(indexed.then_some(&index), IndexWidth::U16, 0).map_err(js)?;
                let arguments = device.create_indirect_buffer(
                    BufferDesc { byte_width: 24, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                    Some(BufferLayout::Structured { stride: 4 }),
                    Some(bytemuck::bytes_of(&[17u32, 0, 1, start, if indexed {(-3i32) as u32} else {0}, 0])),
                ).map_err(js)?;
                let view = device.create_buffer_unordered_access_view(&arguments, 1..2).map_err(js)?;
                let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(count)).map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                let before = observe()?;
                let reads = renderer.statistics().readbacks;
                let statistics = (topology == Adjacency::TriangleList && !indexed)
                    .then(|| device.create_pipeline_statistics_query()).transpose().map_err(js)?;
                if let Some(query) = &statistics {
                    context.begin_pipeline_statistics(query).map_err(js)?;
                }
                let result = if indexed {
                    context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 4).await
                } else {
                    context.draw_instanced_indirect_with_readback(renderer, &arguments, 4).await
                };
                result.map_err(js)?;
                if let Some(query) = &statistics {
                    context.end_pipeline_statistics(renderer, query).map_err(js)?;
                }
                renderer.wait().await.map_err(js)?;
                if observe()? != before || renderer.statistics().readbacks != reads {
                    return Err(js(format!("Adjacency {topology:?}, indexed={indexed} mapped {} buffers", observe()? - before)));
                }
                if let Some(query) = &statistics {
                    let stat = observe_query(renderer, || context.get_pipeline_statistics(query)).await?;
                    let Some(stat) = stat else { return Err(js("Missing adjacency pipeline statistics")); };
                    if [stat.ia_vertices, stat.ia_primitives, stat.vs_invocations, stat.gs_invocations,
                        stat.gs_primitives, stat.clipping_invocations, stat.clipping_primitives] != [6, 1, 6, 0, 0, 1, 1] {
                        return Err(js(format!("Passthrough adjacency pipeline statistics {stat:?}")));
                    }
                }
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                let visible = map.bytes().unwrap().chunks(map.row_pitch() as usize).take(8)
                    .flat_map(|row| row[..32].chunks_exact(4)).any(|pixel| pixel == [0, 255, 0, 255]);
                let bytes = map.bytes().unwrap();
                let corner = &bytes[28..32];
                if !visible || corner != [0, 0, 255, 255] {
                    return Err(js(format!("Adjacency {topology:?}, indexed={indexed} rendered incorrect interior coverage")));
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}

// High-level admission requires the maximum UAV window even for shader tests
// without UAVs. On the deliberately small scratch profile, enable query creation
// in the fixture only. All draws still go through the original renderer.
fn geometry_device(
    factory: &ringdx::dxgi::Factory,
    renderer: &Renderer,
) -> Result<ringdx::direct3d11::Device, JsValue> {
    use ringdx::direct3d11::Device;
    let adapter = factory.enum_adapter(0).map_err(js)?;
    Ok(if ringdx::graphics::Renderer::supports_pipeline_statistics(renderer) {
        Device::new(adapter, renderer)
    } else {
        Device::new(adapter, &CountedOcclusionProbe(renderer))
    })
}
