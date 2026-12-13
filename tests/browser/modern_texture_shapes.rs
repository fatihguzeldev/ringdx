async fn verify_modern_texture_shapes(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use modern_shader_bytes as shader;
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, InputElement,
            MapMode, SamplerOptions, Texture1DDesc, Texture2DDesc, TextureBind, TextureData,
            TextureUsage,
        },
        graphics::{
            AddressMode, Compare, Cull, StencilOp, StencilState,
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

    let multisample_desc = Texture2DDesc {
        bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
        ..target
    };
    let multisample = device
        .create_multisampled_texture_2d(multisample_desc, 4)
        .map_err(js)?;
    let copied = device
        .create_multisampled_texture_2d(multisample_desc, 4)
        .map_err(js)?;
    let ms_target = device.create_render_target_view(&multisample).map_err(js)?;
    let ms_view = device
        .create_shader_resource_view(&copied, 0, 1)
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
    context
        .copy_texture_2d(renderer, &copied, &multisample)
        .map_err(js)?;
    context.set_blend_state(None, None, u32::MAX).map_err(js)?;
    context.set_render_target(Some(&rtv)).map_err(js)?;
    context
        .resolve_texture_2d(renderer, (&output, 0, 0), (&copied, 0, 0))
        .map_err(js)?;
    context
        .copy_texture_2d(renderer, &readback, &output)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    if map.bytes().unwrap()[..4] != [191, 64, 0, 255] {
        return Err(js(
            "a copy of 4x samples did not preserve their explicit resolve",
        ));
    }
    map.unmap().map_err(js)?;

    if device.check_multisample_quality_levels(20, 4).map_err(js)? == 1 {
        let desc = Texture2DDesc {
            format: PixelFormat::Z32FloatS8,
            bind: TextureBind::DEPTH_STENCIL,
            ..target
        };
        let source = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let dest = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let source_view = device.create_depth_stencil_view(&source, 0).map_err(js)?;
        let dest_view = device.create_depth_stencil_view(&dest, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &source_view, Some(0.75), Some(7))
            .map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &dest_view, Some(0.25), Some(3))
            .map_err(js)?;
        context
            .copy_texture_region(renderer, (&dest, 0, [0, 0]), (&source, 0, None))
            .map_err(js)?;
        let face = StencilState {
            test: Compare::Equal,
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: StencilOp::Keep,
            read_mask: 0xff,
            write_mask: 0,
        };
        let depth = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_compare: Compare::Less,
                stencil: Some([face; 2]),
                ..Default::default()
            })
            .map_err(js)?;
        context
            .set_render_targets(Some(&ms_target), Some(&dest_view))
            .map_err(js)?;
        context
            .set_depth_stencil_state(Some(&depth), 7)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &ms_target, [1., 0., 0., 1.])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .resolve_texture_2d(renderer, (&output, 0, 0), (&multisample, 0, 0))
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &readback, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..4] != [0, 255, 0, 255] {
            return Err(js("a 4x subresource copy changed depth or stencil tests"));
        }
        map.unmap().map_err(js)?;
        context.set_render_targets(Some(&rtv), None).map_err(js)?;
        context.set_depth_stencil_state(None, 0).map_err(js)?;
    }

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
    use ringdx::direct3d11::Texture3DDesc;
    for (format, stored, expected) in [
        (PixelFormat::Rg8Unorm, &[255, 64][..], [0, 64, 255, 255]),
        (PixelFormat::A8Unorm, &[128][..], [0, 0, 0, 128]),
    ] {
        let desc = Texture3DDesc {
            width: 1,
            height: 1,
            depth: 2,
            mip_levels: 1,
            format,
            bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let volume = device.create_texture_3d(desc, None).map_err(js)?;
        let target = device
            .create_volume_render_target_view(&volume, 0, 0, 2)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [1., 0.25, 0., 0.5])
            .map_err(js)?;
        let staging = device
            .create_texture_3d(
                Texture3DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_texture_3d(renderer, &staging, &volume)
            .map_err(js)?;
        let map = context
            .map_texture_3d(renderer, &staging, 0, MapMode::Read)
            .await
            .map_err(js)?;
        assert_eq!((map.row_pitch(), map.slice_pitch()), (4, 4));
        for slice in map.bytes().unwrap().chunks_exact(4) {
            assert_eq!(&slice[..stored.len()], stored, "{format:?} volume staging");
        }
        map.unmap().map_err(js)?;
        let volume = device
            .create_volume_shader_resource_view(&volume, 0, 1)
            .map_err(js)?;
        let cube = device
            .create_texture_cube(
                Texture2DDesc { format, ..sample },
                Some(
                    &[TextureData {
                        bytes: stored,
                        row_pitch: stored.len() as u32,
                    }; 6],
                ),
            )
            .map_err(js)?;
        let cube = device
            .create_shader_resource_view(&cube, 0, 1)
            .map_err(js)?;
        for (dimension, view) in [(5, volume), (6, cube)] {
            let pixel = device
                .create_pixel_shader(&shader::sample_pixel_shader(dimension))
                .map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(&view))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .copy_texture_2d(renderer, &readback, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            assert_eq!(
                map.bytes().unwrap()[..4],
                expected,
                "{format:?} sampled {:?}",
                view.dimension()
            );
            map.unmap().map_err(js)?;
        }
    }
    let source = device
        .create_texture_2d(sample, Some(&texels[..1]))
        .map_err(js)?;
    let source_view = device
        .create_shader_resource_view(&source, 0, 1)
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(&shader::sample_pixel_shader(3))
        .map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&source_view))
        .map_err(js)?;
    let anisotropic = SamplerDesc {
        min: Filter::Linear,
        mag: Filter::Linear,
        mip: Filter::Linear,
        ..sampler.desc()
    };
    let four = device
        .create_anisotropic_sampler_state(anisotropic, 4)
        .map_err(js)?;
    let sixteen = device
        .create_anisotropic_sampler_state(anisotropic, 16)
        .map_err(js)?;
    for state in [&four, &sixteen, &four] {
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(state))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
    }
    context
        .copy_texture_2d(renderer, &readback, &output)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    if map.bytes().unwrap()[..4] != [12, 11, 91, 255] {
        return Err(js(
            "D3D11 anisotropic texture sample produced the wrong color",
        ));
    }
    map.unmap().map_err(js)?;
    let mips = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 2,
                ..sample
            },
            Some(&[
                TextureData {
                    bytes: &red.repeat(4),
                    row_pitch: 8,
                },
                texels[1],
            ]),
        )
        .map_err(js)?;
    let mips_view = device
        .create_shader_resource_view(&mips, 0, 2)
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&mips_view))
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(&shader::sample_level_pixel_shader(0.))
        .map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    let biased = device
        .create_biased_sampler_state(sampler.desc(), 1.)
        .map_err(js)?;
    let packed = device
        .create_multisampled_texture_2d(multisample_desc, 8)
        .map_err(js)?;
    let packed_target = device.create_render_target_view(&packed).map_err(js)?;
    for (software, state, expected) in [
        (false, &sampler, red),
        (false, &biased, green),
        (false, &sampler, red),
        (true, &sampler, red),
        (true, &biased, green),
        (true, &sampler, red),
    ] {
        context
            .set_render_target(Some(if software { &packed_target } else { &rtv }))
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(state))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        if software {
            context
                .resolve_texture_2d(renderer, (&output, 0, 0), (&packed, 0, 0))
                .map_err(js)?;
        }
        context
            .copy_texture_2d(renderer, &readback, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..4] != expected {
            return Err(js(format!(
                "D3D11 SampleLevel sampler bias chose the wrong mip: {:?}",
                map.bytes()
            )));
        }
        map.unmap().map_err(js)?;
    }
    let addressed = device
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                mip_levels: 2,
                ..sample
            },
            Some(&[
                TextureData {
                    bytes: &[
                        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                    ],
                    row_pitch: 16,
                },
                TextureData {
                    bytes: &[255, 0, 255, 255, 0, 255, 255, 255],
                    row_pitch: 8,
                },
            ]),
        )
        .map_err(js)?;
    let addressed_view = device
        .create_shader_resource_view(&addressed, 0, 2)
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&addressed_view))
        .map_err(js)?;
    let options = SamplerOptions {
        mirror_once: [true, false, false],
        ..Default::default()
    };
    let mirror_point = device
        .create_sampler_state_with_options(sampler.desc(), options)
        .map_err(js)?;
    let mirror_linear = device
        .create_sampler_state_with_options(anisotropic, options)
        .map_err(js)?;
    let mirror_aniso = device
        .create_sampler_state_with_options(
            anisotropic,
            SamplerOptions {
                max_anisotropy: Some(4),
                ..options
            },
        )
        .map_err(js)?;
    for (u, level, offset, gradient, sampler, expected) in [
        (-0.5, 0., 0, false, &mirror_point, [0, 255, 0, 255]),
        (-0.375, 0., 1, false, &mirror_point, [255, 0, 0, 255]),
        (-1.625, 0., 0, false, &mirror_point, [255, 255, 0, 255]),
        (-0.5, 0., 0, false, &mirror_linear, [0, 128, 128, 255]),
        (-0.375, 0.5, 1, false, &mirror_linear, [255, 0, 128, 255]),
        (-0.25, 1., 0, true, &mirror_aniso, [128, 64, 64, 255]),
    ] {
        let pixel = device
            .create_pixel_shader(&shader::addressed_sample_pixel_shader(
                u, level, offset, gradient,
            ))
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(sampler))
            .map_err(js)?;
        for software in [false, true] {
            context
                .set_render_target(Some(if software { &packed_target } else { &rtv }))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            if software {
                context
                    .resolve_texture_2d(renderer, (&output, 0, 0), (&packed, 0, 0))
                    .map_err(js)?;
            }
            context
                .copy_texture_2d(renderer, &readback, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap()[..4] != expected {
                return Err(js(format!(
                    "D3D11 MirrorOnce {u}, {level}, {offset}, {gradient}, software {software}: {:?} expected {expected:?}",
                    &map.bytes().unwrap()[..4]
                )));
            }
            map.unmap().map_err(js)?;
        }
    }
    verify_border_sampler(renderer, device, target, &addressed_view).await?;
    verify_comparison_sampler(renderer, device, target).await?;
    verify_gather_sampler(renderer, device, target).await?;
    verify_packed_rgb_sampling(renderer, device, target).await?;
    verify_predicated_texture_copies(renderer, device, target).await?;
    verify_shared_exponent_copy(renderer, device, target).await?;
    verify_compressed_integer_copy(renderer, device, target).await?;
    verify_bc6h_integer_copy(renderer, device, target).await?;
    verify_block_transfer_uploads(renderer, device, target).await?;
    verify_integer_render_targets(renderer, device, target).await?;
    verify_volume_transfers(renderer, device).await?;
    verify_typeless_color_staging(renderer, device).await?;
    verify_depth_staging(renderer, device).await?;
    verify_depth_color_copies(renderer, device).await
}

async fn verify_packed_rgb_sampling(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode, Texture1DDesc, Texture2DDesc, Texture3DDesc, TextureBind, TextureData, TextureUsage, VolumeData, queries::*},
        graphics::{AddressMode, PackedRgbFormat, modern::{Filter, SamplerDesc}},
        shaders::ShaderStage,
    };
    let ctx = device.immediate_context();
    let desc = BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default };
    let values = device.create_storage_buffer(desc, BufferLayout::Structured { stride: 16 }, None).map_err(js)?;
    let uav = device.create_buffer_unordered_access_view(&values, 0..1).map_err(js)?;
    let stage = device.create_buffer(BufferDesc { bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
    let out = device.create_texture_2d(target, None).map_err(js)?;
    let rtv = device.create_render_target_view(&out).map_err(js)?;
    let out_stage = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..target }, None).map_err(js)?;
    let sampler = device.create_sampler_state(SamplerDesc {
        min: Filter::Point, mag: Filter::Point, mip: Filter::Point,
        u: AddressMode::Clamp, v: AddressMode::Clamp, w: AddressMode::Clamp,
        lod_min: 0., lod_max: f32::MAX,
    }).map_err(js)?;
    for packed in [PackedRgbFormat::R8G8B8G8Unorm, PackedRgbFormat::G8R8G8B8Unorm] {
        let needed = FORMAT_TEXTURE1D | FORMAT_TEXTURE2D | FORMAT_TEXTURE3D | FORMAT_TEXTURECUBE
            | FORMAT_SHADER_LOAD | FORMAT_SHADER_SAMPLE | FORMAT_SHADER_GATHER | FORMAT_CPU_LOCKABLE;
        if device.check_format_support(packed as u32).map_err(js)? & needed != needed {
            return Err(js(format!("Incomplete packed RGB capabilities for {packed:?}")));
        }
        let pair = |g0, g1| match packed {
            PackedRgbFormat::R8G8B8G8Unorm => [32, g0, 128, g1],
            PackedRgbFormat::G8R8G8B8Unorm => [g0, 32, g1, 128],
        };
        let base = [pair(64, 192); 2];
        let volume_bytes = [base[0], base[1], [0xff; 4], pair(112, 240), pair(16, 240)];
        let format = PixelFormat::PackedRgb(packed);
        let desc = Texture2DDesc { width: 2, height: 2, format, bind: TextureBind::SHADER_RESOURCE, ..target };
        let rows = TextureData { bytes: base.as_flattened(), row_pitch: 4 };
        let line = device.create_texture_1d(Texture1DDesc {
            width: 2, mip_levels: 1, array_size: 1, format, bind: desc.bind, usage: desc.usage,
        }, Some(&[rows])).map_err(js)?;
        let rectangle = device.create_texture_2d(desc, Some(&[rows])).map_err(js)?;
        let volume_desc = Texture3DDesc {
            width: 2, height: 2, depth: 2, mip_levels: 1, format, bind: desc.bind, usage: desc.usage,
        };
        let volume = device.create_texture_3d(volume_desc, Some(&[VolumeData { bytes: volume_bytes.as_flattened(), row_pitch: 4, slice_pitch: 12 }])).map_err(js)?;
        let conditional_volume = device.create_texture_3d(volume_desc, None).map_err(js)?;
        let predicate = device.create_occlusion_predicate().map_err(js)?;
        ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
        ctx.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_predication(Some(&predicate), true).map_err(js)?;
        deferred.copy_texture_3d(&conditional_volume, &volume).map_err(js)?;
        let list = deferred.finish_command_list().map_err(js)?;
        ctx.execute_command_list_with_state(renderer, &list, true).map_err(js)?;
        let texture_stage = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        ctx.copy_texture_2d(renderer, &texture_stage, &rectangle).map_err(js)?;
        let mapped = ctx.map_texture_2d(renderer, &texture_stage, 0, 0, MapMode::Read).await.map_err(js)?;
        if mapped.row_pitch() != 4 || mapped.bytes().unwrap() != base.as_flattened() {
            return Err(js(format!("Packed RGB staging bytes differ for {packed:?}")));
        }
        mapped.unmap().map_err(js)?;
        for (view, dimension, coordinate, green) in [
            (device.create_shader_resource_view(&line, 0, 1).map_err(js)?, 2, [1, 0, 0], 192),
            (device.create_shader_resource_view(&rectangle, 0, 1).map_err(js)?, 3, [0, 1, 0], 64),
            (device.create_volume_shader_resource_view(&volume, 0, 1).map_err(js)?, 5, [1, 1, 1], 240),
            (device.create_volume_shader_resource_view(&conditional_volume, 0, 1).map_err(js)?, 5, [1, 1, 1], 240),
        ] {
            let shader = device.create_compute_shader(&modern_shader_bytes::compute_integer_texture_load_at(dimension, coordinate, 0x5555)).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&view)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&uav)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &stage, &values).map_err(js)?;
            let mapped = ctx.map_buffer_with_renderer(renderer, &stage, MapMode::Read).await.map_err(js)?;
            let channels = bytemuck::cast_slice::<u8, f32>(mapped.bytes().unwrap());
            let actual: [u8; 4] = std::array::from_fn(|lane| (channels[lane] * 255.).round() as u8);
            if actual != [32, green, 128, 255] {
                return Err(js(format!("{packed:?} dimension {dimension} Load returned {actual:?}")));
            }
            mapped.unmap().map_err(js)?;
        }

        let cube = device.create_texture_cube(desc, Some(&[rows; 6])).map_err(js)?;
        let view = device.create_shader_resource_view(&cube, 0, 1).map_err(js)?;
        let shader = device.create_pixel_shader(&modern_shader_bytes::gather_pixel_shader(6, [1., 0., 0., 0.], 1, None, None, false)).map_err(js)?;
        ctx.set_render_target(Some(&rtv)).map_err(js)?;
        ctx.set_pixel_shader(Some(&shader)).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler)).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&view)).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.copy_texture_2d(renderer, &out_stage, &out).map_err(js)?;
        let mapped = ctx.map_texture_2d(renderer, &out_stage, 0, 0, MapMode::Read).await.map_err(js)?;
        if mapped.bytes().unwrap()[..4] != [64, 192, 192, 64] {
            return Err(js(format!("{packed:?} packed cube Gather returned {:?}", &mapped.bytes().unwrap()[..4])));
        }
        mapped.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_predicated_texture_copies(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{
            AddressMode, CompressedFormat, PackedRgbFormat, TypedFormat,
            modern::{Filter, SamplerDesc},
        },
        shaders::ShaderStage,
    };
    let ctx = device.immediate_context();
    let output = device.create_texture_2d(target, None).map_err(js)?;
    let rtv = device.create_render_target_view(&output).map_err(js)?;
    let for_read = |desc: Texture2DDesc| Texture2DDesc {
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::Read),
        ..desc
    };
    let read = device
        .create_texture_2d(for_read(target), None)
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
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::addressed_sample_pixel_shader(
            0.75, 0., 0, false,
        ))
        .map_err(js)?;
    let predicate = device.create_occlusion_predicate().map_err(js)?;
    ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
    ctx.end_occlusion_predicate(renderer, &predicate)
        .map_err(js)?;
    let bc = PixelFormat::Compressed(CompressedFormat::Bc1Unorm);
    let rgbg = PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm);
    let grgb = PixelFormat::PackedRgb(PackedRgbFormat::G8R8G8B8Unorm);
    for (format, rows, marker, expected) in [
        (
            bc,
            1,
            [0x00, 0xf8, 0x1f, 0x00, 0, 0, 0, 0],
            [255, 0, 0, 255],
        ),
        (
            rgbg,
            4,
            [48, 81, 157, 239, 32, 137, 189, 199],
            [32, 137, 189, 255],
        ),
        (
            grgb,
            4,
            [81, 48, 239, 157, 137, 32, 199, 189],
            [32, 137, 189, 255],
        ),
    ] {
        let fail = |error| js(format!("{format:?} conditional transfer: {error:?}"));
        let desc = Texture2DDesc {
            width: 4,
            height: 4,
            format,
            bind: TextureBind::SHADER_RESOURCE,
            ..target
        };
        let bytes = marker.repeat(rows);
        let source = device
            .create_texture_2d(
                desc,
                Some(&[TextureData {
                    bytes: &bytes,
                    row_pitch: 8,
                }]),
            )
            .map_err(fail)?;
        let desc = Texture2DDesc { width: 8, ..desc };
        let dest = if format == bc {
            device.create_typeless_color_texture_2d(desc, 70, 1, 1, None)
        } else {
            device.create_texture_2d(desc, None)
        }
        .map_err(fail)?;
        let view = if format == bc {
            device.create_color_shader_resource_view(&dest, 72, 0, 1)
        } else {
            device.create_shader_resource_view(&dest, 0, 1)
        }
        .map_err(fail)?;
        let staging = device
            .create_texture_2d(for_read(desc), None)
            .map_err(fail)?;
        ctx.set_render_target(Some(&rtv)).map_err(fail)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(fail)?;
        ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
            .map_err(fail)?;
        for (value, pixel) in [(false, [0, 0, 0, 255]), (true, expected)] {
            let readbacks = renderer.statistics().readbacks;
            ctx.set_predication(Some(&predicate), value).map_err(fail)?;
            ctx.copy_texture_region(renderer, (&dest, 0, [4, 0]), (&source, 0, None))
                .map_err(fail)?;
            // A complete CopyResource from a GPU-authoritative texture must obey the same query.
            ctx.copy_texture_2d(renderer, &staging, &dest)
                .map_err(fail)?;
            ctx.set_predication(None, false).map_err(fail)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&view))
                .map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.copy_texture_2d(renderer, &read, &output)
                .map_err(fail)?;
            assert_eq!(renderer.statistics().readbacks, readbacks);
            let mapped = ctx
                .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            assert_eq!(
                &mapped.bytes().unwrap()[..4],
                &pixel,
                "{format:?} predicate {value}"
            );
            mapped.unmap().map_err(fail)?;
            let mapped = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            let row = [0; 8]
                .into_iter()
                .chain(if value { marker } else { [0; 8] })
                .collect::<Vec<_>>();
            assert_eq!(
                mapped.bytes().unwrap(),
                row.repeat(rows),
                "{format:?} predicate {value}"
            );
            mapped.unmap().map_err(fail)?;
        }
    }
    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        ..target
    };
    let source = device
        .create_typeless_color_texture_2d(desc, 27, 1, 1, None)
        .map_err(js)?;
    let source_view = device
        .create_color_render_target_view(&source, 28, 0, 0..1)
        .map_err(js)?;
    ctx.clear_render_target_view(renderer, &source_view, [1., 0.25, 0., 0.125])
        .map_err(js)?;
    let staging = device
        .create_texture_2d(
            for_read(Texture2DDesc {
                format: PixelFormat::Typed(TypedFormat::Rgba8Uint),
                ..desc
            }),
            None,
        )
        .map_err(js)?;
    for (value, pixel) in [(false, [0; 4]), (true, [255, 64, 0, 32])] {
        ctx.set_predication(Some(&predicate), value).map_err(js)?;
        ctx.copy_texture_2d(renderer, &staging, &source)
            .map_err(js)?;
        ctx.set_predication(None, false).map_err(js)?;
        let mapped = ctx
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        assert_eq!(mapped.bytes().unwrap(), pixel.repeat(4));
        mapped.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_shared_exponent_copy(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureUsage},
        graphics::{
            AddressMode, TypedFormat,
            modern::{Filter, SamplerDesc},
        },
        shaders::ShaderStage,
    };
    let ctx = device.immediate_context();
    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Typed(TypedFormat::R32Uint),
        ..target
    };
    let integer = device.create_texture_2d(desc, None).map_err(js)?;
    let view = device.create_render_target_view(&integer).map_err(js)?;
    // Shared exponent 16 with mantissas 256, 128, and 64 encodes (1, 0.5, 0.25).
    let word = (16u32 << 27) | (64 << 18) | (128 << 9) | 256;
    ctx.clear_render_target_view(renderer, &view, [word as f32, 0., 0., 0.])
        .map_err(js)?;
    let shared = device
        .create_texture_2d(
            Texture2DDesc {
                format: PixelFormat::Typed(TypedFormat::Rgb9E5Float),
                bind: TextureBind::SHADER_RESOURCE,
                ..desc
            },
            None,
        )
        .map_err(js)?;
    let predicate = device.create_occlusion_predicate().map_err(js)?;
    ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
    ctx.end_occlusion_predicate(renderer, &predicate)
        .map_err(js)?;
    ctx.set_predication(Some(&predicate), true).map_err(js)?;
    ctx.copy_texture_2d(renderer, &shared, &integer)
        .map_err(js)?;
    ctx.set_predication(None, false).map_err(js)?;
    let stage_desc = |desc: Texture2DDesc| Texture2DDesc {
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::Read),
        ..desc
    };
    let bits = device
        .create_texture_2d(
            stage_desc(Texture2DDesc {
                format: PixelFormat::Typed(TypedFormat::R32Sint),
                ..desc
            }),
            None,
        )
        .map_err(js)?;
    ctx.copy_texture_2d(renderer, &bits, &shared).map_err(js)?;
    let mapping = ctx
        .map_texture_2d(renderer, &bits, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    assert_eq!(mapping.bytes().unwrap(), word.to_le_bytes().repeat(4));
    mapping.unmap().map_err(js)?;

    let output = device.create_texture_2d(target, None).map_err(js)?;
    let rtv = device.create_render_target_view(&output).map_err(js)?;
    let read = device
        .create_texture_2d(stage_desc(target), None)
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
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::addressed_sample_pixel_shader(
            0.75, 0., 0, false,
        ))
        .map_err(js)?;
    let srv = device
        .create_shader_resource_view(&shared, 0, 1)
        .map_err(js)?;
    ctx.set_render_target(Some(&rtv)).map_err(js)?;
    ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
    ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
        .map_err(js)?;
    ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
        .map_err(js)?;
    ctx.draw(renderer, 3, 0).map_err(js)?;
    ctx.copy_texture_2d(renderer, &read, &output).map_err(js)?;
    let mapping = ctx
        .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    assert_eq!(&mapping.bytes().unwrap()[..4], &[255, 128, 64, 255]);
    mapping.unmap().map_err(js)
}

async fn verify_compressed_integer_copy(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{CompressedFormat as Bc, TypedFormat as T},
        shaders::ShaderStage,
    };
    let ctx = device.immediate_context();
    let output_desc = Texture2DDesc {
        format: PixelFormat::Typed(T::Rgba32Float),
        ..target
    };
    let output = device.create_texture_2d(output_desc, None).map_err(js)?;
    let rtv = device.create_render_target_view(&output).map_err(js)?;
    ctx.set_render_target(Some(&rtv)).map_err(js)?;
    let staged = |desc: Texture2DDesc| Texture2DDesc {
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::Read),
        ..desc
    };
    let read = device
        .create_texture_2d(staged(output_desc), None)
        .map_err(js)?;
    let predicate = device.create_occlusion_predicate().map_err(js)?;
    ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
    ctx.end_occlusion_predicate(renderer, &predicate)
        .map_err(js)?;
    for (format, integer) in [
        (Bc::Bc1Unorm, T::Rg32Uint),
        (Bc::Bc2Unorm, T::Rgba32Sint),
        (Bc::Bc3Unorm, T::Rgba32Uint),
        (Bc::Bc4Unorm, T::Rgba16Uint),
        (Bc::Bc4Snorm, T::Rg32Sint),
        (Bc::Bc5Unorm, T::Rgba32Uint),
        (Bc::Bc5Snorm, T::Rgba32Uint),
    ] {
        let fail = |error| js(format!("{format:?} inverse block layout: {error:?}"));
        let integer_desc = Texture2DDesc {
            width: 1,
            height: 1,
            format: PixelFormat::Typed(integer),
            bind: TextureBind(0),
            ..target
        };
        let mut data = [
            0x91, 0x12, 0x69, 0x3e, 0xfe, 0xc4, 0xbe, 0xe1, 0x17, 0x89, 0xce, 0x95, 0x00, 0xfe,
            0x61, 0xa8,
        ];
        if matches!(format, Bc::Bc4Snorm | Bc::Bc5Snorm) {
            // Read -128 and -127 directly, then sample the interpolation
            // table. The second BC5 channel exercises -128 in endpoint B.
            data[..3].copy_from_slice(&[0x80, 0x81, 0x08]);
            data[8..11].copy_from_slice(&[0x7f, 0x80, 0x01]);
        }
        let bytes = &data[..format.block_bytes() as usize];
        let input = device
            .create_texture_2d(
                integer_desc,
                Some(&[TextureData {
                    bytes,
                    row_pitch: format.block_bytes(),
                }]),
            )
            .map_err(fail)?;
        let gpu = device.create_texture_2d(integer_desc, None).map_err(fail)?;
        let compressed_desc = Texture2DDesc {
            width: 4,
            height: 4,
            format: PixelFormat::Compressed(format),
            bind: TextureBind::SHADER_RESOURCE,
            ..target
        };
        let blocks = device
            .create_texture_2d(compressed_desc, None)
            .map_err(fail)?;
        let partial = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 8,
                    ..compressed_desc
                },
                None,
            )
            .map_err(fail)?;
        let bits = device
            .create_texture_2d(staged(integer_desc), None)
            .map_err(fail)?;
        let trace = renderer.statistics().readbacks;
        ctx.set_predication(Some(&predicate), true).map_err(fail)?;
        ctx.copy_texture_2d(renderer, &gpu, &input).map_err(fail)?;
        ctx.copy_texture_2d(renderer, &blocks, &gpu).map_err(fail)?;
        ctx.copy_texture_region(renderer, (&partial, 0, [4, 0]), (&gpu, 0, None))
            .map_err(fail)?;
        ctx.set_predication(Some(&predicate), false).map_err(fail)?;
        ctx.copy_texture_region(
            renderer,
            (&bits, 0, [0, 0]),
            (
                &partial,
                0,
                Some(Rect {
                    left: 4,
                    right: 8,
                    top: 0,
                    bottom: 4,
                }),
            ),
        )
        .map_err(fail)?;
        ctx.set_predication(None, false).map_err(fail)?;
        if renderer.statistics().readbacks != trace {
            return Err(js(format!("{format:?} copies read back before Map")));
        }
        let mapping = ctx
            .map_texture_2d(renderer, &bits, 0, 0, MapMode::Read)
            .await
            .map_err(fail)?;
        if mapping.bytes().unwrap().iter().any(|&byte| byte != 0) {
            return Err(js(format!(
                "{format:?} masked region wrote {:?}",
                mapping.bytes()
            )));
        }
        mapping.unmap().map_err(fail)?;
        ctx.copy_texture_2d(renderer, &bits, &blocks)
            .map_err(fail)?;
        let mapping = ctx
            .map_texture_2d(renderer, &bits, 0, 0, MapMode::Read)
            .await
            .map_err(fail)?;
        if mapping.bytes() != Some(bytes) {
            return Err(js(format!(
                "{format:?} reverse bits {:?}, expected {bytes:?}",
                mapping.bytes()
            )));
        }
        mapping.unmap().map_err(fail)?;

        let mut decoded = [0u8; 64];
        let mut signed = [0f32; 32];
        match format {
            Bc::Bc1Unorm => bcdec_rs::bc1(bytes, &mut decoded, 16),
            Bc::Bc2Unorm => bcdec_rs::bc2(bytes, &mut decoded, 16),
            Bc::Bc3Unorm => bcdec_rs::bc3(bytes, &mut decoded, 16),
            Bc::Bc4Unorm => bcdec_rs::bc4(bytes, &mut decoded, 4, false),
            Bc::Bc4Snorm => bcdec_rs::bc4_float(bytes, &mut signed, 4, true),
            Bc::Bc5Unorm => bcdec_rs::bc5(bytes, &mut decoded, 8, false),
            Bc::Bc5Snorm => bcdec_rs::bc5_float(bytes, &mut signed, 8, true),
            _ => unreachable!(),
        }
        let srv = device
            .create_shader_resource_view(&partial, 0, 1)
            .map_err(fail)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
            .map_err(fail)?;
        let unorm = |byte: u8| f32::from(byte) / 255.;
        let snorm = |value: f32| half::f16::from_f32(value).to_f32();
        for (x, y) in [(0, 0), (1, 0), (1, 1), (2, 1), (3, 3)] {
            let pixel = (x + 4 * y) as usize;
            let mut expected = match format {
                Bc::Bc4Unorm => [unorm(decoded[pixel]), 0., 0., 1.],
                Bc::Bc4Snorm => [snorm(signed[pixel]), 0., 0., 1.],
                Bc::Bc5Unorm => [
                    unorm(decoded[pixel * 2]),
                    unorm(decoded[pixel * 2 + 1]),
                    0.,
                    1.,
                ],
                Bc::Bc5Snorm => [
                    snorm(signed[pixel * 2]),
                    snorm(signed[pixel * 2 + 1]),
                    0.,
                    1.,
                ],
                _ => std::array::from_fn(|lane| unorm(decoded[pixel * 4 + lane])),
            };
            expected.swap(0, 2); // The fixture's Load writes .zyxw.
            let ps = device
                .create_pixel_shader(&modern_shader_bytes::load_pixel_shader(3, [4 + x, y, 0, 0]))
                .map_err(fail)?;
            ctx.set_pixel_shader(Some(&ps)).map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.copy_texture_2d(renderer, &read, &output)
                .map_err(fail)?;
            let mapped = ctx
                .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            let actual = bytemuck::cast_slice::<u8, f32>(&mapped.bytes().unwrap()[..16]);
            if !actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-6)
            {
                return Err(js(format!(
                    "{format:?} sample ({x},{y}) got {actual:?}, wanted {expected:?}"
                )));
            }
            mapped.unmap().map_err(fail)?;
        }
    }
    Ok(())
}

async fn verify_bc6h_integer_copy(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{CompressedFormat, TypedFormat},
        shaders::ShaderStage,
    };
    const MODES: [u8; 18] = [
        0, 1, 2, 6, 10, 14, 18, 22, 26, 30, 3, 7, 11, 15, 19, 23, 27, 31,
    ];
    let bytes = MODES.map(|mode| {
        let mut seed = u32::from(mode) + 47;
        let mut block = std::array::from_fn::<_, 16, _>(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        });
        block[0] = (block[0] & 0xe0) | mode;
        block
    });
    let ctx = device.immediate_context();
    let integer = Texture2DDesc {
        width: MODES.len() as u32,
        height: 1,
        format: PixelFormat::Typed(TypedFormat::Rgba32Uint),
        bind: TextureBind(0),
        ..target
    };
    let input = device
        .create_texture_2d(
            integer,
            Some(&[TextureData {
                bytes: bytes.as_flattened(),
                row_pitch: bytes.as_flattened().len() as u32,
            }]),
        )
        .map_err(js)?;
    let gpu = device.create_texture_2d(integer, None).map_err(js)?;
    let predicate = device.create_occlusion_predicate().map_err(js)?;
    ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
    ctx.end_occlusion_predicate(renderer, &predicate)
        .map_err(js)?;
    ctx.set_predication(Some(&predicate), true).map_err(js)?;
    ctx.copy_texture_2d(renderer, &gpu, &input).map_err(js)?;
    ctx.set_predication(None, false).map_err(js)?;
    let output = Texture2DDesc {
        format: PixelFormat::Typed(TypedFormat::Rgba32Float),
        ..target
    };
    let render = device.create_texture_2d(output, None).map_err(js)?;
    let rtv = device.create_render_target_view(&render).map_err(js)?;
    let stage = |desc: Texture2DDesc| Texture2DDesc {
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::Read),
        ..desc
    };
    let read = device.create_texture_2d(stage(output), None).map_err(js)?;
    let bits = device.create_texture_2d(stage(integer), None).map_err(js)?;
    ctx.set_render_target(Some(&rtv)).map_err(js)?;
    for signed in [false, true] {
        let format = if signed {
            CompressedFormat::Bc6hSf16
        } else {
            CompressedFormat::Bc6hUf16
        };
        let fail = |error| js(format!("{format:?} integer block copy: {error:?}"));
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width: integer.width * 4,
                    height: 4,
                    format: PixelFormat::Compressed(format),
                    bind: TextureBind::SHADER_RESOURCE,
                    ..target
                },
                None,
            )
            .map_err(fail)?;
        ctx.copy_texture_2d(renderer, &texture, &gpu)
            .map_err(fail)?;
        ctx.copy_texture_2d(renderer, &bits, &texture)
            .map_err(fail)?;
        let mapped = ctx
            .map_texture_2d(renderer, &bits, 0, 0, MapMode::Read)
            .await
            .map_err(fail)?;
        if mapped.bytes() != Some(bytes.as_flattened()) {
            return Err(js(format!("{format:?} GPU copy changed compressed bytes")));
        }
        mapped.unmap().map_err(fail)?;
        let source = device
            .create_shader_resource_view(&texture, 0, 1)
            .map_err(fail)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&source))
            .map_err(fail)?;
        for (column, block) in bytes.iter().enumerate() {
            let mut decoded = [0u16; 48];
            bcdec_rs::bc6h_half(block, &mut decoded, 12, signed);
            for (x, y) in [(0, 0), (3, 3)] {
                let at = ((y * 4 + x) * 3) as usize;
                let lane = |channel| half::f16::from_bits(decoded[at + channel]).to_f32();
                let expected = [lane(2usize), lane(1usize), lane(0usize), 1.];
                let shader = device
                    .create_pixel_shader(&modern_shader_bytes::load_pixel_shader(
                        3,
                        [column as u32 * 4 + x, y, 0, 0],
                    ))
                    .map_err(fail)?;
                ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
                ctx.draw(renderer, 3, 0).map_err(fail)?;
                ctx.copy_texture_2d(renderer, &read, &render)
                    .map_err(fail)?;
                let mapped = ctx
                    .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                let actual = bytemuck::cast_slice::<u8, f32>(&mapped.bytes().unwrap()[..16]);
                if actual != expected {
                    return Err(js(format!(
                        "{format:?} mode {:#x} sample ({x},{y}) got {actual:?}, wanted {expected:?}",
                        MODES[column]
                    )));
                }
                mapped.unmap().map_err(fail)?;
            }
        }
    }
    Ok(())
}

async fn verify_block_transfer_uploads(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{CompressedFormat, TypedFormat},
    };
    let ctx = device.immediate_context();
    let source_desc = Texture2DDesc {
        width: 4,
        height: 4,
        format: PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
        bind: TextureBind::SHADER_RESOURCE,
        ..target
    };
    let raw = [0x00, 0xf8, 31, 0, 0, 0, 0, 0];
    let source = device
        .create_texture_2d(
            source_desc,
            Some(&[TextureData {
                bytes: &raw,
                row_pitch: 8,
            }]),
        )
        .map_err(js)?;
    let integer_desc = Texture2DDesc {
        width: 1,
        height: 1,
        format: PixelFormat::Typed(TypedFormat::Rg32Uint),
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::Read),
        ..target
    };
    let integer = device.create_texture_2d(integer_desc, None).map_err(js)?;
    let dest = device.create_texture_2d(source_desc, None).map_err(js)?;
    let read = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..source_desc
            },
            None,
        )
        .map_err(js)?;
    let predicate = device.create_occlusion_predicate().map_err(js)?;
    ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
    ctx.end_occlusion_predicate(renderer, &predicate)
        .map_err(js)?;
    ctx.set_predication(Some(&predicate), true).map_err(js)?;
    let before = renderer.statistics().texture_bytes_uploaded;
    ctx.copy_texture_2d(renderer, &integer, &source)
        .map_err(js)?;
    ctx.set_predication(None, false).map_err(js)?;
    let after = renderer.statistics().texture_bytes_uploaded;
    if after - before != 8 {
        return Err(js(format!(
            "BC1 source with no shader read uploaded {} bytes, expected its eight block bytes",
            after - before
        )));
    }
    ctx.copy_texture_2d(renderer, &dest, &integer).map_err(js)?;
    let overwritten = renderer.statistics().texture_bytes_uploaded - after;
    if overwritten != 0 {
        return Err(js(format!(
            "Overwrite of an entire BC1 destination uploaded {overwritten} bytes"
        )));
    }
    ctx.copy_texture_2d(renderer, &read, &dest).map_err(js)?;
    let mapping = ctx
        .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    if mapping.bytes() != Some(&raw) {
        return Err(js(format!(
            "Copy with unused planes pruned returned {:?}",
            mapping.bytes()
        )));
    }
    mapping.unmap().map_err(js)
}

async fn verify_typeless_color_staging(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{
        CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureUsage, queries::FORMAT_CPU_LOCKABLE,
    };

    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 4,
        height: 4,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::ReadWrite),
    };
    for format in [
        1, 5, 9, 15, 23, 27, 33, 39, 48, 53, 60, 70, 73, 76, 79, 82, 90, 92, 94, 97,
    ] {
        assert_ne!(
            device.check_format_support(format).map_err(js)? & FORMAT_CPU_LOCKABLE,
            0,
            "{format}"
        );
        let texture = device
            .create_typeless_color_texture_2d(desc, format, 1, 1, None)
            .map_err(js)?;
        let mut mapping = context
            .map_texture_2d(renderer, &texture, 0, 0, MapMode::ReadWrite)
            .await
            .map_err(js)?;
        let row_bytes = texture.format().block_bytes() * 4 / texture.format().block_extent();
        let block_rows = 4 / texture.format().block_extent();
        let expected: Vec<u8> = (0..row_bytes * block_rows)
            .map(|i| (i as u8).wrapping_mul(19).wrapping_add(5))
            .collect();
        assert_eq!(mapping.row_pitch(), row_bytes, "{format}");
        mapping.bytes_mut().unwrap().copy_from_slice(&expected);
        mapping.unmap().map_err(js)?;
        let mapping = context
            .map_texture_2d(renderer, &texture, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        assert_eq!(mapping.bytes(), Some(expected.as_slice()), "{format}");
        mapping.unmap().map_err(js)?;
    }

    let source = device
        .create_typeless_color_texture_2d(
            Texture2DDesc {
                bind: TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
                ..desc
            },
            27,
            1,
            1,
            None,
        )
        .map_err(js)?;
    let target = device
        .create_color_render_target_view(&source, 28, 0, 0..1)
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &target, [1., 0., 1., 0.])
        .map_err(js)?;
    let staging = device
        .create_typeless_color_texture_2d(desc, 27, 1, 1, None)
        .map_err(js)?;
    context
        .copy_texture_2d(renderer, &staging, &source)
        .map_err(js)?;
    let mapping = context
        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    assert!(
        mapping
            .bytes()
            .unwrap()
            .chunks_exact(4)
            .all(|pixel| pixel == [255, 0, 255, 0])
    );
    mapping.unmap().map_err(js)
}

async fn verify_depth_staging(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{
        CpuAccess, MapMode, Texture1DDesc, Texture2DDesc, TextureBind, TextureUsage,
        queries::{
            FORMAT_CPU_LOCKABLE, FORMAT_DEPTH_STENCIL, FORMAT_MIP, FORMAT_TEXTURE3D,
            FORMAT_TEXTURECUBE,
        },
    };

    let context = device.immediate_context();
    for format in [39, 53] {
        let roles = FORMAT_TEXTURE3D | FORMAT_TEXTURECUBE | FORMAT_MIP;
        assert_eq!(
            device.check_format_support(format).map_err(js)? & roles,
            roles
        );
    }
    for (format, pixel_format, pixel, alternate) in [
        (55, PixelFormat::Z16, &[0, 0x40][..], &[0, 0x80][..]),
        (
            45,
            PixelFormat::Z24S8,
            &[0, 0, 0x40, 0x7b],
            &[0, 0, 0x80, 0x21],
        ),
        (
            40,
            PixelFormat::Z32Float,
            &0.25f32.to_le_bytes(),
            &0.5f32.to_le_bytes(),
        ),
        (
            20,
            PixelFormat::Z32FloatS8,
            &[0, 0, 0x80, 0x3e, 0x7b, 0, 0, 0],
            &[0, 0, 0, 0x3f, 0x21, 0, 0, 0],
        ),
    ] {
        let roles = device.check_format_support(format).map_err(js)?;
        if format == 20 && roles & FORMAT_DEPTH_STENCIL == 0 {
            continue;
        }
        assert_ne!(roles & FORMAT_CPU_LOCKABLE, 0, "{format}");
        let desc = Texture2DDesc {
            width: 3,
            height: 2,
            mip_levels: 1,
            format: pixel_format,
            bind: TextureBind::DEPTH_STENCIL,
            usage: TextureUsage::Default,
        };
        let staged = Texture2DDesc {
            bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::ReadWrite),
            ..desc
        };
        let one_d = |desc: Texture2DDesc| Texture1DDesc {
            width: desc.width,
            array_size: 1,
            mip_levels: desc.mip_levels,
            format: desc.format,
            bind: desc.bind,
            usage: desc.usage,
        };
        for dimension in [1, 2] {
            let (src, dst) = if dimension == 1 {
                (
                    device.create_texture_1d(one_d(desc), None).map_err(js)?,
                    device.create_texture_1d(one_d(staged), None).map_err(js)?,
                )
            } else {
                (
                    device.create_texture_2d(desc, None).map_err(js)?,
                    device
                        .create_typeless_depth_texture_2d(staged, 1)
                        .map_err(js)?,
                )
            };
            let dsv = device.create_depth_stencil_view(&src, 0).map_err(js)?;
            context
                .clear_depth_stencil_view(
                    renderer,
                    &dsv,
                    Some(0.25),
                    pixel_format.has_stencil().then_some(0x7b),
                )
                .map_err(js)?;
            context.copy_texture_2d(renderer, &dst, &src).map_err(js)?;
            let pitch = (pixel.len() * 3).next_multiple_of(4);
            for (mode, expected) in [
                (MapMode::ReadWrite, pixel.repeat(3)),
                (MapMode::Read, [pixel, alternate, pixel].concat()),
            ] {
                let mut mapping = context
                    .map_texture_2d(renderer, &dst, 0, 0, mode)
                    .await
                    .map_err(|error| {
                        js(format!("Map DXGI {format} Texture{dimension}D: {error:?}"))
                    })?;
                assert_eq!(mapping.row_pitch() as usize, pitch, "{format}");
                for row in mapping.bytes().unwrap().chunks_exact(pitch) {
                    assert_eq!(
                        row[..expected.len()],
                        expected,
                        "{format} Texture{dimension}D {mode:?}"
                    );
                }
                if let Some(bytes) = mapping.bytes_mut() {
                    for row in bytes.chunks_exact_mut(pitch) {
                        row[pixel.len()..2 * pixel.len()].copy_from_slice(alternate);
                    }
                }
                mapping.unmap().map_err(js)?;
                if mode == MapMode::ReadWrite {
                    context.copy_texture_2d(renderer, &src, &dst).map_err(js)?;
                    context.copy_texture_2d(renderer, &dst, &src).map_err(js)?;
                }
            }
        }
        let roles_for_faces = FORMAT_TEXTURECUBE | FORMAT_MIP;
        assert_eq!(roles & roles_for_faces, roles_for_faces, "{format}");
        let cube = device
            .create_texture_cube(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    mip_levels: 2,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let cube_stage = device
            .create_texture_2d_array(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    mip_levels: 2,
                    ..staged
                },
                6,
                None,
            )
            .map_err(js)?;
        let mip_face = device
            .create_depth_stencil_view_at_layer(&cube, 1, 4, Default::default())
            .map_err(js)?;
        context
            .clear_depth_stencil_view(
                renderer,
                &mip_face,
                Some(0.25),
                pixel_format.has_stencil().then_some(0x7b),
            )
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &cube_stage, &cube)
            .map_err(js)?;
        for (mip, face, expected) in [(0, 4, None), (1, 3, None), (1, 4, Some(pixel))] {
            let mapping = context
                .map_texture_2d(renderer, &cube_stage, mip, face, MapMode::Read)
                .await
                .map_err(js)?;
            let row_pitch = mapping.row_pitch() as usize;
            let width = (4 >> mip) as usize;
            for row in mapping.bytes().unwrap().chunks_exact(row_pitch) {
                let pixels = row[..width * pixel.len()].chunks_exact(pixel.len());
                assert!(
                    pixels.into_iter().all(|bytes| match expected {
                        Some(pixel) => bytes == pixel,
                        None => bytes.iter().all(|&byte| byte == 0),
                    }),
                    "DXGI {format} mip {mip} face {face}: {row:?}"
                );
            }
            mapping.unmap().map_err(js)?;
        }
    }
    Ok(())
}

async fn verify_depth_color_copies(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureUsage},
        graphics::TypedFormat,
    };
    let context = device.immediate_context();
    for (depth, family, color, clear, alternate) in [
        (
            PixelFormat::Z16,
            53,
            TypedFormat::R16Uint,
            &[0, 0x40][..],
            &[0x23, 0x81][..],
        ),
        (
            PixelFormat::Z32Float,
            39,
            TypedFormat::R32Uint,
            &0.25f32.to_le_bytes(),
            &0.625f32.to_le_bytes(),
        ),
    ] {
        let desc = Texture2DDesc {
            width: 3,
            height: 2,
            mip_levels: 1,
            format: depth,
            bind: TextureBind::DEPTH_STENCIL,
            usage: TextureUsage::Default,
        };
        let source = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device.create_depth_stencil_view(&source, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &view, Some(0.25), None)
            .map_err(js)?;
        let dest = Texture2DDesc {
            bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::ReadWrite),
            ..desc
        };
        let alias = device
            .create_typeless_color_texture_2d(dest, family, 1, 1, None)
            .map_err(js)?;
        let typed = device
            .create_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Typed(color),
                    ..dest
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_texture_region(renderer, (&alias, 0, [0, 0]), (&source, 0, None))
            .map_err(js)?;
        let mut mapping = context
            .map_texture_2d(renderer, &alias, 0, 0, MapMode::ReadWrite)
            .await
            .map_err(js)?;
        let pitch = mapping.row_pitch() as usize;
        let row = clear.repeat(3);
        if !mapping
            .bytes()
            .unwrap()
            .chunks_exact(pitch)
            .all(|bytes| bytes[..row.len()] == row)
        {
            return Err(js(format!(
                "{depth:?} typeless staging bytes {:?}",
                mapping.bytes()
            )));
        }
        for row in mapping.bytes_mut().unwrap().chunks_exact_mut(pitch) {
            row[clear.len()..clear.len() * 2].copy_from_slice(alternate);
        }
        mapping.unmap().map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &view, Some(0.875), None)
            .map_err(js)?;
        let predicate = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&predicate).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &predicate)
            .map_err(js)?;
        context
            .set_predication(Some(&predicate), false)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &typed, &source)
            .map_err(js)?;
        context.set_predication(None, false).map_err(js)?;
        let masked = context
            .map_texture_2d(renderer, &typed, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if masked.bytes().unwrap().iter().any(|&byte| byte != 0) {
            return Err(js(format!(
                "predicated {depth:?} copy wrote masked destination"
            )));
        }
        masked.unmap().map_err(js)?;
        context
            .set_predication(Some(&predicate), true)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &source, &alias)
            .map_err(js)?;
        context.set_predication(None, false).map_err(js)?;
        context
            .copy_texture_2d(renderer, &typed, &source)
            .map_err(js)?;
        let mapping = context
            .map_texture_2d(renderer, &typed, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let expected = [clear, alternate, clear].concat();
        if !mapping
            .bytes()
            .unwrap()
            .chunks_exact(pitch)
            .all(|row| row[..expected.len()] == expected)
        {
            return Err(js(format!(
                "{depth:?} typed roundtrip bytes {:?}",
                mapping.bytes()
            )));
        }
        mapping.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_volume_transfers(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, Error, MapMode, Texture3DDesc, TextureBind, TextureBox, TextureUsage, VolumeData},
        graphics::{Rect, TypedFormat},
    };

    let context = device.immediate_context();
    context.clear_state().map_err(js)?;
    let desc = Texture3DDesc {
        width: 4, height: 4, depth: 4, mip_levels: 2, format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
    };
    let stage = Texture3DDesc {bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::ReadWrite), ..desc};
    let source = device.create_texture_3d(desc, None).map_err(js)?;
    let staging = device.create_texture_3d(stage, None).map_err(js)?;
    for (mip, first, color) in [(0, 0, [0.; 4]), (0, 1, [1., 0., 0., 1.]), (1, 0, [0., 1., 0., 1.])] {
        let view = device.create_volume_render_target_view(&source, mip, first, u32::MAX).map_err(js)?;
        context.clear_render_target_view(renderer, &view, color).map_err(js)?;
    }

    let rect = Rect {left: 1, top: 1, right: 3, bottom: 3};
    let blue = [0, 0, 255, 255];
    let white = [255; 4];
    let mut bytes = [0xcc; 48];
    for (offset, color) in [(0, blue), (28, white)] {
        for row in [offset, offset + 12] {
            bytes[row..row + 4].copy_from_slice(&color);
            bytes[row + 4..row + 8].copy_from_slice(&color);
        }
    }
    let mut deferred = device.create_deferred_context().map_err(js)?;
    deferred.update_texture_3d(&source, 0, Some(TextureBox {rect, front: 1, back: 3}), VolumeData {
        bytes: &bytes, row_pitch: 12, slice_pitch: 28,
    }).map_err(js)?;
    bytes.fill(0);
    deferred.copy_texture_3d(&staging, &source).map_err(js)?;
    deferred.copy_texture_region_3d(
        (&staging, 1, [0, 0, 1]), (&source, 0, Some(TextureBox {rect, front: 2, back: 3})),
    ).map_err(js)?;
    let list = deferred.finish_command_list().map_err(js)?;
    context.execute_command_list_with_state(renderer, &list, true).map_err(js)?;

    let map0 = context.map_texture_3d(renderer, &staging, 0, MapMode::Read).await.map_err(js)?;
    let map1 = context.map_texture_3d(renderer, &staging, 1, MapMode::Read).await.map_err(js)?;
    if !matches!(context.map_texture_3d(renderer, &staging, 0, MapMode::Read).await, Err(Error::INVALID_CALL)) {
        return Err(js("Volume mip accepted two live maps"));
    }
    let read = |mapping: &ringdx::direct3d11::VolumeMapping, x: u32, y: u32, z: u32| {
        let i = (z * mapping.slice_pitch() + y * mapping.row_pitch() + x * 4) as usize;
        <[u8; 4]>::try_from(&mapping.bytes().unwrap()[i..i+4]).unwrap()
    };
    if map0.slice_pitch() != map0.row_pitch() * 4 || map1.slice_pitch() != map1.row_pitch() * 2 {
        return Err(js("Volume map depth pitch does not advance one full mip slice"));
    }
    let red = [255, 0, 0, 255];
    for z in 0..4 {
        for y in 0..4 {
            for x in 0..4 {
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                let expected = match (z, inside) { (0, _) => [0; 4], (1, true) => blue, (2, true) => white, _ => red };
                if read(&map0, x, y, z) != expected {
                    return Err(js(format!("Volume update/copy at {x},{y},{z}: {:?}", read(&map0, x, y, z))));
                }
            }
        }
    }
    for y in 0..2 {
        for x in 0..2 {
            if read(&map1, x, y, 0) != [0, 255, 0, 255] || read(&map1, x, y, 1) != white {
                return Err(js("Volume region copy changed a neighboring mip slice"));
            }
        }
    }
    map0.unmap().map_err(js)?;
    map1.unmap().map_err(js)?;

    let cast = device.create_texture_3d(Texture3DDesc {
        format: PixelFormat::Typed(TypedFormat::Rgba8Uint), ..stage
    }, None).map_err(js)?;
    context.copy_texture_3d(renderer, &cast, &source).map_err(js)?;
    let cast_map = context.map_texture_3d(renderer, &cast, 0, MapMode::Read).await.map_err(js)?;
    if read(&cast_map, 1, 1, 1) != blue || read(&cast_map, 0, 0, 1) != red {
        return Err(js("Compatible volume copy changed typed color bits"));
    }
    cast_map.unmap().map_err(js)?;

    let dynamic = device.create_texture_3d(Texture3DDesc {
        mip_levels: 1, bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Dynamic, ..desc
    }, None).map_err(js)?;
    let mut write = context.map_texture_3d(renderer, &dynamic, 0, MapMode::WriteDiscard).await.map_err(js)?;
    let guard = [19, 47, 101, 255];
    for texel in write.bytes_mut().unwrap().chunks_exact_mut(4) { texel.copy_from_slice(&guard); }
    write.unmap().map_err(js)?;
    context.copy_texture_region_3d(renderer, (&staging, 0, [0; 3]), (&dynamic, 0, None)).map_err(js)?;
    let readback = context.map_texture_3d(renderer, &staging, 0, MapMode::Read).await.map_err(js)?;
    if read(&readback, 3, 3, 3) != guard { return Err(js("Volume WriteDiscard did not upload the last texel")); }
    readback.unmap().map_err(js)
}

async fn verify_border_sampler(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
    colored: &ringdx::direct3d11::ShaderResourceView,
) -> Result<(), JsValue> {
    use modern_shader_bytes as shader;
    use ringdx::{
        direct3d11::{
            CpuAccess, MapMode, SamplerDesc, SamplerOptions, Texture2DDesc, TextureBind,
            TextureData, TextureUsage,
        },
        graphics::{AddressMode, TypedFormat, modern::Filter},
        shaders::ShaderStage,
    };
    let context = device.immediate_context();
    let target = Texture2DDesc {
        format: PixelFormat::Typed(TypedFormat::Rgba32Float),
        ..target
    };
    let output = device.create_texture_2d(target, None).map_err(js)?;
    let rtv = device.create_render_target_view(&output).map_err(js)?;
    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..target
            },
            None,
        )
        .map_err(js)?;
    context.set_render_target(Some(&rtv)).map_err(js)?;
    let point = SamplerDesc {
        min: Filter::Point,
        mag: Filter::Point,
        mip: Filter::Point,
        u: AddressMode::Border,
        v: AddressMode::Clamp,
        w: AddressMode::Clamp,
        lod_min: 0.,
        lod_max: f32::MAX,
    };
    let color = [0.25, 0.5, 0.75, 1.];
    let options = SamplerOptions {
        border_color: color,
        ..Default::default()
    };
    let bordering = device
        .create_sampler_state_with_options(point, options)
        .map_err(js)?;
    let linear = device
        .create_sampler_state_with_options(
            SamplerDesc {
                min: Filter::Linear,
                mag: Filter::Linear,
                mip: Filter::Linear,
                ..point
            },
            options,
        )
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(colored))
        .map_err(js)?;
    for (u, offset, sampler, expected) in [
        (-0.125, 0, &bordering, color),
        (1.125, 0, &bordering, color),
        (0., 0, &linear, [0.625, 0.25, 0.375, 1.]),
        (1., 0, &linear, [0.625, 0.75, 0.375, 1.]),
        (-0.125, 1, &bordering, [1., 0., 0., 1.]),
        (0.875, 1, &bordering, color),
    ] {
        let pixel = device
            .create_pixel_shader(&shader::addressed_sample_pixel_shader(u, 0., offset, false))
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(sampler))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "D3D11 Border sample at {u} {offset} produced {:?}",
                bytemuck::cast_slice::<u8, f32>(&map.bytes().unwrap()[..16])
            )));
        }
        map.unmap().map_err(js)?;
    }

    let signed = device
        .create_texture_2d(
            Texture2DDesc {
                width: 1,
                height: 1,
                mip_levels: 1,
                format: PixelFormat::Typed(TypedFormat::R8Snorm),
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[TextureData {
                bytes: &[32],
                row_pitch: 1,
            }]),
        )
        .map_err(js)?;
    let signed_view = device
        .create_shader_resource_view(&signed, 0, 1)
        .map_err(js)?;
    let clamped = device
        .create_sampler_state_with_options(
            point,
            SamplerOptions {
                border_color: [-2., 0.5, 0.75, 0.25],
                ..options
            },
        )
        .map_err(js)?;
    context
        .set_sampler(ShaderStage::Pixel, 2, Some(&clamped))
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(&shader::addressed_sample_pixel_shader(-1., 0., 0, false))
        .map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    for (view, expected) in [
        (Some(colored), [0.0f32, 0.5, 0.75, 0.25]),
        (Some(&signed_view), [-1., 0., 0., 1.]),
        (None, [0.; 4]),
        (Some(colored), [0., 0.5, 0.75, 0.25]),
    ] {
        context
            .set_shader_resource(ShaderStage::Pixel, 4, view)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "D3D11 Border format defaults produced {:?}",
                bytemuck::cast_slice::<u8, f32>(&map.bytes().unwrap()[..16])
            )));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_comparison_sampler(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use modern_shader_bytes as shader;
    use ringdx::{
        direct3d11::{
            CpuAccess, MapMode, SamplerDesc, SamplerOptions, Texture2DDesc, TextureBind,
            TextureData, TextureUsage,
        },
        graphics::{AddressMode, Compare, TypedFormat, modern::Filter},
        shaders::ShaderStage,
    };
    let context = device.immediate_context();
    let r16 = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 1,
                mip_levels: 2,
                format: PixelFormat::Typed(TypedFormat::R16Unorm),
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[
                TextureData {
                    bytes: &[0, 0, 255, 255],
                    row_pitch: 4,
                },
                TextureData {
                    bytes: &[255, 255],
                    row_pitch: 2,
                },
            ]),
        )
        .map_err(js)?;
    let texture = device.create_shader_resource_view(&r16, 0, 2).map_err(js)?;
    let output = device.create_texture_2d(target, None).map_err(js)?;
    let rtv = device.create_render_target_view(&output).map_err(js)?;
    let packed = device
        .create_multisampled_texture_2d(target, 8)
        .map_err(js)?;
    let packed_target = device.create_render_target_view(&packed).map_err(js)?;
    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..target
            },
            None,
        )
        .map_err(js)?;
    let sampler = SamplerDesc {
        min: Filter::Linear,
        mag: Filter::Linear,
        mip: Filter::Point,
        u: AddressMode::Border,
        v: AddressMode::Clamp,
        w: AddressMode::Clamp,
        lod_min: 0.,
        lod_max: f32::MAX,
    };
    let state = SamplerOptions {
        comparison: Some(Compare::LessEqual),
        border_color: [0.75, 0., 0., 0.],
        ..Default::default()
    };
    let plain = device
        .create_sampler_state_with_options(sampler, state)
        .map_err(js)?;
    let biased = device
        .create_sampler_state_with_options(
            sampler,
            SamplerOptions {
                lod_bias: 1.,
                ..state
            },
        )
        .map_err(js)?;

    for (u, reference, explicit, bound, state, expected) in [
        (0.5, 0.5, false, true, Some(&plain), 128),
        (0.5, 0.5, true, true, Some(&plain), 128),
        (0.5, 0.5, true, true, Some(&biased), 255),
        (0.25, -1., true, true, Some(&plain), 255),
        (-0.5, 0.5, true, true, Some(&plain), 255),
        (-0.5, 0.875, true, true, Some(&plain), 0),
        (-0.5, 0.5, true, false, Some(&plain), 0),
        (0.5, 0.5, true, true, None, 0),
    ] {
        let pixel = device
            .create_pixel_shader(&shader::comparison_pixel_shader(
                3,
                [u, 0.5, 0., 0.],
                reference,
                explicit,
            ))
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, bound.then_some(&texture))
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, state)
            .map_err(js)?;
        for software in [false, true] {
            context
                .set_render_target(Some(if software { &packed_target } else { &rtv }))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            if software {
                context
                    .resolve_texture_2d(renderer, (&output, 0, 0), (&packed, 0, 0))
                    .map_err(js)?;
            }
            context
                .copy_texture_2d(renderer, &staging, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap()[..4] != [expected; 4] {
                return Err(js(format!(
                    "D3D11 comparison sampler ({u}, {reference}, {explicit}, {bound}, {software}) produced {:?}, expected {expected}",
                    &map.bytes().unwrap()[..4]
                )));
            }
            map.unmap().map_err(js)?;
        }
    }
    let sampler_point = device
        .create_sampler_state_with_options(
            SamplerDesc {
                min: Filter::Point,
                mag: Filter::Point,
                mip: Filter::Point,
                ..sampler
            },
            state,
        )
        .map_err(js)?;
    let values = [
        true, false, true, false, false, false, false, true, false, true, true, true,
    ]
    .map(|far| if far { [255, 255] } else { [0, 0] });
    let faces = values.each_ref().map(|bytes| TextureData {
        bytes,
        row_pitch: 2,
    });
    let cubes = device
        .create_cube_texture_array(
            Texture2DDesc {
                width: 1,
                height: 1,
                mip_levels: 1,
                format: PixelFormat::Typed(TypedFormat::R16Unorm),
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            2,
            Some(&faces),
        )
        .map_err(js)?;
    use ringdx::graphics::modern::TextureDimension;
    let first = device
        .create_shader_resource_view_at_layers(&cubes, TextureDimension::Cube, 0, 1, 0, 6)
        .map_err(js)?;
    let array = device
        .create_shader_resource_view_at_layers(&cubes, TextureDimension::CubeArray, 0, 1, 0, 12)
        .map_err(js)?;
    context.set_render_target(Some(&rtv)).map_err(js)?;
    for (code, view, state, expected) in [
        (
            shader::comparison_pixel_shader(6, [1., 0., 0., 0.], 0.5, true),
            &first,
            &sampler_point,
            [255; 4],
        ),
        (
            shader::comparison_pixel_shader(6, [1., 0., 1., 0.], 0.5, true),
            &first,
            &sampler_point,
            [0; 4],
        ),
        (
            shader::comparison_pixel_shader(6, [1., 0., 1., 0.], 0.5, false),
            &first,
            &plain,
            [128; 4],
        ),
        (
            shader::comparison_pixel_shader(6, [1., 1., 1., 0.], 0.5, true),
            &first,
            &plain,
            [191; 4],
        ),
        (
            shader::comparison_pixel_shader(10, [1., 0., 0., 1.], 0.5, true),
            &array,
            &sampler_point,
            [0; 4],
        ),
        (
            shader::gather_pixel_shader(6, [1., 1., 1., 0.], 0, Some(0.5), None, false),
            &first,
            &plain,
            [0, 255, 170, 255],
        ),
        (
            shader::mixed_comparison_cube_pixel_shader(),
            &first,
            &plain,
            [0, 0, 0, 255],
        ),
    ] {
        let pixel = device.create_pixel_shader(&code).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(view))
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(state))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..4] != expected {
            return Err(js(format!(
                "D3D11 cube comparison produced {:?}, expected {expected:?}",
                &map.bytes().unwrap()[..4]
            )));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_gather_sampler(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use modern_shader_bytes as shader;
    use ringdx::{
        direct3d11::{
            CpuAccess, MapMode, SamplerDesc, SamplerOptions, Texture2DDesc, TextureBind,
            TextureData, TextureUsage,
        },
        graphics::{AddressMode, Compare, TypedFormat, modern::Filter},
        shaders::ShaderStage,
    };
    let context = device.immediate_context();
    let source = Texture2DDesc {
        bind: TextureBind::SHADER_RESOURCE,
        mip_levels: 2,
        ..target
    };
    let texture = device
        .create_texture_2d(
            source,
            Some(&[
                TextureData {
                    bytes: &[0, 0, 0, 255, 0, 64, 0, 255, 0, 128, 0, 255, 0, 255, 0, 255],
                    row_pitch: 8,
                },
                TextureData {
                    bytes: &[255, 32, 255, 255],
                    row_pitch: 4,
                },
            ]),
        )
        .map_err(js)?;
    let depth = device
        .create_texture_2d(
            Texture2DDesc {
                format: PixelFormat::Typed(TypedFormat::R16Unorm),
                ..source
            },
            Some(&[
                TextureData {
                    bytes: &[0, 0, 255, 255, 255, 255, 0, 0],
                    row_pitch: 4,
                },
                TextureData {
                    bytes: &[128, 128],
                    row_pitch: 2,
                },
            ]),
        )
        .map_err(js)?;
    let color_view = device
        .create_shader_resource_view(&texture, 0, 2)
        .map_err(js)?;
    let depth_view = device
        .create_shader_resource_view(&depth, 0, 2)
        .map_err(js)?;
    let output = device.create_texture_2d(target, None).map_err(js)?;
    let view = device.create_render_target_view(&output).map_err(js)?;
    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..target
            },
            None,
        )
        .map_err(js)?;
    context.set_render_target(Some(&view)).map_err(js)?;
    let desc = SamplerDesc {
        min: Filter::Point,
        mag: Filter::Linear,
        mip: Filter::Point,
        u: AddressMode::Border,
        v: AddressMode::Clamp,
        w: AddressMode::Clamp,
        lod_min: 1.,
        lod_max: f32::MAX,
    };
    let options = SamplerOptions {
        border_color: [0.75; 4],
        lod_bias: 2.,
        ..Default::default()
    };
    let regular = device
        .create_sampler_state_with_options(desc, options)
        .map_err(js)?;
    let compare = device
        .create_sampler_state_with_options(
            desc,
            SamplerOptions {
                comparison: Some(Compare::LessEqual),
                ..options
            },
        )
        .map_err(js)?;
    for (source, sampler, component, reference, offset, expected) in [
        (&color_view, &regular, 1, None, None, [128, 255, 64, 0]),
        (
            &color_view,
            &regular,
            1,
            None,
            Some([1, 0]),
            [255, 191, 191, 64],
        ),
        (&depth_view, &compare, 0, Some(0.5), None, [255, 0, 255, 0]),
        (
            &depth_view,
            &compare,
            0,
            Some(0.5),
            Some([-1, 0]),
            [255, 255, 0, 255],
        ),
    ] {
        let code =
            shader::gather_pixel_shader(3, [0.5, 0.5, 0., 0.], component, reference, offset, false);
        let pixel = device.create_pixel_shader(&code).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(source))
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(sampler))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..4] != expected {
            return Err(js(format!(
                "D3D11 gather ({component}, {reference:?}, {offset:?}) produced {:?}, expected {expected:?}",
                &map.bytes().unwrap()[..4]
            )));
        }
        map.unmap().map_err(js)?;
    }

    use ringdx::direct3d11::queries::FORMAT_SHADER_GATHER;
    use ringdx::graphics::CompressedFormat as Bc;

    let bc1 = [0, 248, 0, 248, 0, 0, 0, 0];
    let bc4 = [127, 127, 0, 0, 0, 0, 0, 0];
    let bc2 = [[255; 8], bc1];
    let bc3 = [[255, 255, 0, 0, 0, 0, 0, 0], bc1];
    let bc5 = [bc4, bc4];
    let bc6 = [0; 16];
    let bc7 = [0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let gather = device
        .create_pixel_shader(&shader::gather_pixel_shader(
            3,
            [0.5, 0.5, 0., 0.],
            0,
            None,
            None,
            false,
        ))
        .map_err(js)?;
    context.set_pixel_shader(Some(&gather)).map_err(js)?;
    context
        .set_sampler(ShaderStage::Pixel, 2, Some(&regular))
        .map_err(js)?;
    for (format, bytes, expected) in [
        (Bc::Bc1Unorm, bc1.as_slice(), 255),
        (Bc::Bc1UnormSrgb, bc1.as_slice(), 255),
        (Bc::Bc2Unorm, bc2.as_flattened(), 255),
        (Bc::Bc2UnormSrgb, bc2.as_flattened(), 255),
        (Bc::Bc3Unorm, bc3.as_flattened(), 255),
        (Bc::Bc3UnormSrgb, bc3.as_flattened(), 255),
        (Bc::Bc4Unorm, bc4.as_slice(), 127),
        (Bc::Bc4Snorm, bc4.as_slice(), 255),
        (Bc::Bc5Unorm, bc5.as_flattened(), 127),
        (Bc::Bc5Snorm, bc5.as_flattened(), 255),
        (Bc::Bc6hUf16, bc6.as_slice(), 0),
        (Bc::Bc6hSf16, bc6.as_slice(), 0),
        (Bc::Bc7Unorm, bc7.as_slice(), 0),
        (Bc::Bc7UnormSrgb, bc7.as_slice(), 0),
    ] {
        if device.check_format_support(format as u32).map_err(js)? & FORMAT_SHADER_GATHER == 0 {
            return Err(js(format!("Missing Gather4 role for {format:?}")));
        }
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    mip_levels: 1,
                    format: PixelFormat::Compressed(format),
                    ..source
                },
                Some(&[TextureData {
                    bytes,
                    row_pitch: format.block_bytes(),
                }]),
            )
            .map_err(js)?;
        let texture_view = device
            .create_shader_resource_view(&texture, 0, 1)
            .map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&texture_view))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let actual = &map.bytes().unwrap()[..4];
        if actual.iter().any(|&value| value.abs_diff(expected) > 1) {
            return Err(js(format!(
                "{format:?} Gather4 returned {actual:?}, expected {expected}"
            )));
        }
        map.unmap().map_err(js)?;
    }

    let red = device
        .create_texture_2d(
            Texture2DDesc {
                format: PixelFormat::R8Unorm,
                mip_levels: 1,
                ..source
            },
            Some(&[TextureData {
                bytes: &[5, 12, 19, 37],
                row_pitch: 2,
            }]),
        )
        .map_err(js)?;
    let red_view = device.create_shader_resource_view(&red, 0, 1).map_err(js)?;
    let clamp = device
        .create_sampler_state(SamplerDesc {
            u: AddressMode::Clamp,
            ..desc
        })
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(&shader::gather_pixel_shader(
            3,
            [0.5, 0.5, 0., 0.],
            0,
            None,
            None,
            false,
        ))
        .map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    context.set_sampler(ShaderStage::Pixel, 2, Some(&clamp)).map_err(js)?;
    context.set_shader_resource(ShaderStage::Pixel, 4, Some(&color_view)).map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    let pipelines = renderer.statistics().cached_pipelines;
    context.set_shader_resource(ShaderStage::Pixel, 4, Some(&red_view)).map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    if renderer.statistics().cached_pipelines != pipelines {
        return Err(js("D3D11 clamp Gather4 recompiled for an unused format-specific border color"));
    }
    context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    if map.bytes().unwrap()[..4] != [19, 37, 12, 5] {
        return Err(js("D3D11 Gather4 reused stale texture data"));
    }
    map.unmap().map_err(js)?;

    let words = [1u32, 17, 0x1234_5678, 0xdead_beef];
    let integers = device
        .create_texture_2d(
            Texture2DDesc {
                format: PixelFormat::Typed(TypedFormat::R32Uint),
                mip_levels: 1,
                ..source
            },
            Some(&[TextureData {
                bytes: bytemuck::bytes_of(&words),
                row_pitch: 8,
            }]),
        )
        .map_err(js)?;
    let integer_srv = device
        .create_shader_resource_view(&integers, 0, 1)
        .map_err(js)?;
    let integer_target = Texture2DDesc {
        format: PixelFormat::Typed(TypedFormat::Rgba32Uint),
        ..target
    };
    let integer_output = device.create_texture_2d(integer_target, None).map_err(js)?;
    let integer_rtv = device
        .create_render_target_view(&integer_output)
        .map_err(js)?;
    let integer_staging = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..integer_target
            },
            None,
        )
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(&shader::gather_pixel_shader(
            3,
            [0.5, 0.5, 0., 0.],
            0,
            None,
            None,
            true,
        ))
        .map_err(js)?;
    context.set_render_target(Some(&integer_rtv)).map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&integer_srv))
        .map_err(js)?;
    context
        .set_sampler(ShaderStage::Pixel, 2, None)
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context
        .copy_texture_2d(renderer, &integer_staging, &integer_output)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &integer_staging, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    let expected = [words[2], words[3], words[1], words[0]];
    if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&expected) {
        return Err(js("D3D11 gather changed integer bits or tap order"));
    }
    map.unmap().map_err(js)?;
    Ok(())
}

async fn verify_integer_render_targets(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    desc: ringdx::direct3d11::Texture2DDesc,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureUsage, queries::*},
        graphics::TypedFormat,
        shaders::ShaderStage,
    };
    let context = device.immediate_context();
    let clear = [-33_554_432., 3.5, f32::NAN, f32::INFINITY];
    for (signed, format, clear_bits, values) in [
        (
            false,
            TypedFormat::Rgba32Uint,
            [0, 4, 0, u32::MAX],
            [u32::MAX, 0x1020_3040, u32::MAX / 2, 7],
        ),
        (
            true,
            TypedFormat::Rgba32Sint,
            [(-33_554_429i32) as u32, 4, 0, i32::MAX as u32],
            [
                i32::MIN as u32,
                (-256i32) as u32,
                0x1020_3040,
                i32::MAX as u32,
            ],
        ),
    ] {
        let roles = device.check_format_support(format as u32).map_err(js)?;
        if roles & (FORMAT_RENDER_TARGET | FORMAT_SHADER_LOAD | FORMAT_BLENDABLE)
            != FORMAT_RENDER_TARGET | FORMAT_SHADER_LOAD
        {
            return Err(js(
                "integer color attachment advertised inaccurate format roles",
            ));
        }
        let target = Texture2DDesc {
            format: PixelFormat::Typed(format),
            ..desc
        };
        let texture = device.create_texture_2d(target, None).map_err(js)?;
        let view = device.create_render_target_view(&texture).map_err(js)?;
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
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::integer_target_pixel_shader(
                signed, values,
            ))
            .map_err(js)?;
        context.set_render_target(Some(&view)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .clear_render_target_view(renderer, &view, clear)
            .map_err(js)?;
        for (draw, expected) in [(false, clear_bits), (true, values)] {
            if draw {
                context.draw(renderer, 3, 0).map_err(js)?;
            }
            context
                .copy_texture_2d(renderer, &readback, &texture)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let bytes = map.bytes().unwrap();
            let actual = std::array::from_fn::<_, 4, _>(|lane| {
                u32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap())
            });
            if actual != expected {
                return Err(js(format!(
                    "integer RTV {format:?} drawing={draw} produced {actual:x?}, expected {expected:x?}"
                )));
            }
            map.unmap().map_err(js)?;
        }

        let (multisample_format, written) = if signed {
            (
                TypedFormat::Rgba8Sint,
                [(-128i32) as u32, (-128i32) as u32, 127, 127],
            )
        } else {
            (TypedFormat::Rgba8Uint, [255, 255, 255, 7])
        };
        let roles = device
            .check_format_support(multisample_format as u32)
            .map_err(js)?;
        if roles
            & (FORMAT_MULTISAMPLE_RENDERTARGET
                | FORMAT_MULTISAMPLE_LOAD
                | FORMAT_MULTISAMPLE_RESOLVE)
            != FORMAT_MULTISAMPLE_RENDERTARGET | FORMAT_MULTISAMPLE_LOAD
        {
            return Err(js(
                "native integer sample planes advertise an incorrect resolve role",
            ));
        }
        let desc = Texture2DDesc {
            format: PixelFormat::Typed(multisample_format),
            bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
            ..target
        };
        for count in [4, 8] {
            if device
                .check_multisample_quality_levels(multisample_format as u32, count)
                .map_err(js)?
                != 1
            {
                return Err(js(format!(
                    "missing {count}x {multisample_format:?} quality level"
                )));
            }
            let ms = device
                .create_multisampled_texture_2d(desc, count)
                .map_err(js)?;
            let dest = device
                .create_multisampled_texture_2d(desc, count)
                .map_err(js)?;
            let ms_target = device.create_render_target_view(&ms).map_err(js)?;
            let samples = device
                .create_shader_resource_view(&dest, 0, 1)
                .map_err(js)?;
            context.set_render_target(Some(&ms_target)).map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            context
                .clear_render_target_view(renderer, &ms_target, [11., 12., 13., 14.])
                .map_err(js)?;
            context.set_blend_state(None, None, 1 << 2).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &dest, &ms).map_err(js)?;
            context.set_render_target(Some(&view)).map_err(js)?;
            context.set_blend_state(None, None, u32::MAX).map_err(js)?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(&samples))
                .map_err(js)?;
            for (sample, expected) in [(0, [11, 12, 13, 14]), (2, written)] {
                let load = device
                    .create_pixel_shader(&modern_shader_bytes::integer_multisample_load_shader(
                        count, sample, signed,
                    ))
                    .map_err(js)?;
                context.set_pixel_shader(Some(&load)).map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                context
                    .copy_texture_2d(renderer, &readback, &texture)
                    .map_err(js)?;
                let map = context
                    .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let bytes = map.bytes().unwrap();
                let actual = std::array::from_fn::<_, 4, _>(|lane| {
                    u32::from_le_bytes(bytes[lane * 4..lane * 4 + 4].try_into().unwrap())
                });
                if actual != expected {
                    return Err(js(format!(
                        "{multisample_format:?} {count}x sample {sample} produced {actual:x?}, expected {expected:x?}"
                    )));
                }
                map.unmap().map_err(js)?;
            }
        }
    }
    let packed = Texture2DDesc {
        format: PixelFormat::Typed(TypedFormat::Rgb10A2Uint),
        ..desc
    };
    let texture = device.create_texture_2d(packed, None).map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                usage: TextureUsage::Staging(CpuAccess::Read),
                bind: TextureBind(0),
                ..packed
            },
            None,
        )
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [1023., 509., 640., 3.])
        .map_err(js)?;
    context
        .copy_texture_2d(renderer, &staging, &texture)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    let word = (1023u32 | 509 << 10 | 640 << 20 | 3 << 30).to_le_bytes();
    if !map
        .bytes()
        .unwrap()
        .chunks_exact(4)
        .all(|texel| texel == word)
    {
        return Err(js(format!(
            "R10G10B10A2_UINT clear lost packed bits: {:?}",
            map.bytes()
        )));
    }
    map.unmap().map_err(js)?;
    Ok(())
}
