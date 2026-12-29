#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_constant_slots(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, ConstantStage, ContextInterface,
                CpuAccess, Device, FeatureLevel, InputElement, MapMode, OutputUav, OutputUavSlot,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(9)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let (vs, ps) = modern_shader_bytes::full_graphics_constants();
        let vs = device.create_vertex_shader(&vs).map_err(js)?;
        let ps = device.create_pixel_shader(&ps).map_err(js)?;
        let layout = device
            .create_input_layout(
                &[InputElement {
                    semantic: "POSITION",
                    semantic_index: 0,
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 0,
                    per_instance: false,
                }],
                &vs,
            )
            .map_err(js)?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        let vertices = [[-1f32, 1., 0., 1.], [3., 1., 0., 1.], [-1., -3., 0., 1.]];
        let vb = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vb), 16, 0).map_err(js)?;
        let constant = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Default,
                },
                Some(bytemuck::bytes_of(&[1f32 / 64., 1. / 32., 0., 1. / 16.])),
            )
            .map_err(js)?;
        for stage in [ShaderStage::Vertex, ShaderStage::Pixel] {
            for slot in 0..14 {
                ctx.set_constant_buffer(stage, slot, Some(&constant))
                    .map_err(js)?;
            }
        }
        let output_desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(output_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let copy = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..output_desc
                },
                None,
            )
            .map_err(js)?;
        ctx.set_render_target(Some(&target)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        let ready = renderer.statistics();
        ctx.draw(renderer, 3, 0).map_err(js)?;
        let repeated = renderer.statistics();
        if repeated.cached_pipelines != ready.cached_pipelines
            || repeated.geometry_bytes_uploaded != ready.geometry_bytes_uploaded
        {
            return Err(js(
                "D3D11 full constant binding failed to reuse a warm pipeline and data",
            ));
        }
        ctx.copy_texture_2d(renderer, &copy, &output).map_err(js)?;
        let map = ctx
            .map_texture_2d(renderer, &copy, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        // Ordinary bindings use all 14 slots in each stage, including the storage-backed ones.
        let expected = [112u8, 223, 0, 255];
        if map.bytes().unwrap()[..4] != expected {
            return Err(js(format!(
                "D3D11 full constant slots produced {:?}",
                &map.bytes().unwrap()[..4]
            )));
        }
        map.unmap().map_err(js)?;

        let viewport = Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        };
        let ring = device
            .create_buffer(
                BufferDesc {
                    byte_width: 65_808,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let upload = device
            .create_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[2u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let count = device
            .create_buffer_unordered_access_view(&arguments, 0..1)
            .map_err(js)?;
        let add = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(1))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&add)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&count))
            .map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;

        // Both executions use this same predicate generation. The first
        // copy is suppressed. Its destination is a sentinel constant on
        // which the indirect draw depends, so a wrong copy changes color.
        let visible = device.create_occlusion_predicate().map_err(js)?;
        ctx.begin_occlusion_predicate(&visible).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.end_occlusion_predicate(renderer, &visible)
            .map_err(js)?;
        let side_effect = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                Some(&[0; 16]),
            )
            .map_err(js)?;
        let uav = device
            .create_buffer_unordered_access_view(&side_effect, 0..4)
            .map_err(js)?;
        let only = device
            .create_pixel_shader(&modern_shader_bytes::pixel_raw_uav_only_shader())
            .map_err(js)?;
        let read = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_predication(Some(&visible), true).map_err(js)?;
        deferred
            .copy_buffer_region(&ring, 65_792, &upload, 0..16)
            .map_err(js)?;
        deferred
            .set_predication(Some(&visible), false)
            .map_err(js)?;
        deferred
            .copy_buffer_region(&ring, 65_536, &upload, 0..16)
            .map_err(js)?;
        deferred.set_predication(None, false).map_err(js)?;
        deferred.set_vertex_shader(Some(&vs)).map_err(js)?;
        deferred.set_pixel_shader(Some(&ps)).map_err(js)?;
        deferred.set_input_layout(Some(&layout)).map_err(js)?;
        deferred
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        deferred
            .set_vertex_buffer(0, Some(&vb), 16, 0)
            .map_err(js)?;
        deferred.set_render_target(Some(&target)).map_err(js)?;
        deferred.set_viewport(Some(viewport)).map_err(js)?;
        for (stage, slot, offset) in [
            (ConstantStage::Vertex, 0, 4096),
            (ConstantStage::Pixel, 0, 4112),
            (ConstantStage::Pixel, 1, 4128),
        ] {
            deferred
                .set_constant_buffer_range(stage, slot, Some(&ring), Some([offset, 16]))
                .map_err(js)?;
        }
        deferred
            .clear_render_target_view(&target, [1., 1., 1., 1.])
            .map_err(js)?;
        deferred
            .draw_instanced_indirect(&arguments, 0)
            .map_err(js)?;
        deferred.set_pixel_shader(Some(&only)).map_err(js)?;
        deferred
            .set_output_merger(
                Some((&[], None)),
                Some((
                    0,
                    &[OutputUavSlot {
                        view: Some(OutputUav::Buffer(&uav)),
                        initial_count: u32::MAX,
                    }],
                )),
            )
            .map_err(js)?;
        deferred
            .draw_instanced_indirect(&arguments, 0)
            .map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;

        let versioned = device
            .create_context_state(
                renderer,
                0,
                &[FeatureLevel::Level11_0 as u32],
                ContextInterface::Direct3D11_1,
            )
            .map_err(js)?;
        let original = ctx.swap_device_context_state(&versioned).map_err(js)?;
        ctx.set_constant_buffer_range(ConstantStage::Vertex, 0, Some(&ring), Some([0, 16]))
            .map_err(js)?;
        let late = device.create_texture_2d(copy.desc(), None).map_err(js)?;
        let readbacks = renderer.statistics().readbacks;
        for (values, state, staging, restore) in [
            (
                [[0.25f32, 0., 0., 0.5], [0., 0.5, 0., 0.5]],
                &original,
                &copy,
                true,
            ),
            (
                [[0.5, 0., 0., 0.5], [0., 0., 0.25, 0.5]],
                &versioned,
                &late,
                false,
            ),
        ] {
            ctx.swap_device_context_state(state).map_err(js)?;
            ctx.update_buffer_region(renderer, &upload, 0, bytemuck::bytes_of(&values))
                .map_err(js)?;

            ctx.copy_buffer_region_with_renderer(renderer, &ring, 65_792, &upload, 16..32)
                .map_err(js)?;
            ctx.execute_command_list_with_state(renderer, &commands, restore)
                .map_err(js)?;
            let actual = ctx
                .constant_buffer_range(ConstantStage::Vertex, 0)
                .map(|(_, range)| range);
            if actual != restore.then_some([0, 4096]) {
                return Err(js(format!(
                    "Revision one replay left context range {actual:?}"
                )));
            }
            ctx.copy_texture_2d(renderer, staging, &output)
                .map_err(js)?;
        }
        if renderer.statistics().readbacks != readbacks {
            return Err(js("Revision one replay read GPU data on the CPU"));
        }
        ctx.copy_buffer_with_renderer(renderer, &read, &side_effect)
            .map_err(js)?;
        let mapped = ctx
            .map_buffer_with_renderer(renderer, &read, MapMode::Read)
            .await
            .map_err(js)?;
        // Two executions, four pixels and +7 per fragment.
        if mapped.bytes().unwrap() != bytemuck::bytes_of(&[0u32, 56, 0, 0]) {
            return Err(js(format!("D3D11.1 UAV-only replay {:?}", mapped.bytes())));
        }
        mapped.unmap().map_err(js)?;
        for (staging, expected) in [(&copy, [64, 128, 0, 255]), (&late, [128, 0, 64, 255])] {
            let map = ctx
                .map_texture_2d(renderer, staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let pixel = &map.bytes().unwrap()[..4];
            if pixel != expected {
                return Err(js(format!(
                    "Revision one replay produced {pixel:?}, expected {expected:?}"
                )));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d11_constant_ranges(
        &mut self,
        alignment: u32,
        clock: &js_sys::Function,
        phase: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, ConstantStage, CpuAccess, Device,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        const DRAWS: u32 = 10_000;
        const RANGES: u32 = 16;
        let alignment = alignment.max(256);
        if !alignment.is_power_of_two() || alignment > 65_536 {
            return Err(js("Invalid WebGPU constant binding alignment"));
        }
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(310)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::constant_vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let input = device
            .create_input_layout(
                &[
                    InputElement {
                        semantic: "POSITION",
                        semantic_index: 0,
                        format: VertexFormat::Float4,
                        slot: 0,
                        offset: 0,
                        per_instance: false,
                    },
                    InputElement {
                        semantic: "COLOR",
                        semantic_index: 0,
                        format: VertexFormat::Float4,
                        slot: 0,
                        offset: 16,
                        per_instance: false,
                    },
                ],
                &vertex,
            )
            .map_err(js)?;
        let vertices = [
            [[-1f32, 1., 0.5, 1.], [1.; 4]],
            [[3., 1., 0.5, 1.], [1.; 4]],
            [[-1., -3., 0.5, 1.], [1.; 4]],
        ];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 96,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&vertices), 32, 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 2.,
                height: 2.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;

        let mut data = vec![0; (RANGES * alignment) as usize];
        for (i, record) in data.chunks_exact_mut(alignment as usize).enumerate() {
            let color = if i % 2 == 0 {
                [1f32, 0., 0., 1.]
            } else {
                [0., 1., 0., 1.]
            };
            record[..16].copy_from_slice(bytemuck::bytes_of(&color));
        }
        let ring_desc = BufferDesc {
            byte_width: RANGES * alignment,
            bind: BufferBind::CONSTANT,
            usage: BufferUsage::Default,
        };
        let ring = device.create_buffer(ring_desc, Some(&data)).map_err(js)?;
        let bind = |ring: &ringdx::direct3d11::Buffer, range| {
            context
                .set_constant_buffer_range(
                    ConstantStage::Vertex,
                    1,
                    Some(ring),
                    Some([range * alignment / 16, 16]),
                )
                .map_err(js)
        };
        let verify = async |renderer: &mut Renderer, expected: [u8; 4]| -> Result<(), JsValue> {
            context
                .copy_texture_2d(renderer, &staging, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = &map.bytes().unwrap()[..4];
            if actual != expected {
                return Err(js(format!(
                    "Constant range produced {actual:?}, expected {expected:?}"
                )));
            }
            map.unmap().map_err(js)
        };
        let now = || {
            clock
                .call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("Invalid constant binding benchmark clock"))
        };
        let mut samples = Vec::with_capacity((DRAWS * 4) as usize);
        for (mode, expected) in [(0, [255, 0, 0, 255]), (1, [0, 255, 0, 255])] {
            let range = |draw: u32| if mode == 0 { 0 } else { draw % RANGES };
            for draw in 0..2 * RANGES {
                bind(&ring, range(draw))?;
                context.draw(renderer, 3, 0).map_err(js)?;
            }
            renderer.wait().await.map_err(js)?;
            let before = renderer.statistics();
            phase.call1(&JsValue::UNDEFINED, &JsValue::from(mode))?;
            for draw in 0..DRAWS {
                let start = now()?;
                bind(&ring, range(draw))?;
                let bound = now()?;
                context.draw(renderer, 3, 0).map_err(js)?;
                let encoded = now()?;
                samples.extend([(bound - start) * 1e3, (encoded - start) * 1e3]);
            }
            renderer.wait().await.map_err(js)?;
            phase.call1(&JsValue::UNDEFINED, &JsValue::from(-1))?;
            let after = renderer.statistics();
            if after.draws - before.draws != u64::from(DRAWS)
                || after.cached_pipelines != before.cached_pipelines
                || after.readbacks != before.readbacks
                || after.geometry_bytes_uploaded != before.geometry_bytes_uploaded
                || after.texture_bytes_uploaded != before.texture_bytes_uploaded
            {
                return Err(js(
                    "Warm aligned constant ranges changed the draw, pipeline or transfer count",
                ));
            }
            verify(renderer, expected).await?;
        }

        // Exercise both an updated revision and a different backing at an already cached offset.
        let replacement = device.create_buffer(ring_desc, Some(&data)).map_err(js)?;
        let start = ((RANGES - 1) * alignment) as usize;
        data[start..start + 16].copy_from_slice(bytemuck::bytes_of(&[0f32, 0., 1., 1.]));
        context.update_buffer(&ring, &data).map_err(js)?;
        for (source, expected) in [
            (&ring, [0, 0, 255, 255]),
            (&replacement, [0, 255, 0, 255]),
            (&ring, [0, 0, 255, 255]),
        ] {
            bind(source, RANGES - 1)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            verify(renderer, expected).await?;
        }

        device.dxgi_device().trim(renderer).map_err(js)?;
        phase.call1(&JsValue::UNDEFINED, &JsValue::from(5))?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        phase.call1(&JsValue::UNDEFINED, &JsValue::from(-1))?;
        verify(renderer, [0, 0, 255, 255]).await?;
        Ok(samples)
    }
}
