#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_depth_views(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, Device,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Compare, Cull, StencilOp, StencilState, TypedFormat,
                modern::{TextureAspect, VertexFormat, Viewport},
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
                        ctx.set_pixel_shader(Some(&draw_shader)).map_err(fail)?;
                        ctx.draw(renderer, 3, 0).map_err(fail)?;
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
                        let exact: f32 = if changed { 0.5 } else { 0.75 };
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

                        if let Some(stencil_plane) = &stencil_plane {
                            let count = if changed { 17 } else { 5 };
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
        Ok(())
    }
}
