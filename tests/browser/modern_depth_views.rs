#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_depth_views(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, Device, Error,
                InputElement, MapMode, OutputUav, OutputUavSlot, SamplerDesc, SamplerOptions,
                Texture1DDesc, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                AddressMode, Compare, Cull, StencilOp, StencilState, TypedFormat,
                modern::{
                    DepthReadOnly, Filter, TextureAspect, TextureDimension, VertexFormat, Viewport,
                },
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
            .map_err(js)?;
        let vertices: [[f32; 8]; 3] = [
            [-1., -1., 0.5, 1., 1., 0., 0., 1.],
            [-1., 3., 0.5, 1., 0., 1., 0., 1.],
            [3., -1., 0.5, 1., 0., 0., 1., 1.],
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
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        let draw_shader = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;

        let comparison = device
            .create_sampler_state_with_options(
                SamplerDesc {
                    min: Filter::Point,
                    mag: Filter::Point,
                    mip: Filter::Point,
                    u: AddressMode::Clamp,
                    v: AddressMode::Clamp,
                    w: AddressMode::Clamp,
                    lod_min: 0.0,
                    lod_max: f32::MAX,
                },
                SamplerOptions {
                    comparison: Some(Compare::Equal),
                    ..Default::default()
                },
            )
            .map_err(js)?;
        for (format, typed, sample_counts) in [
            (PixelFormat::Z24S8, 45, &[1, 4, 8][..]),
            (PixelFormat::Z32Float, 40, &[1, 4, 8][..]),
            (PixelFormat::Z32FloatS8, 20, &[1, 4, 8][..]),
            (PixelFormat::Z16, 55, &[1, 4, 8][..]),
        ] {
            if format.has_stencil() {
                let expected = 0x100 | 0x400000; // SHADER_LOAD | MULTISAMPLE_LOAD
                let aliases = if typed == 45 { [46, 47] } else { [21, 22] };
                for alias in aliases {
                    if device.check_format_support(alias).map_err(js)? & expected != expected {
                        return Err(js(format!(
                            "Depth/stencil alias {alias} missing load support"
                        )));
                    }
                }
            }
            let stencil = format.has_stencil().then_some(
                [StencilState {
                    test: Compare::Always,
                    fail: StencilOp::Keep,
                    depth_fail: StencilOp::Keep,
                    pass: StencilOp::Replace,
                    read_mask: 255,
                    write_mask: 255,
                }; 2],
            );
            let state = device
                .create_depth_stencil_state(DepthStencilDesc {
                    stencil,
                    ..Default::default()
                })
                .map_err(js)?;
            for &samples in sample_counts {
                if device
                    .check_multisample_quality_levels(typed, samples)
                    .map_err(js)?
                    == 0
                {
                    return Err(js(format!("Expected {format:?} {samples}x depth support")));
                }
                let fail = |err| js(format!("{format:?} {samples}x shader views: {err:?}"));
                let depth = device
                    .create_typeless_depth_texture_2d(
                        Texture2DDesc {
                            width: 2,
                            height: 2,
                            mip_levels: 1,
                            format,
                            bind: TextureBind::DEPTH_STENCIL | TextureBind::SHADER_RESOURCE,
                            usage: TextureUsage::Default,
                        },
                        samples,
                    )
                    .map_err(fail)?;
                let dsv = device.create_depth_stencil_view(&depth, 0).map_err(fail)?;
                let depth_plane = device
                    .create_depth_shader_resource_view(&depth, TextureAspect::Depth, 0, 1)
                    .map_err(fail)?;
                let stencil_plane = stencil
                    .map(|_| {
                        device.create_depth_shader_resource_view(
                            &depth,
                            TextureAspect::Stencil,
                            0,
                            1,
                        )
                    })
                    .transpose()
                    .map_err(fail)?;
                let desc = Texture2DDesc {
                    format: PixelFormat::Typed(TypedFormat::Rgba32Float),
                    bind: TextureBind::RENDER_TARGET,
                    ..depth.desc()
                };
                let output = device.create_texture_2d(desc, None).map_err(fail)?;
                let rtv = device.create_render_target_view(&output).map_err(fail)?;
                let stage_desc = Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                };
                let staging = device.create_texture_2d(stage_desc, None).map_err(fail)?;
                let color = if samples == 1 {
                    device.create_texture_2d(
                        Texture2DDesc {
                            format: PixelFormat::Abgr8888,
                            ..desc
                        },
                        None,
                    )
                } else {
                    device.create_multisampled_texture_2d(
                        Texture2DDesc {
                            format: PixelFormat::Abgr8888,
                            ..desc
                        },
                        samples,
                    )
                }
                .map_err(fail)?;
                let draw_rtv = device.create_render_target_view(&color).map_err(fail)?;
                let read_sample = if samples == 1 { 0 } else { 2 };
                let shader_count = if samples == 8 { 0 } else { samples };
                ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.75), stencil.map(|_| 5))
                    .map_err(fail)?;
                let readonly = match (format, samples) {
                    (PixelFormat::Z24S8, 4) => Some((DepthReadOnly::DEPTH, TextureAspect::Depth)),
                    (PixelFormat::Z32FloatS8, 1) => {
                        Some((DepthReadOnly::STENCIL, TextureAspect::Stencil))
                    }
                    _ => None,
                };
                for after_draw in [false, true] {
                    if after_draw {
                        ctx.set_render_targets(Some(&draw_rtv), Some(&dsv))
                            .map_err(fail)?;
                        if ctx.shader_resource(ShaderStage::Pixel, 4).is_some() {
                            return Err(js("Writable DSV did not unbind overlapping SRV"));
                        }
                        ctx.set_depth_stencil_state(Some(&state), 17)
                            .map_err(fail)?;
                        ctx.set_blend_state(None, None, 1 << read_sample)
                            .map_err(fail)?;
                        if let Some((flags, aspect)) = readonly {
                            let readonly_view = device
                                .create_depth_stencil_view_at_layer(&depth, 0, 0, flags)
                                .map_err(fail)?;
                            let clear = match aspect {
                                TextureAspect::Depth => (Some(1.), None),
                                TextureAspect::Stencil => (None, Some(99)),
                                TextureAspect::Color => unreachable!(),
                            };
                            if ctx.clear_depth_stencil_view(
                                renderer,
                                &readonly_view,
                                clear.0,
                                clear.1,
                            ) != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
                            {
                                return Err(js("Cleared an aspect marked read-only"));
                            }
                            let stencil_plane = stencil_plane.as_ref().unwrap();
                            let (read, write) = if aspect == TextureAspect::Depth {
                                (&depth_plane, stencil_plane)
                            } else {
                                (stencil_plane, &depth_plane)
                            };
                            ctx.set_render_targets(None, None).map_err(fail)?;
                            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(read))
                                .map_err(fail)?;
                            ctx.set_shader_resource(ShaderStage::Pixel, 5, Some(write))
                                .map_err(fail)?;
                            ctx.set_render_targets(Some(&draw_rtv), Some(&readonly_view))
                                .map_err(fail)?;
                            if ctx.shader_resource(ShaderStage::Pixel, 4).is_none()
                                || ctx.shader_resource(ShaderStage::Pixel, 5).is_some()
                            {
                                return Err(js("Read-only DSV did not apply hazards per aspect"));
                            }
                            let bytes = if aspect == TextureAspect::Depth {
                                modern_shader_bytes::multisample_texture_load_shader(
                                    shader_count,
                                    read_sample,
                                )
                            } else {
                                modern_shader_bytes::check_integer_texture_shader(
                                    false,
                                    [0, 5, 0, 1],
                                )
                            };
                            let shader = device.create_pixel_shader(&bytes).map_err(fail)?;
                            ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
                            ctx.clear_render_target_view(renderer, &draw_rtv, [0.; 4])
                                .map_err(fail)?;
                            ctx.draw(renderer, 3, 0).map_err(fail)?;
                            let resolve_desc = Texture2DDesc {
                                format: PixelFormat::Abgr8888,
                                ..desc
                            };
                            let resolved = if samples == 1 {
                                color.clone()
                            } else {
                                let resolved =
                                    device.create_texture_2d(resolve_desc, None).map_err(fail)?;
                                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&color, 0, 0))
                                    .map_err(fail)?;
                                resolved
                            };
                            let rgb = device
                                .create_texture_2d(
                                    Texture2DDesc {
                                        format: PixelFormat::Abgr8888,
                                        ..stage_desc
                                    },
                                    None,
                                )
                                .map_err(fail)?;
                            ctx.copy_texture_2d(renderer, &rgb, &resolved)
                                .map_err(fail)?;
                            let map = ctx
                                .map_texture_2d(renderer, &rgb, 0, 0, MapMode::Read)
                                .await
                                .map_err(fail)?;
                            let expected = if aspect == TextureAspect::Depth {
                                [48, 0, 0, 64]
                            } else {
                                [255; 4]
                            };
                            if map.bytes().unwrap()[..4] != expected {
                                return Err(js(format!(
                                    "Simultaneous {aspect:?} Load returned {:?}, expected {expected:?}",
                                    &map.bytes().unwrap()[..4]
                                )));
                            }
                            map.unmap().map_err(fail)?;
                        } else {
                            ctx.set_pixel_shader(Some(&draw_shader)).map_err(fail)?;
                            ctx.draw(renderer, 3, 0).map_err(fail)?;
                        }
                    }
                    ctx.set_render_target(Some(&rtv)).map_err(fail)?;
                    ctx.set_depth_stencil_state(None, 0).map_err(fail)?;
                    ctx.set_blend_state(None, None, u32::MAX).map_err(fail)?;
                    let sample_indices = if after_draw && samples > 1 {
                        &[read_sample, 0][..]
                    } else {
                        &[read_sample][..]
                    };
                    for &sample in sample_indices {
                        let changed = after_draw && sample == read_sample;
                        let changed_depth = changed
                            && readonly
                                .is_none_or(|(flags, _)| !flags.contains(TextureAspect::Depth));
                        let exact: f32 = if changed_depth { 0.5 } else { 0.75 };
                        let maximum = match format {
                            PixelFormat::Z16 => 65535.,
                            PixelFormat::Z24S8 => 16777215.,
                            _ => 0.,
                        };
                        let expected_depth = if maximum > 0. {
                            ((f64::from(exact) * maximum).round_ties_even() / maximum) as f32
                        } else {
                            exact
                        };
                        let expected = if samples == 1 {
                            [0., 0., expected_depth, 1.]
                        } else {
                            [expected_depth, 0., 0., 1.]
                        };
                        let bytes = if samples == 1 {
                            modern_shader_bytes::load_pixel_shader(3, [0; 4])
                        } else {
                            modern_shader_bytes::multisample_texture_load_shader(
                                shader_count,
                                sample,
                            )
                        };
                        let ld = device.create_pixel_shader(&bytes).map_err(fail)?;
                        ctx.set_pixel_shader(Some(&ld)).map_err(fail)?;
                        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&depth_plane))
                            .map_err(fail)?;
                        ctx.draw(renderer, 3, 0).map_err(fail)?;
                        ctx.copy_texture_2d(renderer, &staging, &output)
                            .map_err(fail)?;
                        let mapped = ctx
                            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                            .await
                            .map_err(fail)?;
                        let actual = std::array::from_fn(|lane| {
                            let pos = lane * 4;
                            f32::from_le_bytes(
                                mapped.bytes().unwrap()[pos..pos + 4].try_into().unwrap(),
                            )
                        });
                        if actual != expected {
                            return Err(js(format!(
                                "{format:?} {samples}x sample {sample} after_draw={after_draw}: depth Load returned {actual:?}, expected {expected:?}"
                            )));
                        }
                        mapped.unmap().map_err(fail)?;

                        if samples == 1 {
                            ctx.set_sampler(ShaderStage::Pixel, 2, Some(&comparison))
                                .map_err(fail)?;
                            for (bytes, expected) in [
                                (
                                    modern_shader_bytes::comparison_pixel_shader(
                                        3, [0.5; 4], exact, true,
                                    ),
                                    1.0f32,
                                ),
                                (
                                    modern_shader_bytes::gather_pixel_shader(
                                        3,
                                        [0.5; 4],
                                        0,
                                        Some(exact),
                                        None,
                                        false,
                                    ),
                                    1.0,
                                ),
                                (
                                    modern_shader_bytes::comparison_pixel_shader(
                                        3,
                                        [0.5; 4],
                                        exact - 0.005,
                                        true,
                                    ),
                                    0.0,
                                ),
                            ] {
                                let shader = device.create_pixel_shader(&bytes).map_err(fail)?;
                                ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
                                ctx.draw(renderer, 3, 0).map_err(fail)?;
                                ctx.copy_texture_2d(renderer, &staging, &output)
                                    .map_err(fail)?;
                                let mapped = ctx
                                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                                    .await
                                    .map_err(fail)?;
                                if &mapped.bytes().unwrap()[..16]
                                    != bytemuck::bytes_of(&[expected; 4])
                                {
                                    return Err(js(format!(
                                        "{format:?} depth comparison at {exact} produced {:?}, expected {expected}",
                                        &mapped.bytes().unwrap()[..16]
                                    )));
                                }
                                mapped.unmap().map_err(fail)?;
                            }
                            ctx.set_sampler(ShaderStage::Pixel, 2, None).map_err(fail)?;
                        }

                        if let Some(stencil_plane) = &stencil_plane {
                            let changed_stencil = changed
                                && readonly.is_none_or(|(flags, _)| {
                                    !flags.contains(TextureAspect::Stencil)
                                });
                            let count = if changed_stencil { 17 } else { 5 };
                            let expected = [0u32, count, 0, 1];
                            let integer = samples > 1;
                            let (target, output, staging) = if integer {
                                let format = PixelFormat::Typed(TypedFormat::Rgba32Uint);
                                let output = device
                                    .create_texture_2d(Texture2DDesc { format, ..desc }, None)
                                    .map_err(fail)?;
                                let target =
                                    device.create_render_target_view(&output).map_err(fail)?;
                                let staging = device
                                    .create_texture_2d(
                                        Texture2DDesc {
                                            format,
                                            ..stage_desc
                                        },
                                        None,
                                    )
                                    .map_err(fail)?;
                                (target, output, staging)
                            } else {
                                (rtv.clone(), output.clone(), staging.clone())
                            };
                            let bytes = if integer {
                                modern_shader_bytes::integer_multisample_load_shader(
                                    shader_count,
                                    sample,
                                    false,
                                )
                            } else {
                                modern_shader_bytes::check_integer_texture_shader(false, expected)
                            };
                            let shader = device.create_pixel_shader(&bytes).map_err(fail)?;
                            ctx.set_render_target(Some(&target)).map_err(fail)?;
                            ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
                            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(stencil_plane))
                                .map_err(fail)?;
                            ctx.draw(renderer, 3, 0).map_err(fail)?;
                            ctx.copy_texture_2d(renderer, &staging, &output)
                                .map_err(fail)?;
                            let mapped = ctx
                                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                                .await
                                .map_err(fail)?;
                            let actual = std::array::from_fn(|lane| {
                                let pos = lane * 4;
                                u32::from_le_bytes(
                                    mapped.bytes().unwrap()[pos..pos + 4].try_into().unwrap(),
                                )
                            });
                            let expected = if integer {
                                expected
                            } else {
                                [1.0_f32.to_bits(); 4]
                            };
                            if actual != expected {
                                return Err(js(format!(
                                    "{format:?} {samples}x sample {sample} after_draw={after_draw}: stencil Load returned {actual:?}, expected {expected:?}"
                                )));
                            }
                            mapped.unmap().map_err(fail)?;
                            ctx.set_render_target(Some(&rtv)).map_err(fail)?;
                        }
                    }
                }
            }
        }
        use ringdx::direct3d11::{TextureData, queries::FORMAT_SHADER_SAMPLE};
        for (format, depth, stencil, raw) in [
            (
                PixelFormat::Z24S8,
                46,
                47,
                &[0, 0, 0x40, 3, 0xff, 0xff, 0xbf, 7][..],
            ),
            (
                PixelFormat::Z32FloatS8,
                21,
                22,
                &[0, 0, 0x80, 0x3e, 3, 0, 0, 0, 0, 0, 0x40, 0x3f, 7, 0, 0, 0],
            ),
        ] {
            let filterable = renderer.modern_texture_support(format).shader_sample;
            assert_eq!(
                device.check_format_support(depth).map_err(js)? & FORMAT_SHADER_SAMPLE != 0,
                filterable
            );
            assert_eq!(
                device.check_format_support(stencil).map_err(js)? & FORMAT_SHADER_SAMPLE,
                0
            );
            assert_eq!(
                device.check_format_support(depth - 1).map_err(js)? & FORMAT_SHADER_SAMPLE,
                0
            );
            if !filterable {
                continue;
            }
            let fail = |error| js(format!("DXGI {depth} filtered depth: {error:?}"));
            let desc = Texture2DDesc {
                width: 2,
                height: 1,
                mip_levels: 1,
                format,
                bind: TextureBind::DEPTH_STENCIL | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            };
            let input = device
                .create_typeless_depth_texture_2d(desc, 1)
                .map_err(fail)?;
            let source = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    Some(&[TextureData {
                        bytes: raw,
                        row_pitch: raw.len() as u32,
                    }]),
                )
                .map_err(fail)?;
            ctx.copy_texture_2d(renderer, &input, &source)
                .map_err(fail)?;
            let sampled = device
                .create_depth_shader_resource_view(&input, TextureAspect::Depth, 0, 1)
                .map_err(fail)?;
            let desc = Texture2DDesc {
                width: 2,
                height: 2,
                format: PixelFormat::Typed(TypedFormat::Rgba32Float),
                bind: TextureBind::RENDER_TARGET,
                ..desc
            };
            let output = device.create_texture_2d(desc, None).map_err(fail)?;
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(fail)?;
            let view = device.create_render_target_view(&output).map_err(fail)?;
            let sampler = device
                .create_sampler_state(SamplerDesc {
                    min: Filter::Linear,
                    mag: Filter::Linear,
                    mip: Filter::Linear,
                    u: AddressMode::Clamp,
                    v: AddressMode::Clamp,
                    w: AddressMode::Clamp,
                    lod_min: 0.,
                    lod_max: f32::MAX,
                })
                .map_err(fail)?;
            let shader = device
                .create_pixel_shader(&modern_shader_bytes::addressed_sample_pixel_shader(
                    0.5, 0., 0, false,
                ))
                .map_err(fail)?;
            ctx.set_render_target(Some(&view)).map_err(fail)?;
            ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
            ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
                .map_err(fail)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&sampled))
                .map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.copy_texture_2d(renderer, &staging, &output)
                .map_err(fail)?;
            let mapped = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            let actual = &mapped.bytes().unwrap()[..16];
            assert_eq!(
                actual,
                bytemuck::bytes_of(&[0.5f32, 0., 0., 1.]),
                "DXGI {depth}"
            );
            mapped.unmap().map_err(fail)?;
        }
        let desc = Texture2DDesc {
            width: 4,
            height: 4,
            mip_levels: 2,
            format: PixelFormat::Z24S8,
            bind: TextureBind::DEPTH_STENCIL | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let one = device
            .create_typeless_depth_texture_1d(Texture1DDesc {
                width: desc.width,
                mip_levels: desc.mip_levels,
                array_size: 3,
                format: PixelFormat::Z16,
                bind: desc.bind,
                usage: desc.usage,
            })
            .map_err(js)?;
        let two = device
            .create_typeless_depth_texture_2d_layers(desc, 1, 3, false)
            .map_err(js)?;
        let cube = device
            .create_typeless_depth_texture_2d_layers(desc, 1, 6, true)
            .map_err(js)?;
        let cubes = device
            .create_typeless_depth_texture_2d_layers(desc, 1, 12, true)
            .map_err(js)?;
        let output_desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::Rgba32Float),
            bind: TextureBind::RENDER_TARGET,
            ..desc
        };
        let output = device.create_texture_2d(output_desc, None).map_err(js)?;
        let rtv = device.create_render_target_view(&output).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..output_desc
                },
                None,
            )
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
        ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
            .map_err(js)?;
        for (resource, dimension, layers, bytecode, expected) in [
            (
                &one,
                TextureDimension::D1Array,
                1..3,
                modern_shader_bytes::load_pixel_shader(7, [0, 1, 0, 0]),
                32768. / 65535.,
            ),
            (
                &two,
                TextureDimension::D2Array,
                1..3,
                modern_shader_bytes::array_texture_load_shader(8),
                8388608. / 16777215.,
            ),
            (
                &cube,
                TextureDimension::Cube,
                0..6,
                modern_shader_bytes::sample_pixel_shader(6),
                8388608. / 16777215.,
            ),
            (
                &cubes,
                TextureDimension::CubeArray,
                6..12,
                modern_shader_bytes::sample_pixel_shader(10),
                8388608. / 16777215.,
            ),
        ] {
            let fail = |error| js(format!("{dimension:?} depth view: {error:?}"));
            let mip = 1;
            // Sentinel values around the selected view catch wrong mip or layer indexing.
            for layer in 0..resource.array_size() {
                let selected = if layers.len() == 2 {
                    layer == layers.end - 1
                } else {
                    layers.contains(&layer)
                };
                for level in 0..resource.desc().mip_levels {
                    let dsv = device
                        .create_depth_stencil_view_at_layer(
                            resource,
                            level,
                            layer,
                            DepthReadOnly::default(),
                        )
                        .map_err(fail)?;
                    ctx.clear_depth_stencil_view(
                        renderer,
                        &dsv,
                        Some(if selected && mip == level { 0.5 } else { 0.25 }),
                        None,
                    )
                    .map_err(fail)?;
                }
            }
            let srv = device
                .create_depth_shader_resource_view_at_layers(
                    resource,
                    dimension,
                    mip,
                    1,
                    layers.clone(),
                    TextureAspect::Depth,
                )
                .map_err(fail)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
                .map_err(fail)?;
            let different = device
                .create_depth_stencil_view_at_layer(
                    resource,
                    0,
                    layers.start,
                    DepthReadOnly::default(),
                )
                .map_err(fail)?;
            ctx.set_render_targets(None, Some(&different))
                .map_err(fail)?;
            if ctx.shader_resource(ShaderStage::Pixel, 4).is_none() {
                return Err(js("Depth view hazard incorrectly evicted a distinct mip"));
            }
            let same = device
                .create_depth_stencil_view_at_layer(
                    resource,
                    mip,
                    layers.start,
                    DepthReadOnly::default(),
                )
                .map_err(fail)?;
            ctx.set_render_targets(None, Some(&same)).map_err(fail)?;
            if ctx.shader_resource(ShaderStage::Pixel, 4).is_some() {
                return Err(js("Depth view hazard missed an intersecting layer"));
            }
            ctx.set_render_target(Some(&rtv)).map_err(fail)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
                .map_err(fail)?;
            let shader = device.create_pixel_shader(&bytecode).map_err(fail)?;
            ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.copy_texture_2d(renderer, &staging, &output)
                .map_err(fail)?;
            let mapped = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            let actual = std::array::from_fn(|lane| {
                let pos = lane * 4;
                f32::from_le_bytes(mapped.bytes().unwrap()[pos..pos + 4].try_into().unwrap())
            });
            let expected = if dimension == TextureDimension::D2Array {
                [expected, 0., 0., 1.]
            } else {
                [0., 0., expected, 1.]
            };
            if actual != expected {
                return Err(js(format!(
                    "{dimension:?} depth subresource returned {actual:?}, expected {expected:?}"
                )));
            }
            mapped.unmap().map_err(fail)?;
        }
        for samples in [4, 8] {
            let fail = |error| js(format!("Depth multisample array {samples}x: {error:?}"));
            let array = device
                .create_typeless_depth_texture_2d_layers(
                    Texture2DDesc {
                        width: 2,
                        height: 2,
                        mip_levels: 1,
                        ..desc
                    },
                    samples,
                    3,
                    false,
                )
                .map_err(fail)?;
            let first = device.create_depth_stencil_view(&array, 0).map_err(fail)?;
            ctx.clear_depth_stencil_view(renderer, &first, Some(0.25), None)
                .map_err(fail)?;
            let dsv = device
                .create_depth_stencil_view_at_layers(&array, 0, 1..3, DepthReadOnly::default())
                .map_err(fail)?;
            let mut deferred = device.create_deferred_context().map_err(fail)?;
            deferred
                .clear_depth_stencil_view(&dsv, Some(0.75), None)
                .map_err(fail)?;
            let commands = deferred.finish_command_list().map_err(fail)?;
            ctx.execute_command_list_with_state(renderer, &commands, true)
                .map_err(fail)?;
            let draw = device
                .create_depth_stencil_view_at_layer(&array, 0, 2, DepthReadOnly::default())
                .map_err(fail)?;
            ctx.set_render_targets(None, Some(&draw)).map_err(fail)?;
            ctx.set_depth_stencil_state(None, 0).map_err(fail)?;
            ctx.set_blend_state(None, None, 1 << 2).map_err(fail)?;
            ctx.set_pixel_shader(Some(&draw_shader)).map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.set_blend_state(None, None, u32::MAX).map_err(fail)?;
            ctx.set_render_target(Some(&rtv)).map_err(fail)?;
            let srv = device
                .create_depth_shader_resource_view_at_layers(
                    &array,
                    TextureDimension::D2MsArray,
                    0,
                    1,
                    1..3,
                    TextureAspect::Depth,
                )
                .map_err(fail)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
                .map_err(fail)?;
            for (layer, sample, expected) in [
                (0, 0, 12582911. / 16777215.),
                (1, 0, 12582911. / 16777215.),
                (1, 2, 8388608. / 16777215.),
                (1, samples, 0.),
                (2, 0, 0.),
            ] {
                let declared = if samples == 4 { 0 } else { 8 };
                let bytes =
                    modern_shader_bytes::multisample_array_load_shader(declared, layer, sample);
                let shader = device.create_pixel_shader(&bytes).map_err(fail)?;
                ctx.set_pixel_shader(Some(&shader)).map_err(fail)?;
                ctx.draw(renderer, 3, 0).map_err(fail)?;
                ctx.copy_texture_2d(renderer, &staging, &output)
                    .map_err(fail)?;
                let mapped = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                let actual = f32::from_le_bytes(mapped.bytes().unwrap()[..4].try_into().unwrap());
                if actual != expected {
                    return Err(js(format!(
                        "{samples}x array layer {layer} sample {sample} was {actual}, expected {expected}"
                    )));
                }
                mapped.unmap().map_err(fail)?;
            }
        }
        let planes = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 2,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let array = device
            .create_texture_2d_array(planes, 4, None)
            .map_err(js)?;
        let color = device
            .create_render_target_view_at_layers(&array, 1, 1..3)
            .map_err(js)?;
        ctx.clear_render_target_view(renderer, &color, [1., 0., 0., 1.])
            .map_err(js)?;
        let color = device
            .create_render_target_view_at_layers(&array, 1, 2..4)
            .map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred
            .clear_render_target_view(&color, [0., 0., 1., 1.])
            .map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        ctx.execute_command_list_with_state(renderer, &commands, true)
            .map_err(js)?;
        let readback = device
            .create_texture_2d_array(
                Texture2DDesc {
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    bind: TextureBind(0),
                    ..planes
                },
                4,
                None,
            )
            .map_err(js)?;
        ctx.copy_texture_2d(renderer, &readback, &array)
            .map_err(js)?;
        for (layer, expected) in [
            [0u8; 4],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 255, 255],
        ]
        .into_iter()
        .enumerate()
        {
            for (mip, expected) in [(0, [0; 4]), (1, expected)] {
                let map = ctx
                    .map_texture_2d(renderer, &readback, mip, layer as u32, MapMode::Read)
                    .await
                    .map_err(js)?;
                if map.bytes().unwrap()[..4] != expected {
                    return Err(js(format!(
                        "Layered RTV clear mip {mip}, layer {layer}: {:?}",
                        map.bytes()
                    )));
                }
                map.unmap().map_err(js)?;
            }
        }
        let storage = device
            .create_texture_2d_array(
                Texture2DDesc {
                    format: PixelFormat::Typed(TypedFormat::R32Uint),
                    bind: TextureBind::RENDER_TARGET | TextureBind::UNORDERED_ACCESS,
                    mip_levels: 1,
                    ..planes
                },
                4,
                None,
            )
            .map_err(js)?;
        let layered = device
            .create_render_target_view_at_layers(&storage, 0, 1..3)
            .map_err(js)?;
        let overlap = device
            .create_texture_unordered_access_view_at_layers(&storage, 0, 2..3)
            .map_err(js)?;
        let outside = device
            .create_texture_unordered_access_view_at_layers(&storage, 0, 3..4)
            .map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(0, Some(&overlap))
            .map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(1, Some(&outside))
            .map_err(js)?;
        ctx.set_render_target(Some(&layered)).map_err(js)?;
        if ctx.compute_texture_unordered_access_view(0).is_some()
            || !ctx
                .compute_texture_unordered_access_view(1)
                .is_some_and(|view| view.same_object(&outside))
        {
            return Err(js("Layered RTV did not evict only its aliased compute UAV"));
        }
        let outputs = [OutputUavSlot {
            view: Some(OutputUav::Texture(&overlap)),
            initial_count: u32::MAX,
        }];
        if ctx.set_output_merger(Some((&[Some(&layered)], None)), Some((1, &outputs)))
            != Err(Error::INVALID_ARGUMENT)
            || !ctx
                .render_target()
                .is_some_and(|view| view.same_object(&layered))
        {
            return Err(js(
                "OM accepted or partially applied aliased layered outputs",
            ));
        }
        ctx.set_compute_texture_unordered_access_view(0, Some(&overlap))
            .map_err(js)?;
        if ctx.render_target().is_some() {
            return Err(js(
                "UAV did not evict the RTV whose second slice it aliases",
            ));
        }
        Ok(())
    }
}
