#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_vertex_bounds(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };

        let renderer = &mut self.renderer;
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
        let target = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device.create_render_target_view(&target).map_err(js)?;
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
        let vertices: [f32; 11] = [-0.25, -0.25, 0., 1., 1., 0.25, 0.25, -0.25, 0., 1., 0.75];
        let geometry = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&[1u16, 0])),
            )
            .map_err(js)?;
        let vs = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let ps = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let layout = device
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
                        format: VertexFormat::Float2,
                        slot: 0,
                        offset: 16,
                        per_instance: false,
                    },
                ],
                &vs,
            )
            .map_err(js)?;
        context.set_render_target(Some(&view)).map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&geometry), 24, 0)
            .map_err(js)?;
        context
            .set_index_buffer(Some(&indices), IndexWidth::U16, 0)
            .map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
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

        let output = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(js)?;
        let uav = device
            .create_buffer_unordered_access_view(&output, 0..4)
            .map_err(js)?;
        let compute = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(
                0.5f32.to_bits(),
            ))
            .map_err(js)?;
        for case in 0..4 {
            context
                .clear_render_target_view(renderer, &view, [1., 1., 1., 1.])
                .map_err(js)?;
            if case == 3 {
                context.set_compute_shader(Some(&compute)).map_err(js)?;
                context
                    .set_compute_unordered_access_view(0, Some(&uav))
                    .map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context
                    .copy_buffer_region_with_renderer(renderer, &geometry, 16, &output, 0..4)
                    .map_err(js)?;
            }
            match case {
                0 => context.draw(renderer, 2, 0),
                1 | 3 => context.draw_indexed(renderer, 2, 0, 0),
                _ => context.draw(renderer, 2, 1 << 29),
            }
            .map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &target)
                .map_err(js)?;
            let mapped = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let pixels = mapped.bytes().unwrap();
            let left = [if case == 3 { 128 } else { 255 }, 64, 0, 255];
            for (pixel, rgba) in pixels.chunks_exact(4).enumerate() {
                let expected = match pixel {
                    9 => left,
                    10 => [0, 0, 0, 255],
                    _ => [255; 4],
                };
                if rgba != expected {
                    return Err(js(format!(
                        "vertex bounds case {case}, pixel {pixel}: {rgba:?}, expected {expected:?}"
                    )));
                }
            }
            mapped.unmap().map_err(js)?;
        }
        Ok(())
    }
}
