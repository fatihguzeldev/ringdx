#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_uniform_shader_indices(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(202)]).map_err(js)?;
        let device = Device::new(
            factory.enum_adapter(0).map_err(js)?,
            &CountedOcclusionProbe(renderer),
        );
        let context = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let input = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            slot: 0,
            offset,
            format: VertexFormat::Float4,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[input("POSITION", 0), input("COLOR", 16)], &vertex)
            .map_err(js)?;
        let vertices = [
            [-1f32, 1., 0.5, 1., 0., 0., 0., 1.],
            [3., 1., 0.5, 1., 0., 0., 0., 1.],
            [-1., -3., 0.5, 1., 0., 0., 0., 1.],
        ];
        let positions = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    usage: BufferUsage::Immutable,
                    bind: BufferBind::VERTEX,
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
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_render_target(Some(&view)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&positions), 32, 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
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

        let constant = |data: &[u8]| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: data.len() as u32,
                        usage: BufferUsage::Immutable,
                        bind: BufferBind::CONSTANT,
                    },
                    Some(data),
                )
                .map_err(js)
        };
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::uniform_cb_slot_pixel_shader())
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let cb3 = constant(bytemuck::bytes_of(&[[0f32; 4], [0., 0.25, 0., 0.]]))?;
        let cb5 = constant(bytemuck::bytes_of(&[[0f32, 0.5, 0., 0.], [0.; 4]]))?;
        context
            .set_constant_buffer(ShaderStage::Pixel, 3, Some(&cb3))
            .map_err(js)?;
        context
            .set_constant_buffer(ShaderStage::Pixel, 5, Some(&cb5))
            .map_err(js)?;
        for counted in [false, true] {
            for (slot, vector, green) in
                [(0u32, 1, 64), (2, 0, 128), (1, 0, 0), (0, 2, 0), (35, 0, 0)]
            {
                let selection = constant(bytemuck::bytes_of(&[slot, vector, 0, 0]))?;
                context
                    .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                    .map_err(js)?;
                let query = counted
                    .then(|| device.create_occlusion_query())
                    .transpose()
                    .map_err(js)?;
                if let Some(query) = &query {
                    context.begin_occlusion_query(query).map_err(js)?;
                }
                context.draw(renderer, 3, 0).map_err(js)?;
                if let Some(query) = &query {
                    context.end_occlusion_query(renderer, query).map_err(js)?;
                }
                context
                    .copy_texture_2d(renderer, &staging, &target)
                    .map_err(js)?;
                let read = context
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let actual = &read.bytes().unwrap()[..4];
                if actual != [64, green, 0, 255] {
                    return Err(js(format!(
                        "Uniform cb base+{slot}, vector {vector}, counted={counted}: {actual:?}"
                    )));
                }
                read.unmap().map_err(js)?;
                if let Some(query) = &query
                    && context.get_occlusion_query_data(query).map_err(js)? != Some(4)
                {
                    return Err(js(
                        "Uniform CB selection skipped samples in the numeric draw",
                    ));
                }
            }
        }
        Ok(())
    }
}
