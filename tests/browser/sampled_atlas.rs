#[wasm_bindgen]
impl Probe {
    pub async fn verify_sampled_texture_atlas(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, SamplerDesc, Texture2DDesc, Texture3DDesc,
                TextureBind, TextureData, TextureUsage, VolumeData,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, CompressedFormat, Cull, TypedFormat as F,
                modern::{Filter, VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(283)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vs = device
            .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
            .map_err(js)?;
        let ps = device
            .create_pixel_shader(&modern_shader_bytes::wide_sampled_atlas_shader())
            .map_err(js)?;
        let layout = device
            .create_input_layout(
                &[InputElement {
                    semantic: "POSITION",
                    semantic_index: 0,
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 0,
                    per_instance: false,
                }],
                &vs,
            )
            .map_err(js)?;
        let triangle = [
            [-1.0f32, 1., 0.5, 1.],
            [3., 1., 0.5, 1.],
            [-1., -3., 0.5, 1.],
        ];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&triangle)),
            )
            .map_err(js)?;
        let target_desc = Texture2DDesc {
            width: 1,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Typed(F::Rgba32Float),
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let target = device.create_texture_2d(target_desc, None).map_err(js)?;
        let rtv = device.create_render_target_view(&target).map_err(js)?;
        let read = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..target_desc
                },
                None,
            )
            .map_err(js)?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vertices), 16, 0)
            .map_err(js)?;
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
        ctx.set_render_target(Some(&rtv)).map_err(js)?;
        let sampler = device
            .create_sampler_state(SamplerDesc {
                min: Filter::Linear,
                mag: Filter::Linear,
                mip: Filter::Point,
                u: AddressMode::Clamp,
                v: AddressMode::Clamp,
                w: AddressMode::Clamp,
                lod_min: 0.0,
                lod_max: f32::MAX,
            })
            .map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 0, Some(&sampler))
            .map_err(js)?;
        let mut expected = 0;
        let mut last = None;
        let mut mutated = None;
        let mut alias = None;
        for slot in 0..128 {
            let weight = slot + 1;
            let desc = Texture2DDesc {
                usage: TextureUsage::Immutable,
                bind: TextureBind::SHADER_RESOURCE,
                ..target_desc
            };
            let (view, value) = match slot % 4 {
                0 => {
                    let a = half::f16::from_f32(weight as f32).to_bits();
                    let b = half::f16::from_f32((weight + 2) as f32).to_bits();
                    let texels = [a, 0, 0, 0, b, 0, 0, 0];
                    let texture = device
                        .create_texture_2d(
                            Texture2DDesc {
                                width: 2,
                                format: PixelFormat::Typed(F::Rgba16Float),
                                ..desc
                            },
                            Some(&[TextureData {
                                bytes: bytemuck::bytes_of(&texels),
                                row_pitch: 16,
                            }]),
                        )
                        .map_err(js)?;
                    (
                        device
                            .create_shader_resource_view(&texture, 0, 1)
                            .map_err(js)?,
                        weight + 1,
                    )
                }
                1 => {
                    let texture = device
                        .create_texture_2d_array(
                            Texture2DDesc {
                                format: PixelFormat::Typed(F::R8Uint),
                                ..desc
                            },
                            2,
                            Some(&[
                                TextureData {
                                    bytes: &[211],
                                    row_pitch: 1,
                                },
                                TextureData {
                                    bytes: &[weight as u8],
                                    row_pitch: 1,
                                },
                            ]),
                        )
                        .map_err(js)?;
                    (
                        device
                            .create_shader_resource_view(&texture, 0, 1)
                            .map_err(js)?,
                        weight,
                    )
                }
                2 => {
                    let mut volume = [212; 9];
                    volume[8] = -weight;
                    let texture = device
                        .create_texture_3d(
                            Texture3DDesc {
                                width: 1,
                                height: 1,
                                depth: 9,
                                mip_levels: 1,
                                format: PixelFormat::Typed(F::R32Sint),
                                bind: TextureBind::SHADER_RESOURCE,
                                usage: TextureUsage::Immutable,
                            },
                            Some(&[VolumeData {
                                bytes: bytemuck::bytes_of(&volume),
                                row_pitch: 4,
                                slice_pitch: 4,
                            }]),
                        )
                        .map_err(js)?;
                    (
                        device
                            .create_volume_shader_resource_view(&texture, 0, 1)
                            .map_err(js)?,
                        -weight,
                    )
                }
                _ if slot == 3 => {
                    let pixels = [weight as f32; 17];
                    let texture = device
                        .create_texture_2d(
                            Texture2DDesc {
                                height: 17,
                                format: PixelFormat::Typed(F::R32Float),
                                ..desc
                            },
                            Some(&[TextureData {
                                bytes: bytemuck::bytes_of(&pixels),
                                row_pitch: 4,
                            }]),
                        )
                        .map_err(js)?;
                    (
                        device
                            .create_shader_resource_view(&texture, 0, 1)
                            .map_err(js)?,
                        weight,
                    )
                }
                _ => {
                    let mip = weight as f32;
                    let texture = device
                        .create_texture_2d(
                            Texture2DDesc {
                                width: 2,
                                height: 2,
                                mip_levels: 2,
                                format: PixelFormat::Typed(F::R32Float),
                                bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                                usage: TextureUsage::Default,
                            },
                            Some(&[
                                TextureData {
                                    bytes: bytemuck::bytes_of(&[214.0f32; 4]),
                                    row_pitch: 8,
                                },
                                TextureData {
                                    bytes: bytemuck::bytes_of(&mip),
                                    row_pitch: 4,
                                },
                            ]),
                        )
                        .map_err(js)?;
                    if slot == 7 {
                        mutated = Some(
                            device
                                .create_render_target_view_at_mip(&texture, 1)
                                .map_err(js)?,
                        );
                    }
                    (
                        device
                            .create_shader_resource_view(&texture, 0, 2)
                            .map_err(js)?,
                        weight,
                    )
                }
            };
            if slot == 7 {
                alias = Some(view.clone());
            }
            if slot == 127 {
                last = Some((view, value * weight));
            } else {
                ctx.set_shader_resource(ShaderStage::Pixel, slot as u32, Some(&view))
                    .map_err(js)?;
                expected += value * weight;
            }
        }
        let (last, last_term) = last.unwrap();
        let check = async |renderer: &mut Renderer, expected: i32, counted: bool| {
            let query = counted
                .then(|| device.create_occlusion_query())
                .transpose()
                .map_err(js)?;
            if let Some(query) = &query {
                ctx.begin_occlusion_query(query).map_err(js)?;
            }
            ctx.draw(renderer, 3, 0)
                .map_err(|error| js(format!("128-slot sampled draw: {error:?}")))?;
            if let Some(query) = &query {
                ctx.end_occlusion_query(renderer, query).map_err(js)?;
            }
            ctx.copy_texture_2d(renderer, &read, &target).map_err(js)?;
            let map = ctx
                .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let rgba = [expected as f32, 0., 0., 1.];
            if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&rgba) {
                return Err(js(format!(
                    "128-slot sampled output (occlusion query {counted}): {:?}, expected {rgba:?}",
                    map.bytes()
                )));
            }
            map.unmap().map_err(js)?;
            if let Some(query) = &query {
                let covered =
                    observe_query(renderer, || ctx.get_occlusion_query_data(query)).await?;
                if covered != Some(1) {
                    return Err(js(format!(
                        "128-slot sampled query: {covered:?}, expected 1"
                    )));
                }
            }
            Ok(())
        };
        check(renderer, expected, false).await?;
        ctx.set_shader_resource(ShaderStage::Pixel, 127, Some(&last))
            .map_err(js)?;
        check(renderer, expected + last_term, false).await?;
        check(renderer, expected + last_term, true).await?;

        let combined = device
            .create_pixel_shader(&modern_shader_bytes::wide_sampled_atlas_atomic_shader())
            .map_err(js)?;
        let atomic_desc = Texture2DDesc {
            format: PixelFormat::Typed(F::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            ..target_desc
        };
        let atomic = device.create_texture_2d(atomic_desc, None).map_err(js)?;
        let atomic_view = device
            .create_texture_unordered_access_view(&atomic, 0)
            .map_err(js)?;
        let atomic_read = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..atomic_desc
                },
                None,
            )
            .map_err(js)?;
        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let count = device
            .create_buffer_unordered_access_view(&packet, 0..1)
            .map_err(js)?;
        let producer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&producer)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&count))
            .map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        ctx.set_pixel_shader(Some(&combined)).map_err(js)?;
        ctx.set_output_merger(
            Some((&[Some(&rtv)], None)),
            Some((
                1,
                &[OutputUavSlot {
                    view: Some(OutputUav::Texture(&atomic_view)),
                    initial_count: u32::MAX,
                }],
            )),
        )
        .map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [0., 0., 0., 1.])
            .map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        ctx.begin_occlusion_query(&query).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(js)?;
        ctx.end_occlusion_query(renderer, &query).map_err(js)?;
        ctx.copy_texture_2d(renderer, &read, &target).map_err(js)?;
        ctx.copy_texture_2d(renderer, &atomic_read, &atomic)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js(
                "Combined sampled-atlas/atomic draw mapped its arguments",
            ));
        }
        let color = ctx
            .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let rgba = [(expected + last_term) as f32, 0., 0., 1.];
        if &color.bytes().unwrap()[..16] != bytemuck::bytes_of(&rgba) {
            return Err(js(format!(
                "Combined sampled-atlas output: {:?}, expected {rgba:?}",
                color.bytes()
            )));
        }
        color.unmap().map_err(js)?;
        let counter = ctx
            .map_texture_2d(renderer, &atomic_read, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if &counter.bytes().unwrap()[..4] != bytemuck::bytes_of(&3u32) {
            return Err(js(format!(
                "Combined sampled-atlas atomic: {:?}, expected 3",
                counter.bytes()
            )));
        }
        counter.unmap().map_err(js)?;
        let covered = observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?;
        if covered != Some(1) {
            return Err(js(format!(
                "Combined sampled-atlas query: {covered:?}, expected 1"
            )));
        }
        ctx.set_output_merger(
            Some((&[Some(&rtv)], None)),
            Some((
                1,
                &[OutputUavSlot {
                    view: None,
                    initial_count: u32::MAX,
                }],
            )),
        )
        .map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        // Two logical slots reference the very same mip and both must see each ordered GPU update.
        ctx.set_shader_resource(ShaderStage::Pixel, 11, alias.as_ref())
            .map_err(js)?;
        expected += last_term + (8 - 12) * 12;
        check(renderer, expected, false).await?;
        let mutated = mutated.unwrap();
        for red in [11, 9, 13] {
            ctx.clear_render_target_view(renderer, &mutated, [red as f32, 0., 0., 1.])
                .map_err(js)?;
            check(renderer, expected + (red - 8) * (8 + 12), false).await?;
        }
        expected += (13 - 8) * (8 + 12);

        // The BC1 view needs 8 MiB natively and 256 MiB if expanded into rgba32uint.
        let width = 4096;
        let red_block = [0, 0xf8, 0, 0, 0, 0, 0, 0];
        let blocks = red_block.repeat((width * width / 16) as usize);
        let compressed = device
            .create_texture_2d(
                Texture2DDesc {
                    width,
                    height: width,
                    format: PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
                    bind: TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Immutable,
                    ..target_desc
                },
                Some(&[TextureData {
                    bytes: &blocks,
                    row_pitch: width * 2,
                }]),
            )
            .map_err(js)?;
        let compressed = device
            .create_shader_resource_view(&compressed, 0, 1)
            .map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 3, Some(&compressed))
            .map_err(js)?;
        check(renderer, expected + (1 - 4) * 4, false).await?;
        check(renderer, expected + (1 - 4) * 4, true).await?;
        ctx.set_shader_resource(ShaderStage::Pixel, 0, Some(&compressed))
            .map_err(js)?;
        check(renderer, expected + (1 - 4) * 4 + (1 - 2), true).await?;

        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::compressed_atlas_pixel_shader())
            .map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let width = 1024;
        let red = red_block.repeat((width * width / 16) as usize);
        let green = [0xe0, 0x07, 0, 0, 0, 0, 0, 0].repeat((width * width / 16) as usize);
        let mut sources = Vec::with_capacity(64);
        for slot in 0..64 {
            let texture = device
                .create_texture_2d(
                    Texture2DDesc {
                        width,
                        height: width,
                        format: PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
                        bind: TextureBind::SHADER_RESOURCE,
                        usage: TextureUsage::Default,
                        ..target_desc
                    },
                    Some(&[TextureData {
                        bytes: if slot % 2 == 0 { &red } else { &green },
                        row_pitch: width * 2,
                    }]),
                )
                .map_err(js)?;
            let view = device
                .create_shader_resource_view(&texture, 0, 1)
                .map_err(js)?;
            ctx.set_shader_resource(ShaderStage::Pixel, slot, Some(&view))
                .map_err(js)?;
            sources.push(texture);
        }
        check(renderer, 32 * 32, false).await?;
        ctx.copy_texture_2d(renderer, &sources[63], &sources[0])
            .map_err(js)?;
        check(renderer, 32 * 32 + 64, false).await?;
        check(renderer, 32 * 32 + 64, true).await
    }
}
