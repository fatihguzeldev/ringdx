#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_resource_lod(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, SamplerDesc, SamplerOptions, Texture2DDesc, TextureBind, TextureData,
                TextureResource, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, Compare, Cull, TypedFormat,
                modern::{Filter, VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::{
                ShaderStage,
                dxbc::TextureDimension,
            },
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

        let read_pixel = async |renderer: &mut Renderer| -> Result<[u8; 4], JsValue> {
            context
                .copy_texture_2d(renderer, &staging, &target)
                .map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = read.bytes().unwrap()[..4].try_into().unwrap();
            read.unmap().map_err(js)?;
            Ok(actual)
        };
        let red = [255u8, 0, 0, 255];
        let green = [0u8, 255, 0, 255];
        let base = red.repeat(4);
        let mip_data = [
            TextureData { bytes: &base, row_pitch: 8 },
            TextureData { bytes: &green, row_pitch: 4 },
        ];
        let mips = Texture2DDesc {
            mip_levels: 2,
            bind: TextureBind::SHADER_RESOURCE,
            ..desc
        };
        let texture = device.create_texture_2d(mips, Some(&mip_data)).map_err(js)?;
        let resource = TextureResource::Texture2D(texture.clone());
        let source = device.create_shader_resource_view(&texture, 0, 2).map_err(js)?;
        let tail = device.create_shader_resource_view(&texture, 1, 1).map_err(js)?;
        let sampler_desc = SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Linear,
            u: AddressMode::Clamp,
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: f32::MAX,
        };
        let biased = device.create_biased_sampler_state(
            SamplerDesc { lod_min: 0.75, ..sampler_desc }, 0.5
        ).map_err(js)?;
        let lod = device.create_pixel_shader(&modern_shader_bytes::lod_pixel_shader(0x50, 3)).map_err(js)?;
        context.set_pixel_shader(Some(&lod)).map_err(js)?;
        context.set_sampler(ShaderStage::Pixel, 2, Some(&biased)).map_err(js)?;
        for (counted, texture, expected) in [
            (false, Some(&source), [191, 128, 0, 255]),
            (false, None, [0, 0, 0, 255]),
            (true, Some(&source), [191, 128, 0, 255]),
        ] {
            context.set_shader_resource(ShaderStage::Pixel, 4, texture).map_err(js)?;
            let query = counted.then(|| device.create_occlusion_query()).transpose().map_err(js)?;
            if let Some(query) = &query {
                context.begin_occlusion_query(query).map_err(js)?;
            }
            context.draw(renderer, 3, 0).map_err(js)?;
            if let Some(query) = &query {
                context.end_occlusion_query(renderer, query).map_err(js)?;
            }
            let actual = read_pixel(renderer).await?;
            if actual != expected {
                return Err(js(format!("D3D11 lod with counted={counted}: {actual:?}, expected {expected:?}")));
            }
        }

        let sampler = device.create_sampler_state(SamplerDesc { lod_max: 0.25, ..sampler_desc }).map_err(js)?;
        let sample = device.create_pixel_shader(&modern_shader_bytes::sample_level_pixel_shader(0.)).map_err(js)?;
        let load = device.create_pixel_shader(&modern_shader_bytes::load_pixel_shader(3, [0; 4])).map_err(js)?;
        let gather = device.create_pixel_shader(&modern_shader_bytes::gather_pixel_shader(
            3, [0.5, 0.5, 0., 0.], 0, None, None, false,
        )).map_err(js)?;
        context.set_sampler(ShaderStage::Pixel, 2, Some(&sampler)).map_err(js)?;
        for (program, texture, minimum, expected) in [
            (&sample, &source, 0.5, [128, 128, 0, 255]),
            (&sample, &source, 1.0, green),
            (&sample, &source, 1.25, [0; 4]),
            (&sample, &source, 0.0, red),
            (&load, &source, 0.75, [0, 0, 255, 255]),
            (&load, &source, 1.0, [0; 4]),
            (&load, &tail, 1.0, green),
            (&load, &tail, 1.25, [0; 4]),
            (&gather, &source, 0.75, [255; 4]),
            (&gather, &source, 1.0, [0; 4]),
            (&lod, &source, 0.75, [191, 0, 0, 255]),
            (&lod, &source, 1.25, [0, 0, 0, 255]),
        ] {
            context.set_pixel_shader(Some(program)).map_err(js)?;
            context.set_shader_resource(ShaderStage::Pixel, 4, Some(texture)).map_err(js)?;
            context.set_resource_min_lod(&resource, minimum).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            let actual = read_pixel(renderer).await?;
            if actual != expected {
                return Err(js(format!("D3D11 texture minimum {minimum}: {actual:?}, expected {expected:?}")));
            }
        }

        context.set_pixel_shader(Some(&sample)).map_err(js)?;
        context.set_resource_min_lod(&resource, 0.0).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        if read_pixel(renderer).await? != red {
            return Err(js("D3D11 deferred minimum test needs the previous red mip"));
        }
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_resource_min_lod(&resource, 1.0).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        context.execute_command_list(renderer, &commands).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        if read_pixel(renderer).await? != green {
            return Err(js("D3D11 restored command list reused stale resource minimum"));
        }

        let cube = device.create_cube_texture_array(mips, 1, Some(&mip_data.repeat(6))).map_err(js)?;
        let cube_resource = TextureResource::Texture2D(cube.clone());
        let cube_view = device.create_shader_resource_view_at_layers(
            &cube, TextureDimension::Cube, 0, 2, 0, 6
        ).map_err(js)?;
        let cube_sample = device.create_pixel_shader(&modern_shader_bytes::sample_pixel_shader(6)).map_err(js)?;
        context.set_pixel_shader(Some(&cube_sample)).map_err(js)?;
        context.set_shader_resource(ShaderStage::Pixel, 4, Some(&cube_view)).map_err(js)?;
        for (minimum, expected) in [
            (0., [0, 0, 255, 255]),
            (0.5, [0, 128, 128, 255]),
            (1., green),
            (1.25, [0; 4]),
            (0., [0, 0, 255, 255]),
        ] {
            context.set_resource_min_lod(&cube_resource, minimum).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            let actual = read_pixel(renderer).await?;
            if actual != expected {
                return Err(js(format!("D3D11 cube minimum {minimum}: {actual:?}, expected {expected:?}")));
            }
        }
        let depth_mips = [[0.75f32; 4], [0.75; 4]];
        let depth = device
            .create_texture_2d(
                Texture2DDesc { format: PixelFormat::Typed(TypedFormat::R32Float), ..mips },
                Some(&[
                    TextureData { bytes: bytemuck::bytes_of(&depth_mips[0]), row_pitch: 8 },
                    TextureData { bytes: bytemuck::bytes_of(&depth_mips[1][0]), row_pitch: 4 },
                ]),
            )
            .map_err(js)?;
        let depth_view = device.create_shader_resource_view(&depth, 0, 2).map_err(js)?;
        let depth_resource = TextureResource::Texture2D(depth);
        let gather_compare = device
            .create_pixel_shader(&modern_shader_bytes::gather_pixel_shader(
                3, [0.5, 0.5, 0., 0.], 0, Some(0.5), None, false,
            ))
            .map_err(js)?;
        let sampler = device
            .create_sampler_state_with_options(
                sampler_desc,
                SamplerOptions { comparison: Some(Compare::Greater), ..Default::default() },
            )
            .map_err(js)?;
        context.set_sampler(ShaderStage::Pixel, 2, Some(&sampler)).map_err(js)?;
        context.set_pixel_shader(Some(&gather_compare)).map_err(js)?;
        context.set_shader_resource(ShaderStage::Pixel, 4, Some(&depth_view)).map_err(js)?;
        for (minimum, expected) in [(0.75, [0; 4]), (1.0, [255; 4])] {
            context.set_resource_min_lod(&depth_resource, minimum).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            let actual = read_pixel(renderer).await?;
            if actual != expected {
                return Err(js(format!("D3D11 GatherCmp minimum {minimum}: {actual:?}, expected {expected:?}")));
            }
        }
        Ok(())
    }
}
