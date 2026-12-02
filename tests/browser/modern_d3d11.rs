mod modern_shader_bytes {
    include!("../support/dxbc.rs");
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_d3d11(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 74;
        let extent = [canvas.width(), canvas.height()];
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = verify_dxbc_draw(&mut self.renderer, window, extent, capture).await;
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        result.and(cleanup)
    }
}

async fn verify_dxbc_draw(
    renderer: &mut Renderer,
    window: u64,
    extent: [u32; 2],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{self, BufferBind, BufferDesc, BufferUsage, Device, InputElement},
        dxgi,
        graphics::{
            Cull,
            modern::{VertexFormat, Viewport},
            programmable::{Assembly, IndexWidth},
        },
        shaders::ShaderStage,
    };
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(78)]).map_err(js)?;
    let adapter = factory.enum_adapter(0).map_err(js)?;
    if !matches!(
        direct3d11::qualify_feature_level(renderer, None),
        Err(direct3d11::Error::UNSUPPORTED)
    ) {
        return Err(js(
            "the shader draw slice unexpectedly qualified a full feature level",
        ));
    }
    let device = Device::new(adapter, renderer);
    let rgba8 = 28;
    let roles = direct3d11::queries::FORMAT_IA_VERTEX_BUFFER
        | direct3d11::queries::FORMAT_RENDER_TARGET
        | direct3d11::queries::FORMAT_DISPLAY;
    if device.feature_level().is_some()
        || device.check_format_support(rgba8).map_err(js)? != roles
        || device
            .check_multisample_quality_levels(rgba8, 1)
            .map_err(js)?
            != 1
        || device
            .check_multisample_quality_levels(rgba8, 4)
            .map_err(js)?
            != 0
    {
        return Err(js(
            "D3D11 format queries differ from the available draw path",
        ));
    }
    let context = device.immediate_context();
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width: extent[0],
                height: extent[1],
                format: PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Sequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent,
                },
            },
        )
        .await
        .map_err(js)?;
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
        .map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    let vs = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::pixel_shader())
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
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 16,
                    per_instance: false,
                },
            ],
            &vs,
        )
        .map_err(js)?;

    let vertices: [[f32; 8]; 6] = [
        [-1., -1., 0.5, 1., 1., 0.5, 0.25, 1.],
        [-1., 1., 0.5, 1., 1., 0.5, 0.25, 1.],
        [0., -1., 0.5, 1., 1., 0.5, 0.25, 1.],
        [0., -1., 0.5, 1., 0.25, 1., 0.5, 1.],
        [1., -1., 0.5, 1., 0.25, 1., 0.5, 1.],
        [1., 1., 0.5, 1., 0.25, 1., 0.5, 1.],
    ];
    let indices = [99u16, 4, 5, 6];
    let vertex = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&vertices) as u32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::cast_slice(&vertices)),
        )
        .map_err(js)?;
    let index = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&indices) as u32,
                bind: BufferBind::INDEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::cast_slice(&indices)),
        )
        .map_err(js)?;
    context.set_render_target(Some(&view)).map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_pixel_shader(Some(&ps)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: extent[0] as f32,
            height: extent[1] as f32,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&vertex), 32, 0)
        .map_err(js)?;
    context
        .set_index_buffer(Some(&index), IndexWidth::U16, 0)
        .map_err(js)?;

    for repetitions in [1, 20] {
        let prior = renderer.statistics();
        context
            .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
            .map_err(js)?;
        for _ in 0..repetitions {
            context.draw(renderer, 3, 0).map_err(js)?;
            context.draw_indexed(renderer, 3, 1, -1).map_err(js)?;
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        capture.call0(&JsValue::NULL)?;
        let next = renderer.statistics();
        if next.render_passes != prior.render_passes + 1
            || next.draws != prior.draws + 2 * repetitions
            || next.batches != prior.batches + 1
            || next.readbacks != prior.readbacks
            || next.texture_bytes_uploaded != prior.texture_bytes_uploaded
            || repetitions > 1
                && (next.geometry_bytes_uploaded != prior.geometry_bytes_uploaded
                    || next.cached_pipelines != prior.cached_pipelines)
        {
            return Err(js(
                "D3D11 draws did not batch or reuse their resident input data",
            ));
        }
    }

    let vs = device
        .create_vertex_shader(&modern_shader_bytes::constant_vertex_shader())
        .map_err(js)?;
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::constant_pixel_shader())
        .map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_pixel_shader(Some(&ps)).map_err(js)?;
    let constant_desc = BufferDesc {
        byte_width: 16,
        bind: BufferBind::CONSTANT,
        usage: BufferUsage::Default,
    };
    let vertex_data = [1f32, 0.5, 1., 1.];
    let pixel_data = [0.5f32, 1., 0.5, 1.];
    let vc = device
        .create_buffer(constant_desc, Some(bytemuck::bytes_of(&vertex_data)))
        .map_err(js)?;
    let pc = device
        .create_buffer(constant_desc, Some(bytemuck::bytes_of(&pixel_data)))
        .map_err(js)?;
    context
        .set_constant_buffer(ShaderStage::Vertex, 1, Some(&vc))
        .map_err(js)?;
    context
        .set_constant_buffer(ShaderStage::Pixel, 1, Some(&pc))
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context
        .update_buffer(&pc, bytemuck::bytes_of(&[0.5f32, 1., 1., 1.]))
        .map_err(js)?;
    context.draw_indexed(renderer, 3, 1, -1).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let vertex_ids = device
        .create_vertex_shader(&modern_shader_bytes::id_vertex_shader())
        .map_err(js)?;
    let flat = device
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
    let id_layout = device
        .create_input_layout(&[position], &vertex_ids)
        .map_err(js)?;
    let offsets = [99u16, 2, 3, 4];
    let id_indices = device
        .create_buffer(index.desc(), Some(bytemuck::bytes_of(&offsets)))
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex_ids)).map_err(js)?;
    context.set_pixel_shader(Some(&flat)).map_err(js)?;
    context.set_input_layout(Some(&id_layout)).map_err(js)?;
    context
        .set_index_buffer(Some(&id_indices), IndexWidth::U16, 0)
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw_instanced(renderer, 3, 2, 3, 5).map_err(js)?;
    context
        .draw_indexed_instanced(renderer, 3, 1, 1, -2, 7)
        .map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let vertex = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let extrema = device
        .create_pixel_shader(&modern_shader_bytes::extrema_pixel_shader())
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
    context.set_pixel_shader(Some(&extrema)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let denorm = device
        .create_pixel_shader(&modern_shader_bytes::denorm_pixel_shader())
        .map_err(js)?;
    context.set_pixel_shader(Some(&denorm)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let (vertex, pixel) = modern_shader_bytes::varying_shaders(17);
    let vs = device.create_vertex_shader(&vertex).map_err(js)?;
    let ps = device.create_pixel_shader(&pixel).map_err(js)?;
    let layout = device.create_input_layout(&[position], &vs).map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_pixel_shader(Some(&ps)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    if context.draw(renderer, 3, 0) != Err(direct3d11::Error::UNSUPPORTED) {
        return Err(js("D3D11 linkage exceeded the negotiated interstage limit"));
    }
    context.flush(renderer).map_err(js)?;
    Ok(())
}
