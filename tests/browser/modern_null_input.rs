#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_null_input(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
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
        let vertices = [
            [-1f32, 1., 0., 1.],
            [3., 1., 0., 1.],
            [-1., -3., 0., 1.],
            [0.25, -0.25, 0., 1.],
        ];
        let create_vertex = |bytes: &[u8]| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: bytes.len() as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Immutable,
                    },
                    Some(bytes),
                )
                .map_err(js)
        };
        let geometry = create_vertex(bytemuck::bytes_of(&vertices))?;
        let red = create_vertex(bytemuck::bytes_of(&1f32))?;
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
                        format: VertexFormat::Float1,
                        slot: 1,
                        offset: 0,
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
            .set_vertex_buffer(0, Some(&geometry), 16, 0)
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
            .clear_render_target_view(renderer, &view, [1., 1., 1., 1.])
            .map_err(js)?;

        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &target)
            .map_err(js)?;
        let mapped = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let pixels = mapped.bytes().unwrap();
        if pixels.iter().any(|&value| value != 0) {
            return Err(js(format!(
                "null Float1 must also set the missing alpha to zero: {pixels:?}"
            )));
        }
        mapped.unmap().map_err(js)?;

        context.set_vertex_buffer(1, Some(&red), 0, 0).map_err(js)?;
        context
            .set_index_buffer(None, IndexWidth::U32, 0)
            .map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context
            .draw_indexed(renderer, 1, u32::MAX - 1, 3)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &target)
            .map_err(js)?;
        let mapped = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let pixels = mapped.bytes().unwrap();
        let actual = pixels
            .chunks_exact(4)
            .enumerate()
            .filter(|(_, pixel)| *pixel != [0, 0, 0, 0])
            .collect::<Vec<_>>();
        if actual != [(10, [255, 0, 0, 255].as_slice())] {
            return Err(js(format!(
                "null index must fetch vertex BaseVertexLocation: {actual:?}"
            )));
        }
        mapped.unmap().map_err(js)?;
        Ok(())
    }
}
