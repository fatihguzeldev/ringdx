#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_sample_patterns(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, Error, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Cull, TypedFormat,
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
        let output_desc = BufferDesc {
            byte_width: 64,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let output = device
            .create_storage_buffer(output_desc, BufferLayout::Structured { stride: 16 }, None)
            .map_err(js)?;
        let query_results = device
            .create_buffer(
                BufferDesc { bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..output_desc },
                None,
            )
            .map_err(js)?;
        let uav = device.create_buffer_unordered_access_view(&output, 0..4).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&uav)).map_err(js)?;
        for (array, sample, samples, pattern, expected_offset) in [
            (false, 0, 4, SamplePattern::Default, [-0.125f32, -0.375]),
            (false, 0, 4, SamplePattern::Standard, [-0.125, -0.375]),
            (false, 7, 8, SamplePattern::Standard, [0.4375, -0.4375]),
            (true, 5, 8, SamplePattern::Standard, [-0.4375, -0.0625]),
            (true, 1, 4, SamplePattern::Standard, [0.375, -0.125]),
            (true, 2, 4, SamplePattern::Center, [0., 0.]),
            (false, 0, 0, SamplePattern::Default, [0., 0.]),
        ] {
            let shader = device
                .create_compute_shader(&modern_shader_bytes::compute_ms_query_shader(array, sample))
                .map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            let srv = if samples != 0 {
                let texture = device
                    .create_multisampled_texture_2d_with_pattern(
                        Texture2DDesc { bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE, ..desc },
                        samples, if array { 2 } else { 1 }, pattern,
                    )
                    .map_err(js)?;
                Some(device.create_shader_resource_view(&texture, 0, 1).map_err(js)?)
            } else {
                None
            };
            ctx.set_compute_texture_resource(4, srv.as_ref()).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &query_results, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &query_results, MapMode::Read).await.map_err(js)?;
            let values = [
                [samples, 0, 0, 0],
                [0, (samples as f32).to_bits(), 0, 0],
                [expected_offset[0].to_bits(), expected_offset[1].to_bits(), 0, 0],
                [0; 4],
            ];
            if map.bytes() != Some(bytemuck::bytes_of(&values)) {
                return Err(js(format!("{samples}x {pattern:?} array={array} sample={sample}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }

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
        let full = buffer(&vertices(1.0))?;
        ctx.set_vertex_buffer(0, Some(&full), 32, 0).map_err(js)?;
        let desc = Texture2DDesc { format: PixelFormat::Typed(TypedFormat::Rgba16Float), ..desc };
        let resolved = device.create_texture_2d(desc, None).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        for (samples, pattern, sample, expected) in [
            (4, SamplePattern::Default, 0, [0x4400u16, 0xb000, 0xb600, 0x3c00]),
            (8, SamplePattern::Standard, 7, [0x4800, 0x3700, 0xb700, 0x3c00]),
            (4, SamplePattern::Center, 0, [0x4400, 0, 0, 0x3c00]),
            (1, SamplePattern::Default, 0, [0x3c00, 0, 0, 0x3c00]),
        ] {
            let pixel = device.create_pixel_shader(&modern_shader_bytes::raster_sample_query_shader(sample)).map_err(js)?;
            ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
            let target = if samples == 1 {
                device.create_texture_2d(desc, None).map_err(js)?
            } else {
                device.create_multisampled_texture_2d_with_pattern(desc, samples, 1, pattern).map_err(js)?
            };
            let rtv = device.create_render_target_view(&target).map_err(js)?;
            ctx.set_render_target(Some(&rtv)).map_err(js)?;
            ctx.draw(renderer, 6, 0).map_err(js)?;
            ctx.set_render_target(None).map_err(js)?;
            let source = if samples == 1 {
                &target
            } else {
                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&target, 0, 0)).map_err(js)?;
                &resolved
            };
            ctx.copy_texture_2d(renderer, &staging, source).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..8] != *bytemuck::bytes_of(&expected) {
                return Err(js(format!("Rasterizer sample query {samples}x {pattern:?}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        let vertex = device.create_vertex_shader(&modern_shader_bytes::pull_interpolation_vertex_shader()).map_err(js)?;
        let layout = device.create_input_layout(&[position, color], &vertex).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        let triangle = [
            [-1f32, -1., 0.5, 1., 0., 0., 0., 1.],
            [6., -2., 1., 2., 2., 0., 0., 1.],
            [-1., 3., 0.5, 1., 0., 0., 0., 1.],
        ];
        let vertices = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&triangle) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&triangle))).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vertices), 32, 0).map_err(js)?;
        let target = device.create_multisampled_texture_2d_with_pattern(Texture2DDesc {
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE, ..desc
        }, 8, 1, SamplePattern::Standard).map_err(js)?;
        let rtv = device.create_render_target_view(&target).map_err(js)?;
        let srv = device.create_shader_resource_view(&target, 0, 1).map_err(js)?;
        let load = device.create_compute_shader(&modern_shader_bytes::compute_ms_load_shader(8, 7)).map_err(js)?;
        ctx.set_compute_shader(Some(&load)).map_err(js)?;
        ctx.set_blend_state(None, None, 1 << 7).map_err(js)?;
        for (mode, relative, quad) in [(4, false, false), (4, true, true), (2, false, false), (1, false, false)] {
            let pixel = device.create_pixel_shader(&modern_shader_bytes::pull_interpolation_pixel_shader(mode, relative, quad)).map_err(js)?;
            ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
            ctx.set_render_target(Some(&rtv)).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.set_render_target(None).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.set_compute_texture_resource(4, None).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &query_results, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &query_results, MapMode::Read).await.map_err(js)?;
            let mut expected = [9. / 16., 1. / 16., 15. / 16., 1.];
            for value in &mut expected[..3] {
                *value = match mode { 1 => 0., 2 => 2. * *value / (4. - *value), _ => *value };
            }
            let actual: Vec<_> = map.bytes().unwrap()[..16].chunks_exact(4)
                .map(|lane| f32::from_le_bytes(lane.try_into().unwrap())).collect();
            if !actual.iter().zip(expected).all(|(actual, expected)| (actual - expected).abs() < 0.001) {
                return Err(js(format!("Pull interpolation mode={mode}, relative={relative}, quad={quad}: {actual:?}, expected {expected:?}")));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}
