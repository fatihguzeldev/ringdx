#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_predication(&mut self, query_reads: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, DepthStencilDesc,
                Device, InputElement, MapMode, Texture2DDesc, Texture3DDesc, TextureBind,
                TextureData, TextureUsage, VolumeData,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Compare, Cull, Rect, StencilOp, StencilState,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let count_reads = || query_reads.call0(&JsValue::UNDEFINED).map(|value| value.as_f64().unwrap());
        let starting_reads = count_reads()?;
        let factory = Factory::new(vec![AdapterDesc::new(0)]).map_err(js)?;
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
        let make_target = || {
            let texture = device.create_texture_2d(desc, None).map_err(js)?;
            let view = device.create_render_target_view(&texture).map_err(js)?;
            Ok::<_, JsValue>((texture, view))
        };
        let (blocked, blocked_view) = make_target()?;
        let (drawn, drawn_view) = make_target()?;
        let (copied, copied_view) = make_target()?;
        let (depth_color, depth_color_view) = make_target()?;
        let depth_texture = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind::DEPTH_STENCIL,
                    format: PixelFormat::Z24S8,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let depth = device
            .create_depth_stencil_view(&depth_texture, 0)
            .map_err(js)?;
        let blue = [0., 0., 1., 1.];
        let green = [0., 1., 0., 1.];
        for view in [&blocked_view, &drawn_view, &copied_view, &depth_color_view] {
            context
                .clear_render_target_view(renderer, view, blue)
                .map_err(js)?;
        }
        context
            .clear_depth_stencil_view(renderer, &depth, Some(0.25), Some(3))
            .map_err(js)?;
        let source_depth = device
            .create_texture_2d(depth_texture.desc(), None)
            .map_err(js)?;
        let source_depth_view = device
            .create_depth_stencil_view(&source_depth, 0)
            .map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &source_depth_view, Some(1.), Some(42))
            .map_err(js)?;
        let ms_source = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let ms_source_view = device.create_render_target_view(&ms_source).map_err(js)?;
        let ms_dest = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let ms_dest_view = device.create_render_target_view(&ms_dest).map_err(js)?;
        context
            .clear_render_target_view(renderer, &ms_source_view, blue)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &ms_dest_view, blue)
            .map_err(js)?;
        let (ms_skip, _) = make_target()?;
        let (ms_exec, _) = make_target()?;
        let (depth_exec, depth_exec_view) = make_target()?;
        let (volume_skip, volume_skip_view) = make_target()?;
        let (volume_exec, volume_exec_view) = make_target()?;
        let initial_volume = [0, 0, 255, 255].repeat(8);
        let updated_volume = [0, 255, 0, 255].repeat(8);
        let volume_data = |bytes| VolumeData {
            bytes,
            row_pitch: 8,
            slice_pitch: 16,
        };
        let volume = device
            .create_texture_3d(
                Texture3DDesc {
                    width: 2,
                    height: 2,
                    depth: 2,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Default,
                },
                Some(&[volume_data(&initial_volume)]),
            )
            .map_err(js)?;
        let volume_view = device
            .create_volume_shader_resource_view(&volume, 0, 1)
            .map_err(js)?;
        let volume_shader = device
            .create_pixel_shader(&modern_shader_bytes::array_texture_load_shader(5))
            .map_err(js)?;

        context.set_render_target(Some(&drawn_view)).map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let position = InputElement {
            semantic: "POSITION",
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset: 0,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(
                &[
                    position,
                    InputElement {
                        semantic: "COLOR",
                        offset: 16,
                        ..position
                    },
                ],
                &vertex,
            )
            .map_err(js)?;
        let triangle: [[f32; 8]; 3] = [
            [-1., 1., 0.5, 1., 1., 0., 0., 1.],
            [3., 1., 0.5, 1., 1., 0., 0., 1.],
            [-1., -3., 0.5, 1., 1., 0., 0., 1.],
        ];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&triangle) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&triangle)),
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&vertices), 32, 0)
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

        context
            .set_render_target(Some(&ms_source_view))
            .map_err(js)?;
        context.set_blend_state(None, None, 1).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.set_blend_state(None, None, u32::MAX).map_err(js)?;
        context.set_render_target(Some(&drawn_view)).map_err(js)?;
        let visible = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&visible).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &visible)
            .map_err(js)?;
        // Undo the query draw before using its result to test actual conditional draws.
        context
            .clear_render_target_view(renderer, &drawn_view, blue)
            .map_err(js)?;
        let initial = [5u32; 8];
        let buffer_desc = BufferDesc {
            byte_width: 32,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let buffer = device
            .create_storage_buffer(
                buffer_desc,
                BufferLayout::Structured { stride: 4 },
                Some(bytemuck::bytes_of(&initial)),
            )
            .map_err(js)?;
        let write = device
            .create_buffer_unordered_access_view(&buffer, 0..8)
            .map_err(js)?;
        let compute = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader())
            .map_err(js)?;
        context.set_compute_shader(Some(&compute)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&write))
            .map_err(js)?;
        let staging_buffer = || {
            device
                .create_buffer(
                    BufferDesc {
                        bind: BufferBind(0),
                        usage: BufferUsage::Staging(CpuAccess::Read),
                        ..buffer_desc
                    },
                    None,
                )
                .map_err(js)
        };
        let before = staging_buffer()?;
        let after = staging_buffer()?;

        context.set_predication(Some(&visible), true).map_err(js)?;
        context
            .update_texture_3d(renderer, &volume, 0, None, volume_data(&updated_volume))
            .map_err(js)?;
        context.set_render_target(Some(&blocked_view)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .clear_render_target_view(renderer, &blocked_view, green)
            .map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &depth, Some(1.), Some(7))
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &copied, &drawn)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &ms_dest, &ms_source)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &depth_texture, &source_depth)
            .map_err(js)?;
        context.dispatch(renderer, [2, 1, 1]).map_err(js)?;
        context
            .update_buffer_with_renderer(renderer, &buffer, &[0; 32])
            .map_err(js)?;
        context.set_predication(None, true).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_predication(Some(&visible), true).map_err(js)?;
        deferred.update_buffer(&buffer, &[0; 32]).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        context
            .execute_command_list_with_state(renderer, &commands, true)
            .map_err(js)?;
        context
            .set_render_target(Some(&volume_skip_view))
            .map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&volume_view))
            .map_err(js)?;
        context.set_pixel_shader(Some(&volume_shader)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;

        context
            .copy_buffer_with_renderer(renderer, &before, &buffer)
            .map_err(js)?;
        context
            .resolve_texture_2d(renderer, (&ms_skip, 0, 0), (&ms_dest, 0, 0))
            .map_err(js)?;

        context
            .set_render_targets(Some(&depth_color_view), Some(&depth))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;

        context.set_predication(Some(&visible), false).map_err(js)?;
        context
            .update_texture_3d(renderer, &volume, 0, None, volume_data(&updated_volume))
            .map_err(js)?;
        context
            .set_render_target(Some(&volume_exec_view))
            .map_err(js)?;
        context.set_pixel_shader(Some(&volume_shader)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;

        context
            .copy_texture_2d(renderer, &ms_dest, &ms_source)
            .map_err(js)?;
        context
            .resolve_texture_2d(renderer, (&ms_exec, 0, 0), (&ms_dest, 0, 0))
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &depth_texture, &source_depth)
            .map_err(js)?;
        context
            .set_render_targets(Some(&depth_exec_view), Some(&depth))
            .map_err(js)?;
        let stencil = StencilState {
            test: Compare::Equal,
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: StencilOp::Keep,
            read_mask: 255,
            write_mask: 0,
        };
        let state = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_enable: true,
                depth_write: false,
                stencil: Some([stencil; 2]),
                ..Default::default()
            })
            .map_err(js)?;
        context
            .set_depth_stencil_state(Some(&state), 42)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.set_depth_stencil_state(None, 0).map_err(js)?;

        context.set_render_target(Some(&drawn_view)).map_err(js)?;
        let draw_args = [42u32, 3, 1, 0, 0];
        let args = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 20,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                },
                None,
                Some(bytemuck::bytes_of(&draw_args)),
            )
            .map_err(js)?;
        context
            .draw_instanced_indirect(renderer, &args, 4)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &copied, &drawn)
            .map_err(js)?;
        context
            .update_texture_2d(
                renderer,
                &copied,
                0,
                Some(Rect {
                    left: 1,
                    top: 1,
                    right: 2,
                    bottom: 2,
                }),
                TextureData {
                    bytes: &[0, 255, 0, 255],
                    row_pitch: 4,
                },
            )
            .map_err(js)?;
        context
            .update_buffer_with_renderer(renderer, &buffer, &[0; 32])
            .map_err(js)?;
        let dispatch_args = [42u32, 2, 1, 1];
        let args = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                },
                None,
                Some(bytemuck::bytes_of(&dispatch_args)),
            )
            .map_err(js)?;
        context.dispatch_indirect(renderer, &args, 4).map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &after, &buffer)
            .map_err(js)?;
        context.set_predication(None, false).map_err(js)?;

        for (memory, expected) in [(&before, initial), (&after, [7, 8, 9, 10, 11, 12, 13, 14])] {
            let map = context
                .map_buffer_with_renderer(renderer, memory, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "predicated compute/copy bytes: {:?}",
                    map.bytes()
                )));
            }
            map.unmap().map_err(js)?;
        }
        let blue = [0, 0, 255, 255];
        let red = [255, 0, 0, 255];
        for (texture, corner, middle) in [
            (&blocked, blue, blue),
            (&drawn, red, red),
            (&copied, red, [0, 255, 0, 255]),
            (&depth_color, blue, blue),
            (&depth_exec, red, red),
            (&ms_skip, blue, blue),
            (&ms_exec, [64, 0, 191, 255], [64, 0, 191, 255]),
            (&volume_skip, blue, blue),
            (&volume_exec, [0, 255, 0, 255], [0, 255, 0, 255]),
        ] {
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
            context
                .copy_texture_2d(renderer, &staging, texture)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let diagonal = map.row_pitch() as usize + 4;
            let bytes = map.bytes().unwrap();
            if (&bytes[..4], &bytes[diagonal..diagonal + 4]) != (&corner[..], &middle[..]) {
                return Err(js(format!(
                    "predicated texture pixels: {:?} {:?}",
                    &bytes[..4],
                    &bytes[diagonal..diagonal + 4]
                )));
            }
            map.unmap().map_err(js)?;
        }
        if count_reads()? != starting_reads {
            return Err(js("GPU-only predication mapped its query result"));
        }
        if observe_query(renderer, || context.get_occlusion_predicate_data(&visible)).await? != Some(true)
            || count_reads()? != starting_reads + 1.0
        {
            return Err(js("An explicit predicate observation did not map exactly one query result"));
        }
        Ok(())
    }
}
