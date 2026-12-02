async fn verify_modern_texture_shapes(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use modern_shader_bytes as shader;
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, CpuAccess, InputElement, MapMode, Texture1DDesc,
            Texture2DDesc, TextureBind, TextureData, TextureUsage,
        },
        graphics::{
            AddressMode, Cull,
            modern::{Filter, SamplerDesc, TextureDimension, VertexFormat, Viewport},
            programmable::Assembly,
        },
        shaders::ShaderStage,
    };

    let context = device.immediate_context();
    context.clear_state().map_err(js)?;
    let vertex = device
        .create_vertex_shader(&shader::vertex_shader())
        .map_err(js)?;
    let element = |semantic, offset| InputElement {
        semantic,
        semantic_index: 0,
        offset,
        format: VertexFormat::Float4,
        slot: 0,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
        .map_err(js)?;
    let vertices: [[f32; 8]; 3] = [
        [-1., -1., 0.5, 1., 0., 1., 0., 1.],
        [-1., 3., 0.5, 1., 0., 1., 0., 1.],
        [3., -1., 0.5, 1., 0., 1., 0., 1.],
    ];
    let buffer = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&vertices) as u32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::bytes_of(&vertices)),
        )
        .map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&buffer), 32, 0)
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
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

    let sample = Texture2DDesc {
        width: 1,
        height: 1,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::SHADER_RESOURCE,
        usage: TextureUsage::Default,
    };
    let target = Texture2DDesc {
        width: 2,
        height: 2,
        bind: TextureBind::RENDER_TARGET,
        ..sample
    };
    let output = device.create_texture_2d(target, None).map_err(js)?;
    let rtv = device.create_render_target_view(&output).map_err(js)?;
    let readback = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..target
            },
            None,
        )
        .map_err(js)?;

    let multisample = device
        .create_multisampled_texture_2d(
            Texture2DDesc {
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                ..target
            },
            4,
        )
        .map_err(js)?;
    let ms_target = device.create_render_target_view(&multisample).map_err(js)?;
    let ms_view = device
        .create_shader_resource_view(&multisample, 0, 1)
        .map_err(js)?;
    let fill = device
        .create_pixel_shader(&shader::flat_pixel_shader())
        .map_err(js)?;
    context.set_render_target(Some(&ms_target)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &ms_target, [1., 0., 0., 1.])
        .map_err(js)?;
    context.set_blend_state(None, None, 1 << 1).map_err(js)?;
    context.set_pixel_shader(Some(&fill)).map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context.set_blend_state(None, None, u32::MAX).map_err(js)?;
    context.set_render_target(Some(&rtv)).map_err(js)?;

    let red = [91, 11, 12, 255];
    let green = [21, 93, 22, 255];
    let blue = [31, 32, 95, 255];
    let texels = [&red, &green, &blue].map(|bytes| TextureData {
        bytes,
        row_pitch: 4,
    });
    let line = |array_size, data: &[TextureData<'_>]| {
        device
            .create_texture_1d(
                Texture1DDesc {
                    width: 1,
                    mip_levels: 1,
                    array_size,
                    format: sample.format,
                    bind: sample.bind,
                    usage: sample.usage,
                },
                Some(data),
            )
            .map_err(js)
    };
    let one = line(1, &texels[..1])?;
    let many = line(2, &texels[..2])?;
    let one_view = device.create_shader_resource_view(&one, 0, 1).map_err(js)?;
    let many_view = device
        .create_shader_resource_view(&many, 0, 1)
        .map_err(js)?;
    let array = device
        .create_texture_2d_array(sample, 3, Some(&texels))
        .map_err(js)?;
    let array_view = device
        .create_shader_resource_view_at_layers(&array, TextureDimension::D2Array, 0, 1, 1, 2)
        .map_err(js)?;
    let cube_data = std::array::from_fn::<_, 12, _>(|face| texels[if face < 6 { 0 } else { 1 }]);
    let cubes = device
        .create_cube_texture_array(sample, 2, Some(&cube_data))
        .map_err(js)?;
    let cubes_view = device
        .create_shader_resource_view_at_layers(&cubes, TextureDimension::CubeArray, 0, 1, 6, 6)
        .map_err(js)?;
    let sampler = device
        .create_sampler_state(SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Point,
            u: AddressMode::Clamp,
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: f32::MAX,
        })
        .map_err(js)?;
    context
        .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
        .map_err(js)?;

    for (bytecode, view, expected) in [
        (
            shader::sample_pixel_shader(2),
            Some(&one_view),
            [12, 11, 91, 255],
        ),
        (
            shader::sample_pixel_shader(7),
            Some(&many_view),
            [12, 11, 91, 255],
        ),
        (
            shader::array_texture_load_shader(8),
            Some(&array_view),
            blue,
        ),
        (
            shader::sample_pixel_shader(10),
            Some(&cubes_view),
            [22, 93, 21, 255],
        ),
        (
            shader::multisample_texture_load_shader(4, 0),
            Some(&ms_view),
            [255, 0, 0, 255],
        ),
        (
            shader::multisample_texture_load_shader(4, 1),
            Some(&ms_view),
            [0, 255, 0, 255],
        ),
        (shader::multisample_texture_load_shader(0, 2), None, [0; 4]),
    ] {
        let pixel = device.create_pixel_shader(&bytecode).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, view)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &readback, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let actual = &map.bytes().unwrap()[..4];
        if actual != expected {
            return Err(js(format!(
                "D3D11 texture shape {:?} produced {actual:?}, expected {expected:?}",
                view.map(|view| view.dimension())
            )));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}
