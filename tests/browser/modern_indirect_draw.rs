#[wasm_bindgen]
impl Probe {
    pub async fn verify_gpu_deferred_factor_two(
        &mut self,
        maps: &js_sys::Function,
        completions: &js_sys::Function,
        inject: u8,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{Cull, modern::Viewport},
        };

        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(157)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging_desc = Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        };
        let early = device.create_texture_2d(staging_desc, None).map_err(js)?;
        let late = device.create_texture_2d(staging_desc, None).map_err(js)?;
        let vertex = device.create_vertex_shader(
            &modern_shader_bytes::terminal_vertex_id_patch_input(4096),
        ).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(2.0);
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let arguments = device.create_indirect_buffer(
            BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[u32::MAX, 3u32, 1, 17, 9])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&arguments, 1..2).map_err(js)?;
        let producers = [4096 * 3, u32::MAX].map(|delta| {
            device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(delta))
        });

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_render_target(Some(&target)).map_err(js)?;
        deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
        deferred.set_hull_shader(Some(&hull)).map_err(js)?;
        deferred.set_domain_shader(Some(&domain)).map_err(js)?;
        deferred.set_pixel_shader(Some(&pixel)).map_err(js)?;
        deferred.set_patch_topology(Some(3)).map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        deferred.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        deferred.clear_render_target_view(&target, [0., 0., 1., 1.]).map_err(js)?;
        deferred.draw_instanced_indirect(&arguments, 4).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;

        let count_signal = |signal: &js_sys::Function| {
            signal.call0(&JsValue::UNDEFINED).map(|count| count.as_f64().unwrap())
        };
        let before_maps = count_signal(maps)?;
        let before_completions = count_signal(completions)?;
        let before_reads = renderer.statistics().readbacks;
        for (sequence, (producer, staging)) in producers.into_iter().zip([&early, &late]).enumerate() {
            let producer = producer.map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            if sequence == 0 {
                match inject {
                    1 => {
                        let count = device.create_buffer(BufferDesc {
                            byte_width: 4, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
                        }, None).map_err(js)?;
                        context.copy_buffer_region_with_renderer(renderer, &count, 0, &arguments, 4..8).map_err(js)?;
                        let map = context.map_buffer_with_renderer(renderer, &count, MapMode::Read).await.map_err(js)?;
                        if map.bytes().unwrap() != (4096u32 * 3 + 3).to_le_bytes() {
                            return Err(js("Injected argument read observed the wrong value"));
                        }
                        map.unmap().map_err(js)?;
                    }
                    2 => renderer.wait().await.map_err(js)?,
                    _ => {}
                }
                context.execute_command_list(renderer, &commands).map_err(js)?;
            } else {
                context.execute_command_list_with_readback(renderer, &commands, true).await.map_err(js)?;
            }
            context.copy_texture_2d(renderer, staging, &output).map_err(js)?;
        }
        let waits_during_replay = count_signal(completions)? - before_completions;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != before_reads || count_signal(maps)? != before_maps {
            return Err(js("Factor-2 deferred replay issued a GPU-to-CPU transfer"));
        }
        if waits_during_replay != 0. || count_signal(completions)? != before_completions + 1. {
            return Err(js("Factor-2 deferred replay waited for GPU completion before issuing more work"));
        }
        for (staging, expected) in [(&early, [0, 255, 0, 255]), (&late, [0, 0, 255, 255])] {
            let map = context.map_texture_2d(renderer, staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let sample = 5 * map.row_pitch() as usize + 3 * 4;
            let pixel = &map.bytes().unwrap()[sample..sample + 4];
            if pixel != expected {
                return Err(js(format!("Factor-2 replay produced {pixel:?}, expected {expected:?}")));
            }
            map.unmap().map_err(js)?;
        }
        if count_signal(maps)? != before_maps + 2.0 || renderer.statistics().readbacks != before_reads + 2 {
            return Err(js("Explicit observation did not map both replay images"));
        }
        Ok(())
    }

    pub async fn verify_modern_indirect_draw(&mut self, allocations: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, Error,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };

        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(247)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 4,
            height: 4,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&texture).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    bind: TextureBind(0),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::id_vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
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
                &vertex,
            )
            .map_err(js)?;
        let triangle = [[-1f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let positions = [triangle, triangle];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&positions) as u32,
                    usage: BufferUsage::Immutable,
                    bind: BufferBind::VERTEX,
                },
                Some(bytemuck::bytes_of(&positions)),
            )
            .map_err(js)?;
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    usage: BufferUsage::Immutable,
                    bind: BufferBind::INDEX,
                },
                Some(bytemuck::bytes_of(&[99u16, 2, 3, 4])),
            )
            .map_err(js)?;

        let mut words = [0u32; 16];
        words[1..5].copy_from_slice(&[0, 2, 3, 5]);
        words[8..13].copy_from_slice(&[0, 1, 1, -2i32 as u32, 7]);
        let arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: size_of_val(&words) as u32,
                    usage: BufferUsage::Default,
                    bind: BufferBind::UNORDERED_ACCESS,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&words)),
            )
            .map_err(js)?;
        let produce = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(3))
            .map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        for slot in [1, 8] {
            let view = device
                .create_buffer_unordered_access_view(&arguments, slot..slot + 1)
                .map_err(js)?;
            context
                .set_compute_unordered_access_view(0, Some(&view))
                .map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        }
        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;

        let mut defer = device.create_deferred_context().map_err(js)?;
        defer.set_render_target(Some(&target)).map_err(js)?;
        defer.set_vertex_shader(Some(&vertex)).map_err(js)?;
        defer.set_pixel_shader(Some(&pixel)).map_err(js)?;
        defer.set_input_layout(Some(&layout)).map_err(js)?;
        defer.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        defer.set_cull_mode(Cull::None).map_err(js)?;
        defer
            .set_vertex_buffer(0, Some(&vertices), 16, 0)
            .map_err(js)?;
        defer
            .set_index_buffer(Some(&indices), IndexWidth::U16, 0)
            .map_err(js)?;
        defer
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 4.,
                height: 4.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        if defer.draw_instanced_indirect(&arguments, 3) != Err(Error::INVALID_ARGUMENT)
            || defer.draw_indexed_instanced_indirect(&arguments, 48) != Err(Error::INVALID_ARGUMENT)
        {
            return Err(js("invalid indirect draw arguments were recorded"));
        }
        defer
            .clear_render_target_view(&target, [0., 0., 1., 1.])
            .map_err(js)?;
        defer.draw_instanced_indirect(&arguments, 4).map_err(js)?;
        let first = defer.finish_command_list_with_state(true).map_err(js)?;
        defer
            .clear_render_target_view(&target, [0., 0., 1., 1.])
            .map_err(js)?;
        defer
            .draw_indexed_instanced_indirect(&arguments, 32)
            .map_err(js)?;
        let second = defer.finish_command_list().map_err(js)?;

        let offset_allocations = || -> Result<f64, JsValue> {
            allocations.call0(&JsValue::UNDEFINED)?.as_f64().ok_or_else(|| js("missing indirect allocation count"))
        };
        for create_offsets in [1., 0.] {
            for (commands, expected) in [(&first, [0, 32, 128, 255]), (&second, [64, 0, 128, 255])] {
                let reads = renderer.statistics().readbacks;
                let offsets = offset_allocations()?;
                context.execute_command_list(renderer, commands).map_err(js)?;
                context.copy_texture_2d(renderer, &staging, &texture).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("indirect draw read its arguments back to the CPU"));
                }
                if offset_allocations()? != offsets + create_offsets {
                    return Err(js("indirect draw allocated the wrong number of system-offset buffers"));
                }
                let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                for y in 0..4 {
                    let row = y * map.row_pitch() as usize;
                    for pixel in map.bytes().unwrap()[row..row + 16].chunks_exact(4) {
                        if pixel != expected {
                            return Err(js(format!("indirect draw produced {pixel:?}, expected {expected:?}")));
                        }
                    }
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_indexed_missing_vertex_elements(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull,
                modern::{PackedVertexFormat, VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };
        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(311)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 4,
            height: 4,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let image = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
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
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let element = |semantic, slot, format| InputElement {
            semantic,
            semantic_index: 0,
            slot,
            offset: 0,
            format,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(
                &[
                    element("POSITION", 0, VertexFormat::Float4),
                    element(
                        "COLOR",
                        1,
                        VertexFormat::Packed(PackedVertexFormat::Float11x2x10),
                    ),
                ],
                &vertex,
            )
            .map_err(js)?;
        let positions: [[f32; 4]; 6] = [
            [-1., 1., 0.5, 1.],
            [1., 1., 0.5, 1.],
            [-1., -1., 0.5, 1.],
            [1., 1., 0.5, 1.],
            [1., -1., 0.5, 1.],
            [-1., -1., 0.5, 1.],
        ];
        let upload = |data: &[u8]| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: data.len() as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Immutable,
                    },
                    Some(data),
                )
                .map_err(js)
        };
        let positions = upload(bytemuck::bytes_of(&positions))?;
        // Only the first triangle supplies color. The three-component format defaults alpha to one.
        let colors = upload(bytemuck::bytes_of(&[0x3c0u32 << 11; 3]))?;
        let index_bytes = 24;
        let index_source = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(js)?;
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: index_bytes,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let index_uav = device
            .create_buffer_unordered_access_view(&index_source, 0..8)
            .map_err(js)?;
        let fill = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(0))
            .map_err(js)?;
        context.set_compute_shader(Some(&fill)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&index_uav))
            .map_err(js)?;
        context.dispatch(renderer, [2, 1, 1]).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;
        context
            .copy_buffer_region_with_renderer(renderer, &indices, 0, &index_source, 0..index_bytes)
            .map_err(js)?;
        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 20,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0, 0])),
            )
            .map_err(js)?;
        let count = device
            .create_buffer_unordered_access_view(&packet, 0..1)
            .map_err(js)?;
        let produce = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(6))
            .map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&count))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&positions), 16, 0)
            .map_err(js)?;
        context
            .set_vertex_buffer(1, Some(&colors), 4, 0)
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_index_buffer(Some(&indices), IndexWidth::U32, 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 4.,
                height: 4.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context
            .draw_indexed_instanced_indirect(renderer, &packet, 0)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js(
                "GPU-owned indexed draw mapped its arguments or input streams",
            ));
        }
        context
            .copy_texture_2d(renderer, &staging, &image)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let bytes = map.bytes().unwrap();
        let second = 3 * map.row_pitch() as usize + 3 * 4;
        if bytes[..4] != [0, 255, 0, 255] || bytes[second..second + 4] != [0, 0, 0, 255] {
            return Err(js(format!(
                "Indexed triangles retained {:?} and used defaults {:?}",
                &bytes[..4],
                &bytes[second..second + 4]
            )));
        }
        map.unmap().map_err(js)?;
        if renderer.statistics().readbacks != reads + 1 {
            return Err(js("Expected exactly one explicit output surface read"));
        }
        Ok(())
    }
}
