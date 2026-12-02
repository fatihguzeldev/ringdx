#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_constant_slots(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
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
        map.unmap().map_err(js)
    }
}
