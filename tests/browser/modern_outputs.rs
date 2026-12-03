#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_outputs(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BlendTargetsDesc, BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc,
                Device, InputElement, MapMode, RasterizerDesc, SamplerDesc, Texture2D,
                Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, BlendFactor, Compare, Cull, SignedRect,
                modern::{COLOR_TARGET_SLOTS, Filter, VertexFormat, Viewport},
                programmable::{Assembly, Blend, BlendOp},
            },
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(0)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 4,
            height: 4,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let mut textures = Vec::new();
        let mut views = Vec::new();
        for _ in 0..COLOR_TARGET_SLOTS {
            let texture = device.create_texture_2d(desc, None).map_err(js)?;
            let view = device.create_render_target_view(&texture).map_err(js)?;
            context
                .clear_render_target_view(renderer, &view, [0., 0., 0.25, 1.])
                .map_err(js)?;
            textures.push(texture);
            views.push(view);
        }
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
        let depth = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind::DEPTH_STENCIL,
                    format: PixelFormat::Z16,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &depth, Some(1.), None)
            .map_err(js)?;

        let vs = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let multi = device
            .create_pixel_shader(&modern_shader_bytes::wide_render_targets_pixel_shader())
            .map_err(js)?;
        let sparse = device
            .create_pixel_shader(&modern_shader_bytes::mrt_depth_pixel_shader())
            .map_err(js)?;
        let color = device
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
        let layout = device
            .create_input_layout(
                &[
                    position,
                    InputElement {
                        semantic: "COLOR",
                        offset: 16,
                        ..position
                    },
                ],
                &vs,
            )
            .map_err(js)?;
        let create_geometry = |z| {
            let positions: [[f32; 8]; 3] = [
                [-1., 1., z, 1., 0., 1., 0., 1.],
                [3., 1., z, 1., 0., 1., 0., 1.],
                [-1., -3., z, 1., 0., 1., 0., 1.],
            ];
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: size_of_val(&positions) as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Immutable,
                    },
                    Some(bytemuck::bytes_of(&positions)),
                )
                .map_err(js)
        };
        let near = create_geometry(0.125)?;
        let mid = create_geometry(0.5)?;
        let far = create_geometry(0.75)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 4.,
                height: 4.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&far), 32, 0)
            .map_err(js)?;
        context.set_pixel_shader(Some(&multi)).map_err(js)?;
        context
            .set_render_target_slots(&views.iter().map(Some).collect::<Vec<_>>(), None)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;

        let read = async |renderer: &mut Renderer, texture: &Texture2D, expected: [u8; 4]| {
            context
                .copy_texture_2d(renderer, &staging, texture)
                .map_err(js)?;
            let mapped = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let bytes = mapped.bytes().unwrap();
            if bytes.chunks_exact(4).any(|pixel| pixel != expected) {
                return Err(js(format!("MRT pixels {bytes:?}, expected {expected:?}")));
            }
            mapped.unmap().map_err(js)
        };
        for (slot, texture) in textures.iter().enumerate() {
            let red = (((slot + 1) as f32 / 8.) * 255.).round() as u8;
            read(
                renderer,
                texture,
                [red, 128, if slot == 2 { 64 } else { 0 }, 255],
            )
            .await?;
        }

        context
            .set_render_target_slots(&[None, Some(&views[1]), Some(&views[2])], Some(&depth))
            .map_err(js)?;
        context.set_pixel_shader(Some(&sparse)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .set_render_targets(Some(&views[0]), Some(&depth))
            .map_err(js)?;
        context.set_pixel_shader(Some(&color)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&mid), 32, 0)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        read(renderer, &textures[0], [32, 128, 0, 255]).await?;
        read(renderer, &textures[1], [64, 128, 0, 255]).await?;
        read(renderer, &textures[2], [128, 128, 64, 255]).await?;

        context
            .clear_depth_stencil_view(renderer, &depth, Some(1.), None)
            .map_err(js)?;
        context.set_render_targets(None, Some(&depth)).map_err(js)?;
        context.set_pixel_shader(None).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&near), 32, 0)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .set_render_targets(Some(&views[0]), Some(&depth))
            .map_err(js)?;
        context.set_pixel_shader(Some(&color)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&mid), 32, 0)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        read(renderer, &textures[0], [32, 128, 0, 255]).await?;

        let d24 = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind::DEPTH_STENCIL,
                    format: PixelFormat::Z24S8,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let d24 = device.create_depth_stencil_view(&d24, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &d24, Some(1.), Some(0))
            .map_err(js)?;
        context.set_render_targets(None, Some(&d24)).map_err(js)?;
        context.set_pixel_shader(None).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&near), 32, 0)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        let equal = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_compare: Compare::Equal,
                depth_write: false,
                ..Default::default()
            })
            .map_err(js)?;
        context
            .set_depth_stencil_state(Some(&equal), 0)
            .map_err(js)?;
        context
            .set_render_targets(Some(&views[0]), Some(&d24))
            .map_err(js)?;
        context.set_pixel_shader(Some(&color)).map_err(js)?;
        let adjacent = create_geometry(f32::from_bits(0.125f32.to_bits() + 1))?;
        context
            .set_vertex_buffer(0, Some(&adjacent), 32, 0)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &views[0], [1., 0., 0., 1.])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        read(renderer, &textures[0], [0, 255, 0, 255]).await?;
        let bias = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                depth_bias: 1,
                ..Default::default()
            })
            .map_err(js)?;
        context.set_rasterizer_state(Some(&bias)).map_err(js)?;
        context
            .clear_render_target_view(renderer, &views[0], [1., 0., 0., 1.])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        read(renderer, &textures[0], [255, 0, 0, 255]).await?;
        let mut independent = BlendTargetsDesc {
            independent: true,
            ..Default::default()
        };
        independent.targets[0].write_mask = 1;
        independent.targets[1].blend = Some(
            [Blend {
                source: BlendFactor::Zero,
                destination: BlendFactor::One,
                op: BlendOp::Add,
            }; 2],
        );
        let independent = device.create_blend_state_targets(independent).map_err(js)?;
        context
            .set_render_target_slots(&[Some(&views[0]), Some(&views[1])], None)
            .map_err(js)?;
        context
            .set_blend_state(Some(&independent), None, u32::MAX)
            .map_err(js)?;
        context.set_pixel_shader(Some(&multi)).map_err(js)?;
        for view in &views[..2] {
            context
                .clear_render_target_view(renderer, view, [0., 1., 0.25, 1.])
                .map_err(js)?;
        }
        context.draw(renderer, 3, 0).map_err(js)?;
        read(renderer, &textures[0], [32, 255, 64, 255]).await?;
        read(renderer, &textures[1], [0, 255, 64, 255]).await?;
        context.set_rasterizer_state(None).map_err(js)?;
        context.set_depth_stencil_state(None, 0).map_err(js)?;
        let viewport = Viewport {
            x: 0.,
            y: 0.,
            width: 4.,
            height: 4.,
            near: 0.,
            far: 1.,
        };
        context
            .set_viewport(Some(Viewport {
                near: 0.5,
                far: 0.75,
                ..viewport
            }))
            .map_err(js)?;
        context
            .set_render_targets(Some(&views[0]), Some(&depth))
            .map_err(js)?;
        context.set_pixel_shader(Some(&sparse)).map_err(js)?;
        context.set_blend_state(None, None, u32::MAX).map_err(js)?;
        context
            .clear_render_target_view(renderer, &views[0], [0., 0., 1., 1.])
            .map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &depth, Some(0.375), None)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        read(renderer, &textures[0], [0, 0, 255, 255]).await?;
        context
            .set_viewport(Some(Viewport {
                x: -20_000.,
                y: -20_000.,
                width: 20_002.,
                height: 20_002.,
                ..viewport
            }))
            .map_err(js)?;
        context.set_render_target(Some(&views[0])).map_err(js)?;
        context.set_pixel_shader(Some(&color)).map_err(js)?;
        context
            .clear_render_target_view(renderer, &views[0], [1., 0., 0., 1.])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &textures[0])
            .map_err(js)?;
        let mapped = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        for (index, rgba) in mapped.bytes().unwrap().chunks_exact(4).enumerate() {
            let expected = if index % 4 < 2 && index / 4 < 2 {
                [0, 255, 0, 255]
            } else {
                [255, 0, 0, 255]
            };
            if rgba != expected {
                return Err(js(format!(
                    "oversized D3D11 viewport pixel {index}: {rgba:?}"
                )));
            }
        }
        mapped.unmap().map_err(js)?;
        context.set_viewport(Some(viewport)).map_err(js)?;
        let coverage = device
            .create_blend_state_targets(BlendTargetsDesc {
                alpha_to_coverage: true,
                ..Default::default()
            })
            .map_err(js)?;
        let alpha = device
            .create_pixel_shader(&modern_shader_bytes::mrt_depth_pixel_shader_with_alpha(0.5))
            .map_err(js)?;
        let result = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let target = device.create_render_target_view(&result).map_err(js)?;
        context
            .set_render_target_slots(&[None, None, Some(&target)], None)
            .map_err(js)?;
        context
            .set_blend_state(Some(&coverage), None, u32::MAX)
            .map_err(js)?;
        context.set_pixel_shader(Some(&alpha)).map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 0.25, 1.])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .resolve_texture_2d(renderer, (&textures[2], 0, 0), (&result, 0, 0))
            .map_err(js)?;
        read(renderer, &textures[2], [64, 64, 64, 255]).await?;
        context.set_pixel_shader(Some(&multi)).map_err(js)?;
        context.set_blend_state(None, None, 0x55).map_err(js)?;
        for samples in [4, 8] {
            let mut colors = Vec::new();
            let mut targets = Vec::new();
            for _ in 0..COLOR_TARGET_SLOTS {
                let color = device
                    .create_multisampled_texture_2d(desc, samples)
                    .map_err(js)?;
                let view = device.create_render_target_view(&color).map_err(js)?;
                context
                    .clear_render_target_view(renderer, &view, [0., 0., 0.25, 1.])
                    .map_err(js)?;
                colors.push(color);
                targets.push(Some(view));
            }
            let depth = device
                .create_multisampled_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind::DEPTH_STENCIL,
                        format: PixelFormat::Z24S8,
                        ..desc
                    },
                    samples,
                )
                .map_err(js)?;
            let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
            context
                .clear_depth_stencil_view(renderer, &depth, Some(1.), Some(0))
                .map_err(js)?;
            context
                .set_render_target_slots(
                    &targets.iter().map(Option::as_ref).collect::<Vec<_>>(),
                    Some(&depth),
                )
                .map_err(js)?;
            let predicate = device.create_occlusion_predicate().map_err(js)?;
            context.begin_occlusion_predicate(&predicate).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .end_occlusion_predicate(renderer, &predicate)
                .map_err(js)?;
            if context
                .get_occlusion_predicate_data(&predicate)
                .map_err(js)?
                .is_some()
            {
                return Err(js("MRT fixture expected a pending predicate"));
            }
            let always = device
                .create_depth_stencil_state(DepthStencilDesc {
                    depth_compare: Compare::Always,
                    ..Default::default()
                })
                .map_err(js)?;
            context
                .set_depth_stencil_state(Some(&always), 0)
                .map_err(js)?;
            context.set_blend_state(None, None, 0xaa).map_err(js)?;
            context
                .set_predication(Some(&predicate), true)
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.set_predication(None, false).map_err(js)?;
            for (slot, color) in colors.iter().enumerate() {
                context
                    .resolve_texture_2d(renderer, (&textures[slot], 0, 0), (color, 0, 0))
                    .map_err(js)?;
                let red = (((slot + 1) as f32 / 8.) * 255.).round() as u8;
                read(
                    renderer,
                    &textures[slot],
                    [red.div_ceil(2), 64, if slot == 2 { 64 } else { 32 }, 255],
                )
                .await
                .map_err(|err| js(format!("{samples}x target {slot}: {err:?}")))?;
            }
            context
                .set_predication(Some(&predicate), false)
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.set_predication(None, false).map_err(js)?;
            for (slot, color) in colors.iter().enumerate() {
                context
                    .resolve_texture_2d(renderer, (&textures[slot], 0, 0), (color, 0, 0))
                    .map_err(js)?;
                let red = (((slot + 1) as f32 / 8.) * 255.).round() as u8;
                read(
                    renderer,
                    &textures[slot],
                    [red, 128, if slot == 2 { 64 } else { 0 }, 255],
                )
                .await
                .map_err(|err| js(format!("{samples}x executed target {slot}: {err:?}")))?;
            }
            context.set_depth_stencil_state(None, 0).map_err(js)?;
            context.set_blend_state(None, None, 0x55).map_err(js)?;
        }
        let derivatives = device
            .create_pixel_shader(&modern_shader_bytes::derivative_pixel_shader(
                0x50, 123, 125,
            ))
            .map_err(js)?;
        context.set_pixel_shader(Some(&derivatives)).map_err(js)?;
        context.set_blend_state(None, None, u32::MAX).map_err(js)?;
        for samples in [4, 8] {
            let texture = device
                .create_multisampled_texture_2d(desc, samples)
                .map_err(js)?;
            let target = device.create_render_target_view(&texture).map_err(js)?;
            context
                .set_render_targets(Some(&target), None)
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .resolve_texture_2d(renderer, (&textures[0], 0, 0), (&texture, 0, 0))
                .map_err(js)?;
            read(renderer, &textures[0], [255, 255, 0, 255])
                .await
                .map_err(|err| js(format!("{samples}x pixel derivatives: {err:?}")))?;
        }
        let mip0 = [255, 0, 0, 255].repeat(64);
        let mip1 = [0, 255, 0, 255].repeat(16);
        let mip2 = [0, 0, 255, 255].repeat(4);
        let sampled = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 8,
                    height: 8,
                    mip_levels: 3,
                    bind: TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                Some(&[
                    TextureData {
                        bytes: &mip0,
                        row_pitch: 32,
                    },
                    TextureData {
                        bytes: &mip1,
                        row_pitch: 16,
                    },
                    TextureData {
                        bytes: &mip2,
                        row_pitch: 8,
                    },
                ]),
            )
            .map_err(js)?;
        let sampled = device
            .create_shader_resource_view(&sampled, 0, 3)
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
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&sampled))
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
            .map_err(js)?;
        let shaders = [false, true].map(|bias| {
            device
                .create_pixel_shader(&modern_shader_bytes::varying_mip_pixel_shader(bias))
                .map_err(js)
        });
        let [implicit, biased] = shaders;
        for samples in [4, 8] {
            let texture = device
                .create_multisampled_texture_2d(desc, samples)
                .map_err(js)?;
            let target = device.create_render_target_view(&texture).map_err(js)?;
            context
                .set_render_targets(Some(&target), None)
                .map_err(js)?;
            for (shader, expected) in [(&implicit, [0, 255, 0, 255]), (&biased, [0, 0, 255, 255])] {
                context
                    .set_pixel_shader(Some(shader.as_ref().map_err(Clone::clone)?))
                    .map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                context
                    .resolve_texture_2d(renderer, (&textures[0], 0, 0), (&texture, 0, 0))
                    .map_err(js)?;
                read(renderer, &textures[0], expected)
                    .await
                    .map_err(|err| js(format!("{samples}x mip selection: {err:?}")))?;
            }
        }
        context
            .set_shader_resource(ShaderStage::Pixel, 4, None)
            .map_err(js)?;
        context
            .set_sampler(ShaderStage::Pixel, 2, None)
            .map_err(js)?;
        for (bytecode, row) in [
            (
                modern_shader_bytes::switch_derivative_pixel_shader(),
                [
                    [32, 0, 32, 255],
                    [64, 0, 32, 255],
                    [191, 0, 0, 255],
                    [191, 0, 0, 255],
                ],
            ),
            (
                modern_shader_bytes::early_return_pixel_shader(),
                [
                    [64, 0, 255, 255],
                    [64, 0, 255, 255],
                    [191, 0, 255, 255],
                    [191, 0, 255, 255],
                ],
            ),
        ] {
            let branching = device.create_pixel_shader(&bytecode).map_err(js)?;
            context.set_pixel_shader(Some(&branching)).map_err(js)?;
            for samples in [4, 8] {
                let texture = device
                    .create_multisampled_texture_2d(desc, samples)
                    .map_err(js)?;
                let target = device.create_render_target_view(&texture).map_err(js)?;
                context
                    .set_render_targets(Some(&target), None)
                    .map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                context
                    .resolve_texture_2d(renderer, (&textures[0], 0, 0), (&texture, 0, 0))
                    .map_err(js)?;
                context
                    .copy_texture_2d(renderer, &staging, &textures[0])
                    .map_err(js)?;
                let mapping = context
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                for (index, actual) in mapping.bytes().unwrap().chunks_exact(4).enumerate() {
                    if actual != row[index % 4] {
                        return Err(js(format!(
                            "{samples}x control flow output at pixel {index}: {actual:?}"
                        )));
                    }
                }
                mapping.unmap().map_err(js)?;
            }
        }
        context.set_pixel_shader(Some(&multi)).map_err(js)?;
        let large = Texture2DDesc {
            width: 1025,
            height: 513,
            ..desc
        };
        let colors = (0..COLOR_TARGET_SLOTS)
            .map(|_| device.create_multisampled_texture_2d(large, 8).map_err(js))
            .collect::<Result<Vec<_>, _>>()?;
        let targets = colors
            .iter()
            .map(|texture| device.create_render_target_view(texture).map_err(js))
            .collect::<Result<Vec<_>, _>>()?;
        for target in &targets {
            context
                .clear_render_target_view(renderer, target, [0., 0., 0.25, 1.])
                .map_err(js)?;
        }
        let state = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                scissor_enable: true,
                ..Default::default()
            })
            .map_err(js)?;
        context.set_rasterizer_state(Some(&state)).map_err(js)?;
        context
            .set_scissor_rect(Some(SignedRect::new(512, 1, 513, 513)))
            .map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                width: 1025.,
                height: 513.,
                ..viewport
            }))
            .map_err(js)?;
        context.set_blend_state(None, None, u32::MAX).map_err(js)?;
        context
            .set_render_target_slots(&targets.iter().map(Some).collect::<Vec<_>>(), None)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        let resolved = device.create_texture_2d(large, None).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..large
                },
                None,
            )
            .map_err(js)?;
        for (slot, expected) in [(0, [32, 128, 0, 255]), (7, [255, 128, 0, 255])] {
            context
                .resolve_texture_2d(renderer, (&resolved, 0, 0), (&colors[slot], 0, 0))
                .map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let stride = read.row_pitch() as usize;
            for (x, y, color) in [
                (512, 0, [0, 0, 64, 255]),
                (511, 512, [0, 0, 64, 255]),
                (512, 1, expected),
                (512, 511, expected),
                (512, 512, expected),
            ] {
                let start = y * stride + x * 4;
                if read.bytes().unwrap()[start..start + 4] != color {
                    return Err(js(format!(
                        "8x staged rows target {slot} differs at ({x},{y})"
                    )));
                }
            }
            read.unmap().map_err(js)?;
        }

        context.set_render_targets(None, None).map_err(js)?;
        drop((targets, colors, staging, resolved));
        let large = Texture2DDesc {
            width: 2049,
            height: 2048,
            ..large
        };
        let texture = device
            .create_multisampled_texture_2d(large, 8)
            .map_err(js)?;
        let target = device.create_render_target_view(&texture).map_err(js)?;
        let depth = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z32FloatS8,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..large
                },
                8,
            )
            .map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 0.25, 1.])
            .map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &depth, Some(1.), Some(0))
            .map_err(js)?;
        context
            .set_render_targets(Some(&target), Some(&depth))
            .map_err(js)?;
        context
            .set_scissor_rect(Some(SignedRect::new(2048, 1022, 2049, 2048)))
            .map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                width: 2049.,
                height: 2048.,
                ..viewport
            }))
            .map_err(js)?;
        let predicate = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&predicate).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&near), 32, 0)
            .map_err(js)?;
        context.set_blend_state(None, None, 0x55).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &predicate)
            .map_err(js)?;
        context
            .set_predication(Some(&predicate), false)
            .map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&far), 32, 0)
            .map_err(js)?;
        context.set_pixel_shader(Some(&color)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.set_predication(None, false).map_err(js)?;
        let resolved = device.create_texture_2d(large, None).map_err(js)?;
        context
            .resolve_texture_2d(renderer, (&resolved, 0, 0), (&texture, 0, 0))
            .map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..large
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &resolved)
            .map_err(js)?;
        let read = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let stride = read.row_pitch() as usize;
        for (x, y, expected) in [(2048, 1021, [0, 0, 64, 255]), (2047, 2047, [0, 0, 64, 255])]
            .into_iter()
            .chain([1022, 1023, 2045, 2046, 2047].map(|y| (2048, y, [16, 64, 32, 255])))
        {
            let start = y * stride + x * 4;
            let actual = &read.bytes().unwrap()[start..start + 4];
            if actual != expected {
                return Err(js(format!(
                    "8x independent color/depth slabs at ({x},{y}): {actual:?}"
                )));
            }
        }
        read.unmap().map_err(js)?;
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_centroid_helper_lanes(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{SamplePattern, VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(135)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 8,
            height: 8,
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
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::centroid_derivative_pixel_shader())
            .map_err(js)?;
        let layout = device
            .create_input_layout(
                &[
                    InputElement {
                        semantic: "POSITION",
                        semantic_index: 0,
                        slot: 0,
                        offset: 0,
                        per_instance: false,
                        format: VertexFormat::Float3,
                    },
                    InputElement {
                        semantic: "COLOR",
                        semantic_index: 0,
                        slot: 0,
                        offset: 12,
                        per_instance: false,
                        format: VertexFormat::Float4,
                    },
                ],
                &vertex,
            )
            .map_err(js)?;
        // In screen space this triangle covers sample 0 of pixel (0,0), but none in (1,0).
        // COLOR.x increases by half per screen-space pixel, including under extrapolation.
        let vertices: [[f32; 7]; 3] = [
            [-1., 1., 0.5, 0., 0., 0., 1.],
            [-0.75, 1., 0.5, 0.5, 0., 0., 1.],
            [-1., -1., 0.5, 0., 0., 0., 1.],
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
        context
            .set_vertex_buffer(0, Some(&buffer), 28, 0)
            .map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 8.,
                height: 8.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_blend_state(None, None, 1).map_err(js)?;
        for pattern in [SamplePattern::Standard, SamplePattern::Center] {
            let ms = device
                .create_multisampled_texture_2d_with_pattern(desc, 8, 1, pattern)
                .map_err(js)?;
            let target = device.create_render_target_view(&ms).map_err(js)?;
            context.set_render_target(Some(&target)).map_err(js)?;
            context
                .clear_render_target_view(renderer, &target, [0.; 4])
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .resolve_texture_2d(renderer, (&resolved, 0, 0), (&ms, 0, 0))
                .map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let result = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = &result.bytes().unwrap()[..8];
            let expected = [16, 0, 0, 32, 0, 0, 0, 0];
            if actual != expected {
                return Err(js(format!(
                    "{pattern:?} centroid derivative beside uncovered helper: {actual:?}, expected {expected:?}"
                )));
            }
            result.unmap().map_err(js)?;
        }
        let position = device.create_pixel_shader(&modern_shader_bytes::centroid_position_pixel_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&position)).map_err(js)?;
        for (samples, expected) in [(4, [24, 0, 0, 64]), (8, [18, 0, 0, 32])] {
            let ms = device.create_multisampled_texture_2d(desc, samples).map_err(js)?;
            let target = device.create_render_target_view(&ms).map_err(js)?;
            context.set_render_target(Some(&target)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0.; 4]).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.resolve_texture_2d(renderer, (&resolved, 0, 0), (&ms, 0, 0)).map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &resolved).map_err(js)?;
            let result = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let actual = &result.bytes().unwrap()[..4];
            if actual != expected {
                return Err(js(format!("{samples}x centroid SV_Position: {actual:?}, expected {expected:?}")));
            }
            result.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_buffer_targets(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode, RasterizerDesc, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, SignedRect, TypedFormat as F, modern::{VertexFormat, Viewport}, programmable::Assembly},
            shaders::dxbc::ResourceStage,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(0)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vs = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader()).map_err(js)?;
        let position = InputElement {
            semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4, slot: 0, offset: 0, per_instance: false,
        };
        let layout = device.create_input_layout(&[position], &vs).map_err(js)?;
        let triangle = [[-1.0f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vb = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&triangle))).map_err(js)?;
        let raster = device.create_rasterizer_state(RasterizerDesc {
            cull: Cull::None, scissor_enable: true, ..RasterizerDesc::default()
        }).map_err(js)?;
        ctx.set_rasterizer_state(Some(&raster)).map_err(js)?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vb), 16, 0).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 3., height: 1., near: 0., far: 1. })).map_err(js)?;
        ctx.set_scissor_rect(Some(SignedRect { left: 1, top: 0, right: 2, bottom: 1 })).map_err(js)?;

        let color = modern_shader_bytes::color_target_pixel_shader([0.5, 0.25, 1., 0.75]);
        let indexed = modern_shader_bytes::integer_target_pixel_shader(false, [173, 0, 0, 0]);
        let snorm = modern_shader_bytes::color_target_pixel_shader([-0.5, 0., 0., 1.]);
        let counted = ringdx::graphics::Renderer::supports_counted_occlusion(renderer)
            .then(|| device.create_occlusion_query()).transpose().map_err(js)?;
        let mut formats = vec![
            (F::R8Uint, &indexed, &[173][..]),
            (F::R16Snorm, &snorm, &[0, 192][..]),
            (F::Rgba8Unorm, &color, &[128, 64, 255, 191][..]),
            (F::Bgra8Unorm, &color, &[255, 64, 128, 191][..]),
            (F::Bgrx8Unorm, &color, &[255, 64, 128, 165][..]),
        ];
        let zero = [0u8; 16];
        let float = modern_shader_bytes::color_target_pixel_shader([0.; 4]);
        let uint = modern_shader_bytes::integer_target_pixel_shader(false, [0; 4]);
        let sint = modern_shader_bytes::integer_target_pixel_shader(true, [0; 4]);
        for (code, variants) in [
            (&float, &[
                F::Rgba32Float, F::Rgba16Float, F::Rgba16Unorm, F::Rgba16Snorm,
                F::Rg32Float, F::Rgb10A2Unorm, F::Rg11B10Float, F::Rgba8Snorm,
                F::Rg16Float, F::Rg16Unorm, F::Rg16Snorm, F::R32Float, F::Rg8Unorm,
                F::Rg8Snorm, F::R16Float, F::R16Unorm, F::R8Unorm, F::R8Snorm,
            ][..]),
            (&uint, &[
                F::Rgba32Uint, F::Rgba16Uint, F::Rg32Uint, F::Rgb10A2Uint, F::Rgba8Uint,
                F::Rg16Uint, F::R32Uint, F::Rg8Uint, F::R16Uint,
            ][..]),
            (&sint, &[
                F::Rgba32Sint, F::Rgba16Sint, F::Rg32Sint, F::Rgba8Sint, F::Rg16Sint,
                F::R32Sint, F::Rg8Sint, F::R16Sint, F::R8Sint,
            ][..]),
        ] {
            formats.extend(variants.iter().map(|&format| (format, code, &zero[..format.bytes_per_pixel() as usize])));
        }
        assert_eq!(formats.len(), 41);
        for (format, code, expected) in formats {
            let bytes = format.bytes_per_pixel() as usize;
            let desc = BufferDesc {
                byte_width: (7 * bytes) as u32,
                bind: BufferBind::RENDER_TARGET | BufferBind::SHADER_RESOURCE | BufferBind::VERTEX
                    | if format == F::Rgba8Unorm { BufferBind::UNORDERED_ACCESS } else { BufferBind(0) },
                usage: BufferUsage::Default,
            };
            let mut initial = vec![0x75; desc.byte_width as usize];
            if format == F::Bgrx8Unorm {
                for texel in initial.chunks_exact_mut(4) {
                    texel[3] = 165;
                }
            }
            let buffer = device.create_buffer(desc, Some(&initial)).map_err(js)?;
            let target = device.create_buffer_render_target_view(&buffer, format, 1..4)
                .map_err(|error| js(format!("Buffer RTV create {format:?}: {error:?}")))?;
            let read = device.create_typed_buffer_shader_resource_view(&buffer, format, 0..1).map_err(js)?;
            let stage = device.create_buffer(BufferDesc {
                bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
            }, None).map_err(js)?;
            let overlap = device.create_buffer_render_target_view(&buffer, format, 3..6).map_err(js)?;
            let second = device.create_buffer_render_target_view(&buffer, format, 4..7).map_err(js)?;
            ctx.set_stage_buffer_resource(ResourceStage::Pixel, 4, Some(&read)).map_err(js)?;
            if ctx.set_render_target_slots(&[Some(&target), Some(&overlap)], None).is_ok() {
                return Err(js("Overlapping ranges bound as two buffer render targets"));
            }
            ctx.set_render_target_slots(&[Some(&target), Some(&second)], None).map_err(js)?;
            if ctx.stage_buffer_resource(ResourceStage::Pixel, 4).is_some() {
                return Err(js("Buffer RTV did not clear the SRV alias"));
            }
            if format == F::Rgba8Unorm {
                let depth = device.create_texture_2d(Texture2DDesc {
                    width: 3, height: 1, mip_levels: 1, format: PixelFormat::Z16,
                    bind: TextureBind::DEPTH_STENCIL, usage: TextureUsage::Default,
                }, None).map_err(js)?;
                let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
                if ctx.set_render_target_slots(&[Some(&target)], Some(&depth)).is_ok() {
                    return Err(js("Buffer RTV bound alongside a depth attachment"));
                }
                ctx.set_vertex_buffer(1, Some(&buffer), 4, 0).map_err(js)?;
                if ctx.vertex_buffer(1).is_some() {
                    return Err(js("Buffer RTV remained bound as a vertex input"));
                }
                let uav = device.create_typed_buffer_unordered_access_view(&buffer, format, 4..7).map_err(js)?;
                ctx.set_compute_unordered_access_view(0, Some(&uav)).map_err(js)?;
                if ctx.render_target().is_some() {
                    return Err(js("Buffer RTV was retained against a new UAV alias"));
                }
                ctx.set_render_target_slots(&[Some(&target), Some(&second)], None).map_err(js)?;
                if ctx.compute_unordered_access_view(0).is_some() {
                    return Err(js("Buffer UAV was retained against a new RTV alias"));
                }
                ctx.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                let multi = device.create_pixel_shader(&modern_shader_bytes::wide_render_targets_pixel_shader()).map_err(js)?;
                ctx.set_pixel_shader(Some(&multi)).map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.copy_buffer_with_renderer(renderer, &stage, &buffer).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, &stage, MapMode::Read).await.map_err(js)?;
                let mut expected = initial.clone();
                expected[4..16].copy_from_slice(&[0, 0, 255, 255].repeat(3));
                expected[8..12].copy_from_slice(&[32, 128, 0, 255]);
                expected[20..24].copy_from_slice(&[64, 128, 0, 255]);
                if map.bytes().unwrap() != expected {
                    return Err(js(format!("Two disjoint Buffer RTV writes and clear had wrong order: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            ctx.set_render_target(Some(&target)).map_err(js)?;
            let shader = device.create_pixel_shader(code).map_err(js)?;
            ctx.set_pixel_shader(Some(&shader)).map_err(js)?;
            for query in [None, counted.as_ref()] {
                ctx.update_buffer(&buffer, &initial).map_err(js)?;
                if let Some(query) = query {
                    ctx.begin_occlusion_query(query).map_err(js)?;
                }
                ctx.draw(renderer, 3, 0).map_err(|error| js(format!("Buffer RTV draw {format:?}: {error:?}")))?;
                if let Some(query) = query {
                    ctx.end_occlusion_query(renderer, query).map_err(js)?;
                }
                ctx.copy_buffer_with_renderer(renderer, &stage, &buffer).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, &stage, MapMode::Read).await.map_err(js)?;
                let mut wanted = initial.clone();
                wanted[2 * bytes..3 * bytes].copy_from_slice(expected);
                if map.bytes().unwrap() != wanted {
                    return Err(js(format!("Buffer RTV {format:?} counted={}: expected {wanted:?}, got {:?}", query.is_some(), map.bytes())));
                }
                map.unmap().map_err(js)?;
                if let Some(query) = query
                    && observe_query(renderer, || ctx.get_occlusion_query_data(query)).await? != Some(1)
                {
                    return Err(js("Buffer RTV draw did not count its passing sample"));
                }
            }
            if format == F::Bgrx8Unorm {
                let predicate = device.create_occlusion_predicate().map_err(js)?;
                ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
                if ctx.get_occlusion_predicate_data(&predicate).map_err(js)?.is_some() {
                    return Err(js("Buffer RTV predicate must remain pending until queued work executes"));
                }
                ctx.update_buffer(&buffer, &initial).map_err(js)?;
                ctx.set_predication(Some(&predicate), true).map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.set_predication(None, true).map_err(js)?;
                ctx.copy_buffer_with_renderer(renderer, &stage, &buffer).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, &stage, MapMode::Read).await.map_err(js)?;
                if map.bytes().unwrap() != initial {
                    return Err(js(format!("GPU-predicated Buffer RTV changed original bytes: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
        }
        let desc = BufferDesc {
            byte_width: 25 * 16,
            bind: BufferBind::RENDER_TARGET,
            usage: BufferUsage::Default,
        };
        let guard = [0.75f32; 4].map(f32::to_bits);
        let initial = [guard; 25];
        let wide = device.create_buffer(desc, Some(bytemuck::bytes_of(&initial))).map_err(js)?;
        let stage = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let slots: Vec<_> = (0..8).map(|slot| {
            device.create_buffer_render_target_view(&wide, F::Rgba32Float, 1 + slot * 3..4 + slot * 3)
        }).collect::<Result<_, _>>().map_err(js)?;
        ctx.set_render_target_slots(&std::array::from_fn::<_, 8, _>(|slot| Some(&slots[slot])), None).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::wide_render_targets_pixel_shader()).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let statistics = device.create_pipeline_statistics_query().ok();
        for stats in [None, statistics.as_ref()] {
            ctx.update_buffer(&wide, bytemuck::bytes_of(&initial)).map_err(js)?;
            if let (Some(stats), Some(count)) = (stats, counted.as_ref()) {
                ctx.begin_pipeline_statistics(stats).map_err(js)?;
                ctx.begin_occlusion_query(count).map_err(js)?;
            }
            ctx.draw(renderer, 3, 0).map_err(|error| js(format!("128-byte MRT draw statistics={}: {error:?}", stats.is_some())))?;
            if let (Some(stats), Some(count)) = (stats, counted.as_ref()) {
                ctx.end_occlusion_query(renderer, count).map_err(js)?;
                ctx.end_pipeline_statistics(renderer, stats).map_err(js)?;
            }
            ctx.copy_buffer_with_renderer(renderer, &stage, &wide).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &stage, MapMode::Read).await.map_err(js)?;
            let mut expected = initial;
            for slot in 0..8 {
                let dst = &mut expected[2 + slot * 3];
                dst[..2].copy_from_slice(&[((slot + 1) as f32 / 8.0).to_bits(), 0.5f32.to_bits()]);
                if slot != 2 { dst[2..].copy_from_slice(&[0, 1.0f32.to_bits()]); }
            }
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("128-byte MRT writes with statistics={}: {:?}", stats.is_some(), map.bytes())));
            }
            map.unmap().map_err(js)?;
            if let (Some(stats), Some(count)) = (stats, counted.as_ref()) {
                let expected = ringdx::direct3d11::PipelineStatistics {
                    ia_vertices: 3, ia_primitives: 1, vs_invocations: 3,
                    clipping_invocations: 1, clipping_primitives: 2, ps_invocations: 1,
                    ..Default::default()
                };
                let measured = observe_query(renderer, || ctx.get_pipeline_statistics(stats)).await?;
                let covered = observe_query(renderer, || ctx.get_occlusion_query_data(count)).await?;
                if measured != Some(expected) || covered != Some(1) {
                    return Err(js(format!("MRT query counts: {measured:?}, covered={covered:?}")));
                }
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_buffer_render_targets(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                RasterizerDesc,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, SignedRect, TypedFormat,
                modern::Viewport,
                programmable::{Assembly, IndexWidth},
            },
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(0)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0))
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([
                1., 0., 1., 1.,
            ]))
            .map_err(js)?;
        let geometry = device
            .create_geometry_shader(&modern_shader_bytes::tessellated_triangle_geometry_shader())
            .map_err(js)?;
        let (hull, domain) = modern_shader_bytes::varying_triangle_tessellation_shaders();
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let raster = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                scissor_enable: true,
                ..RasterizerDesc::default()
            })
            .map_err(js)?;
        ctx.set_rasterizer_state(Some(&raster)).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 8.,
            height: 1.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        ctx.set_scissor_rect(Some(SignedRect {
            left: 3,
            top: 0,
            right: 4,
            bottom: 1,
        }))
        .map_err(js)?;
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&[0u16, 1, 2, 0])),
            )
            .map_err(js)?;

        let desc = BufferDesc {
            byte_width: 64,
            bind: BufferBind::RENDER_TARGET | BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let initial = [0x75757575u32; 16];
        let backing = device
            .create_storage_buffer(desc, BufferLayout::Raw, Some(bytemuck::bytes_of(&initial)))
            .map_err(js)?;
        let target = device
            .create_buffer_render_target_view(&backing, TypedFormat::Rgba8Unorm, 4..12)
            .map_err(js)?;
        let paint_view = device
            .create_buffer_unordered_access_view(&backing, 4..5)
            .map_err(js)?;
        let initial_packet = [0u32, 1, 0, 0, 0];
        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 20,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&initial_packet)),
            )
            .map_err(js)?;
        let count_view = device
            .create_buffer_unordered_access_view(&packet, 0..1)
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let map_calls = || {
            maps.call0(&JsValue::UNDEFINED)
                .map(|count| count.as_f64().unwrap())
        };
        let painted = 0x2f2f2f2f;
        let paint = device
            .create_compute_shader(&modern_shader_bytes::compute_store_raw_word(painted))
            .map_err(js)?;
        let produce = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3))
            .map_err(js)?;
        let empty = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(0))
            .map_err(js)?;

        for (tessellated, geometry_enabled) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            ctx.set_hull_shader(tessellated.then_some(&hull))
                .map_err(js)?;
            ctx.set_domain_shader(tessellated.then_some(&domain))
                .map_err(js)?;
            ctx.set_geometry_shader(geometry_enabled.then_some(&geometry))
                .map_err(js)?;
            if tessellated {
                ctx.set_patch_topology(Some(3)).map_err(js)?;
            } else {
                ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
            }
            for indexed in [false, true] {
                ctx.set_index_buffer(indexed.then_some(&indices), IndexWidth::U16, 0)
                    .map_err(js)?;
                ctx.update_buffer(&backing, bytemuck::bytes_of(&initial))
                    .map_err(js)?;
                for (shader, count) in [(&empty, 0), (&produce, 3)] {
                    let label = format!(
                        "Buffer RTV tessellated={tessellated}, geometry={geometry_enabled}, indexed={indexed}, count={count}"
                    );
                    ctx.set_render_target(Some(&target)).map_err(js)?;
                    ctx.set_compute_shader(Some(&paint)).map_err(js)?;
                    ctx.set_compute_unordered_access_view(0, Some(&paint_view))
                        .map_err(js)?;
                    if ctx.render_target().is_some() {
                        return Err(js(format!(
                            "{label}: compute UAV retained the aliasing Buffer RTV"
                        )));
                    }
                    ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                    ctx.update_buffer(&packet, bytemuck::bytes_of(&initial_packet))
                        .map_err(js)?;
                    ctx.set_compute_shader(Some(shader)).map_err(js)?;
                    ctx.set_compute_unordered_access_view(0, Some(&count_view))
                        .map_err(js)?;
                    ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                    ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
                    ctx.set_render_target(Some(&target)).map_err(js)?;

                    let reads = renderer.statistics().readbacks;
                    let requested = map_calls()?;
                    let draw = if indexed {
                        ctx.draw_indexed_instanced_indirect_with_readback(renderer, &packet, 0)
                            .await
                    } else {
                        ctx.draw_instanced_indirect_with_readback(renderer, &packet, 0)
                            .await
                    };
                    draw.map_err(|error| js(format!("{label}: {error:?}")))?;
                    renderer.wait().await.map_err(js)?;
                    if renderer.statistics().readbacks != reads || map_calls()? != requested {
                        return Err(js(format!("{label}: mapped GPU draw data")));
                    }

                    ctx.copy_buffer_with_renderer(renderer, &staging, &backing)
                        .map_err(js)?;
                    let observed = ctx
                        .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                        .await
                        .map_err(js)?;
                    let mut expected = initial;
                    expected[4] = painted;
                    if count != 0 {
                        expected[7] = u32::from_le_bytes([255, 0, 255, 255]);
                    }
                    if observed.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                        return Err(js(format!(
                            "{label}: unexpected rendered color, UAV color, or guard bytes {:?}",
                            observed.bytes()
                        )));
                    }
                    observed.unmap().map_err(js)?;
                    if renderer.statistics().readbacks != reads + 1
                        || map_calls()? != requested + 1.
                    {
                        return Err(js(format!(
                            "{label}: explicit observation did not map exactly once"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}
