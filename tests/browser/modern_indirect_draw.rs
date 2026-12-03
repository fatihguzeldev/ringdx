#[wasm_bindgen]
impl Probe {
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
