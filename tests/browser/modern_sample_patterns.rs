#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_sample_patterns(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, Error, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Cull,
                modern::{SamplePattern, VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let position = InputElement {
            semantic: "POSITION",
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset: 0,
            per_instance: false,
        };
        let color = InputElement {
            semantic: "COLOR",
            offset: 16,
            ..position
        };
        let layout = device
            .create_input_layout(&[position, color], &vertex)
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([
                0., 1., 0., 0.25,
            ]))
            .map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        let vertices = |right| {
            let vertex = |x, y| [x, y, 0.5, 1., 0., 1., 0., 1.];
            [
                vertex(-1., -1.),
                vertex(right, -1.),
                vertex(-1., 1.),
                vertex(-1., 1.),
                vertex(right, -1.),
                vertex(right, 1.),
            ]
        };
        let narrow = vertices(-0.2_f32);
        let wide = vertices(0.2_f32);
        let buffer = |vertices: &[[f32; 8]; 6]| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: size_of_val(vertices) as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Immutable,
                    },
                    Some(bytemuck::bytes_of(vertices)),
                )
                .map_err(js)
        };
        let narrow = buffer(&narrow)?;
        let wide = buffer(&wide)?;
        let desc = Texture2DDesc {
            width: 1,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let resolved = device.create_texture_2d(desc, None).map_err(js)?;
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

        for (samples, standard_green) in [(4, 128), (8, 96)] {
            let standard = device
                .create_multisampled_texture_2d_with_pattern(
                    desc,
                    samples,
                    1,
                    SamplePattern::Standard,
                )
                .map_err(js)?;
            let center = device
                .create_multisampled_texture_2d_with_pattern(
                    desc,
                    samples,
                    1,
                    SamplePattern::Center,
                )
                .map_err(js)?;
            if ctx.copy_texture_2d(renderer, &center, &standard) != Err(Error::INVALID_ARGUMENT) {
                return Err(js("Multisample copy accepted different quality patterns"));
            }

            for (texture, buffer, expected_green, expected_alpha) in [
                (&standard, &narrow, standard_green, None),
                (&center, &narrow, 0, Some(255)),
                (&center, &wide, 255, Some(64)),
            ] {
                let rtv = device.create_render_target_view(texture).map_err(js)?;
                ctx.clear_render_target_view(renderer, &rtv, [0., 0., 0., 1.])
                    .map_err(js)?;
                ctx.set_render_target(Some(&rtv)).map_err(js)?;
                ctx.set_vertex_buffer(0, Some(buffer), 32, 0).map_err(js)?;
                ctx.draw(renderer, 6, 0).map_err(js)?;
                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (texture, 0, 0))
                    .map_err(js)?;
                ctx.copy_texture_2d(renderer, &staging, &resolved)
                    .map_err(js)?;
                let map = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let bytes = map.bytes().unwrap();
                if bytes[..3] != [0, expected_green, 0]
                    || expected_alpha.is_some_and(|alpha| bytes[3] != alpha)
                {
                    return Err(js(format!(
                        "{samples}x {:?} coverage produced {:?}; expected green {expected_green} and alpha {expected_alpha:?}",
                        texture.sample_pattern(),
                        &bytes[..4],
                    )));
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}
