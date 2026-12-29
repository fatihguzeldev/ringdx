#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_texture_sampling(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                SamplerDesc, Texture2DDesc, Texture3DDesc, TextureBind, TextureBox, TextureData,
                TextureResource, TextureUsage, TileCommand, TileCoordinate, TileCopyDirection,
                TileRange, TileRangeKind, TileRegion, VolumeData,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, CompressedFormat, Cull, Rect, TypedFormat,
                modern::{Filter, SamplerReduction, TextureAspect, VertexFormat, Viewport},
                programmable::Assembly,
                tiled::TILE_BYTES,
            },
            shaders::ShaderStage,
        };
        use std::rc::Rc;

        macro_rules! sample_error {
            () => {
                |error| js(format!("{}:{}: {error:?}", file!(), line!()))
            };
        }
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(312)]).map_err(sample_error!())?;
        let device = Device::new(factory.enum_adapter(0).map_err(sample_error!())?, renderer);
        let context = device.immediate_context();
        let output_desc = Texture2DDesc {
            width: 1,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let mut source = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 256,
                    height: 128,
                    mip_levels: 2,
                    bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                    ..output_desc
                },
                None,
            )
            .map_err(sample_error!())?;
        device
            .make_tiled_texture_2d(&mut source)
            .map_err(sample_error!())?;
        let resource = TextureResource::Texture2D(source.clone());
        let pool = device
            .create_tile_pool(BufferDesc {
                byte_width: 2 * TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(sample_error!())?;
        let one_tile = TileRegion {
            tiles: 1,
            box_size: None,
        };
        let start = TileCoordinate::default();
        let map = |renderer: &mut Renderer, start: TileCoordinate, tile: u32| {
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: resource.clone(),
                        pool: Some(pool.clone()),
                        regions: vec![(start, one_tile)],
                        ranges: vec![TileRange {
                            count: 1,
                            kind: TileRangeKind::Reuse { tile },
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(sample_error!())
        };
        map(renderer, start, 0)?;
        map(
            renderer,
            TileCoordinate {
                subresource: 1,
                ..start
            },
            1,
        )?;
        let red = [0, 0, 255, 255];
        let green = [0, 255, 0, 255];
        let readbacks = renderer.statistics().readbacks;
        let upload = device
            .create_buffer(
                BufferDesc {
                    byte_width: TILE_BYTES,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Dynamic,
                },
                None,
            )
            .map_err(sample_error!())?;
        let mut mapped = context
            .map_buffer(&upload, MapMode::WriteDiscard)
            .map_err(sample_error!())?;
        for texel in mapped.bytes_mut().unwrap().chunks_exact_mut(4) {
            texel.copy_from_slice(&red);
        }
        mapped.unmap().map_err(sample_error!())?;
        context
            .execute_tile_command(
                renderer,
                &TileCommand::CopyTiles {
                    resource: resource.clone(),
                    start,
                    region: one_tile,
                    buffer: upload,
                    buffer_offset: 0,
                    direction: TileCopyDirection::BufferToTiles,
                    no_overwrite: false,
                },
            )
            .map_err(sample_error!())?;
        context
            .update_texture_2d(
                renderer,
                &source,
                1,
                None,
                TextureData {
                    bytes: &green.repeat(128 * 64),
                    row_pitch: 128 * 4,
                },
            )
            .map_err(sample_error!())?;

        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(sample_error!())?;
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
            .map_err(sample_error!())?;
        let vertices = [
            [-1f32, 1., 0.5, 1., 0., 0., 0., 1.],
            [3., 1., 0.5, 1., 0., 0., 0., 1.],
            [-1., -3., 0.5, 1., 0., 0., 0., 1.],
        ];
        let stream = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(sample_error!())?;
        let output = device
            .create_texture_2d(output_desc, None)
            .map_err(sample_error!())?;
        let view = device
            .create_render_target_view(&output)
            .map_err(sample_error!())?;
        let source_view = device
            .create_shader_resource_view(&source, 0, 2)
            .map_err(sample_error!())?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&source_view))
            .map_err(sample_error!())?;
        context
            .set_render_target(Some(&view))
            .map_err(sample_error!())?;
        context
            .set_vertex_shader(Some(&vertex))
            .map_err(sample_error!())?;
        context
            .set_input_layout(Some(&layout))
            .map_err(sample_error!())?;
        context
            .set_vertex_buffer(0, Some(&stream), 32, 0)
            .map_err(sample_error!())?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(sample_error!())?;
        context.set_cull_mode(Cull::None).map_err(sample_error!())?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 1.,
                height: 1.,
                near: 0.,
                far: 1.,
            }))
            .map_err(sample_error!())?;
        let args = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                None,
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(sample_error!())?;
        let count = device
            .create_typed_buffer_unordered_access_view(&args, TypedFormat::R32Uint, 0..1)
            .map_err(sample_error!())?;
        let sampler_desc = SamplerDesc {
            min: Filter::Linear,
            mag: Filter::Linear,
            mip: Filter::Point,
            u: AddressMode::Clamp,
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: f32::MAX,
        };

        context
            .clear_unordered_access_view_uint(renderer, &count, [3; 4])
            .map_err(sample_error!())?;
        let capture = |renderer: &mut Renderer, expected: [u8; 4]| {
            context
                .draw_instanced_indirect(renderer, &args, 0)
                .map_err(sample_error!())?;
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..output_desc
                    },
                    None,
                )
                .map_err(sample_error!())?;
            context
                .copy_texture_2d(renderer, &staging, &output)
                .map_err(sample_error!())?;
            Ok::<_, JsValue>((staging, expected))
        };
        let mut outputs = Vec::new();
        for (index, (u, lod, reduction, expected)) in [
            (0.5, 0., SamplerReduction::Weighted, [0, 0, 128, 0]),
            (0.5, 0., SamplerReduction::Minimum, [0; 4]),
            (0.5, 0., SamplerReduction::Maximum, [0, 0, 255, 0]),
            (127.5 / 256., 0., SamplerReduction::Weighted, red),
            (0.5, 1., SamplerReduction::Weighted, green),
            (0.5, 0., SamplerReduction::Weighted, red),
        ]
        .into_iter()
        .enumerate()
        {
            if index == 5 {
                let query = device
                    .create_occlusion_predicate()
                    .map_err(sample_error!())?;
                context
                    .begin_occlusion_predicate(&query)
                    .map_err(sample_error!())?;
                context
                    .end_occlusion_predicate(renderer, &query)
                    .map_err(sample_error!())?;
                context
                    .set_predication(Some(&query), true)
                    .map_err(sample_error!())?;
                map(renderer, TileCoordinate { x: 1, ..start }, 0)?;
                context
                    .set_predication(None, false)
                    .map_err(sample_error!())?;
            }
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::sparse_feedback_pixel_shader(u, lod))
                .map_err(sample_error!())?;
            let sampler = device
                .create_sampler_state_with_reduction(sampler_desc, Default::default(), reduction)
                .map_err(sample_error!())?;
            context
                .set_pixel_shader(Some(&pixel))
                .map_err(sample_error!())?;
            context
                .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
                .map_err(sample_error!())?;
            outputs.push(capture(renderer, expected)?);
        }

        // The second tile is now an alias of the first. Reuse the same
        // GPU argument buffer for a zero-work control and the real draw.
        // At LOD 0.5, both taps in mip zero are red, mip one is green.
        for u in [AddressMode::Wrap, AddressMode::Mirror, AddressMode::Clamp] {
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::sparse_feedback_pixel_shader(
                    1.25, 0.5,
                ))
                .map_err(sample_error!())?;
            context
                .set_pixel_shader(Some(&pixel))
                .map_err(sample_error!())?;
            for (reduction, expected) in [
                (SamplerReduction::Minimum, [0, 0, 0, 255]),
                (SamplerReduction::Maximum, [0, 255, 255, 255]),
                (SamplerReduction::Weighted, [0, 128, 128, 255]),
            ] {
                let sampler = device
                    .create_sampler_state_with_reduction(
                        SamplerDesc {
                            u,
                            mip: Filter::Linear,
                            ..sampler_desc
                        },
                        Default::default(),
                        reduction,
                    )
                    .map_err(sample_error!())?;
                context
                    .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
                    .map_err(sample_error!())?;
                context
                    .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
                    .map_err(sample_error!())?;
                for (vertices, bytes) in [(0, [255, 0, 0, 255]), (3, expected)] {
                    context
                        .clear_unordered_access_view_uint(renderer, &count, [vertices; 4])
                        .map_err(sample_error!())?;
                    outputs.push(capture(renderer, bytes)?);
                }
            }
        }
        let sampler = device
            .create_sampler_state(sampler_desc)
            .map_err(sample_error!())?;
        context
            .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
            .map_err(sample_error!())?;
        let packed = device
            .create_pixel_shader(&modern_shader_bytes::sparse_feedback_pixel_shader(0.5, 1.0))
            .map_err(sample_error!())?;
        context
            .set_pixel_shader(Some(&packed))
            .map_err(sample_error!())?;
        let query = device
            .create_occlusion_predicate()
            .map_err(sample_error!())?;
        context
            .begin_occlusion_predicate(&query)
            .map_err(sample_error!())?;
        context
            .end_occlusion_predicate(renderer, &query)
            .map_err(sample_error!())?;
        for (execute, expected) in [(false, green), (true, red)] {
            context
                .set_predication(Some(&query), execute)
                .map_err(sample_error!())?;
            context
                .generate_mips(renderer, &source_view)
                .map_err(sample_error!())?;
            context
                .set_predication(None, false)
                .map_err(sample_error!())?;
            outputs.push(capture(renderer, expected)?);
        }
        let multisample_desc = Texture2DDesc {
            width: 128,
            height: 64,
            bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
            ..output_desc
        };
        let mut msaa_color = device
            .create_multisampled_texture_2d(multisample_desc, 4)
            .map_err(sample_error!())?;
        let mut msaa_depth = device
            .create_typeless_depth_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z24S8,
                    bind: TextureBind::SHADER_RESOURCE | TextureBind::DEPTH_STENCIL,
                    ..multisample_desc
                },
                4,
            )
            .map_err(sample_error!())?;
        let msaa_pool = device
            .create_tile_pool(BufferDesc {
                byte_width: 2 * TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(sample_error!())?;
        let color_words = [
            u32::from_le_bytes(red),
            u32::from_le_bytes(green),
            u32::from_le_bytes([255, 0, 0, 255]),
            u32::from_le_bytes([0, 255, 255, 255]),
        ];
        let depth_words = [0x1200_0000u32, 0x3440_0000, 0x56c0_0000, 0x78ff_ffff];
        for (texture, page, words) in [
            (&mut msaa_color, 0, color_words),
            (&mut msaa_depth, 1, depth_words),
        ] {
            device
                .make_tiled_texture_2d(texture)
                .map_err(sample_error!())?;
            let resource = TextureResource::Texture2D(texture.clone());
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: resource.clone(),
                        pool: Some(msaa_pool.clone()),
                        regions: vec![(start, one_tile)],
                        ranges: vec![TileRange {
                            count: 1,
                            kind: TileRangeKind::Reuse { tile: page },
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(sample_error!())?;
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateTiles {
                        resource,
                        start,
                        region: one_tile,
                        data: Rc::from(
                            bytemuck::bytes_of(&words)
                                .repeat(TILE_BYTES as usize / size_of_val(&words)),
                        ),
                        no_overwrite: false,
                    },
                )
                .map_err(sample_error!())?;
        }
        let color_view = device
            .create_shader_resource_view(&msaa_color, 0, 1)
            .map_err(sample_error!())?;
        let depth_view = device
            .create_depth_shader_resource_view(&msaa_depth, TextureAspect::Depth, 0, 1)
            .map_err(sample_error!())?;
        for (view, x, expected) in [
            (&color_view, 0, [255, 0, 0, 255]),
            (&color_view, 64, [0; 4]),
            (&depth_view, 0, [0, 0, 191, 255]),
            (&depth_view, 64, [0, 0, 0, 255]),
        ] {
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::multisample_texture_load_at(
                    4,
                    2,
                    [x, 0],
                ))
                .map_err(sample_error!())?;
            context
                .set_pixel_shader(Some(&pixel))
                .map_err(sample_error!())?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(view))
                .map_err(sample_error!())?;
            outputs.push(capture(renderer, expected)?);
        }

        let compressed_desc = Texture2DDesc {
            width: 256,
            height: 256,
            format: PixelFormat::Compressed(CompressedFormat::Bc7Unorm),
            bind: TextureBind::SHADER_RESOURCE,
            ..output_desc
        };
        let mut sparse_blocks = device
            .create_texture_2d(compressed_desc, None)
            .map_err(sample_error!())?;
        let dense_blocks = device
            .create_texture_2d(compressed_desc, None)
            .map_err(sample_error!())?;
        device
            .make_tiled_texture_2d(&mut sparse_blocks)
            .map_err(sample_error!())?;
        let block_pool = device
            .create_tile_pool(BufferDesc {
                byte_width: TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(sample_error!())?;
        context
            .execute_tile_command(
                renderer,
                &TileCommand::UpdateMappings {
                    resource: TextureResource::Texture2D(sparse_blocks.clone()),
                    pool: Some(block_pool),
                    regions: vec![(start, one_tile)],
                    ranges: vec![TileRange {
                        count: 1,
                        kind: TileRangeKind::Reuse { tile: 0 },
                    }],
                    no_overwrite: false,
                },
            )
            .map_err(sample_error!())?;
        let mode_blocks: [[u8; 16]; 8] = std::array::from_fn(|mode| {
            let mut block = std::array::from_fn(|i| (29 + 67 * mode + 111 * i) as u8);
            let marker = 1u8 << mode;
            block[0] = (block[0] & !(marker - 1)) | marker;
            block
        });
        let compressed = bytemuck::bytes_of(&mode_blocks)
            .repeat(TILE_BYTES as usize / size_of_val(&mode_blocks));
        context
            .update_texture_2d(
                renderer,
                &sparse_blocks,
                0,
                None,
                TextureData {
                    bytes: &compressed,
                    row_pitch: 64 * 16,
                },
            )
            .map_err(sample_error!())?;
        context
            .copy_texture_2d(renderer, &dense_blocks, &sparse_blocks)
            .map_err(sample_error!())?;
        let block_view = device
            .create_shader_resource_view(&dense_blocks, 0, 1)
            .map_err(sample_error!())?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&block_view))
            .map_err(sample_error!())?;
        for (mode, block) in mode_blocks.iter().enumerate() {
            let [x, y] = [mode % 4, (mode + 1) % 4];
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::load_pixel_shader(
                    3,
                    [(4 * mode + x) as u32, y as u32, 0, 0],
                ))
                .map_err(sample_error!())?;
            context
                .set_pixel_shader(Some(&pixel))
                .map_err(sample_error!())?;
            let mut pixels = [0u8; 64];
            bcdec_rs::bc7(block, &mut pixels, 16);
            let at = 16 * y + 4 * x;
            // load_pixel_shader swaps red and blue before the BGRA target stores them.
            outputs.push(capture(renderer, pixels[at..at + 4].try_into().unwrap())?);
        }
        if device.tiled_resources_tier() >= 3 {
            let mut volume = device
                .create_texture_3d(
                    Texture3DDesc {
                        width: 32,
                        height: 32,
                        depth: 48,
                        mip_levels: 3,
                        format: output_desc.format,
                        bind: TextureBind::SHADER_RESOURCE,
                        usage: TextureUsage::Default,
                    },
                    None,
                )
                .map_err(sample_error!())?;
            device
                .make_tiled_texture_3d(&mut volume)
                .map_err(sample_error!())?;
            let volume_resource = TextureResource::Texture3D(volume.clone());
            let tiling = device
                .resource_tiling(&volume_resource)
                .map_err(sample_error!())?
                .ok_or_else(|| js("tiled volume has no layout"))?;
            let packed = tiling.packed_mips();
            if tiling.tile_shape() != [32, 32, 16]
                || packed.standard_mips != 1
                || packed.packed_mips != 2
                || packed.tiles_per_slice != 1
                || packed.first_tile != 3
            {
                return Err(js(format!(
                    "tiled volume has unexpected mip tail: {packed:?}"
                )));
            }

            let volume_pool = device
                .create_tile_pool(BufferDesc {
                    byte_width: 3 * TILE_BYTES,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                })
                .map_err(sample_error!())?;
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: volume_resource.clone(),
                        pool: Some(volume_pool),
                        regions: vec![
                            (
                                start,
                                TileRegion {
                                    tiles: 2,
                                    box_size: None,
                                },
                            ),
                            (
                                TileCoordinate {
                                    subresource: 1,
                                    ..start
                                },
                                one_tile,
                            ),
                        ],
                        ranges: vec![TileRange {
                            count: 3,
                            kind: TileRangeKind::Sequential { first_tile: 0 },
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(sample_error!())?;
            let blue = [255, 0, 0, 255];
            for (z, color) in [(0, red), (1, blue)] {
                context
                    .execute_tile_command(
                        renderer,
                        &TileCommand::UpdateTiles {
                            resource: volume_resource.clone(),
                            start: TileCoordinate { z, ..start },
                            region: one_tile,
                            data: Rc::from(color.repeat(TILE_BYTES as usize / 4)),
                            no_overwrite: false,
                        },
                    )
                    .map_err(sample_error!())?;
            }
            let white = [255; 4];
            for (mip, z, color) in [(1, 23, green), (2, 11, white)] {
                context
                    .update_texture_3d(
                        renderer,
                        &volume,
                        mip,
                        Some(TextureBox {
                            rect: Rect {
                                left: 5,
                                top: 4,
                                right: 6,
                                bottom: 5,
                            },
                            front: z,
                            back: z + 1,
                        }),
                        VolumeData {
                            bytes: &color,
                            row_pitch: 4,
                            slice_pitch: 4,
                        },
                    )
                    .map_err(sample_error!())?;
            }
            let volume_view = device
                .create_volume_shader_resource_view(&volume, 0, 3)
                .map_err(sample_error!())?;
            let sampler = device
                .create_sampler_state(sampler_desc)
                .map_err(sample_error!())?;
            context
                .set_sampler(ShaderStage::Pixel, 2, Some(&sampler))
                .map_err(sample_error!())?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(&volume_view))
                .map_err(sample_error!())?;
            for (xyz, lod, expected) in [
                ([0.5, 0.5, 16. / 48.], 0., [128, 0, 128, 255]),
                ([0.5, 0.5, 32. / 48.], 0., [128, 0, 0, 0]),
                ([5.5 / 16., 4.5 / 16., 23.5 / 24.], 1., green),
                ([5.5 / 8., 4.5 / 8., 11.5 / 12.], 2., white),
            ] {
                let pixel = device
                    .create_pixel_shader(&modern_shader_bytes::sparse_feedback_pixel_shader_at(
                        5, xyz, lod,
                    ))
                    .map_err(sample_error!())?;
                context
                    .set_pixel_shader(Some(&pixel))
                    .map_err(sample_error!())?;
                outputs.push(capture(renderer, expected)?);
            }
        }
        let first_texel = device
            .create_pixel_shader(&modern_shader_bytes::sparse_feedback_pixel_shader(
                127.5 / 256.,
                0.,
            ))
            .map_err(sample_error!())?;
        context
            .set_pixel_shader(Some(&first_texel))
            .map_err(sample_error!())?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&source_view))
            .map_err(sample_error!())?;
        let replacement_pool = device
            .create_tile_pool(BufferDesc {
                byte_width: TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(sample_error!())?;
        for (pool, condition, expected) in [
            (&pool, None, red),
            (&replacement_pool, Some(false), red),
            (&replacement_pool, Some(true), [0; 4]),
        ] {
            context
                .set_predication(condition.map(|_| &query), condition.unwrap_or(false))
                .map_err(sample_error!())?;
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: resource.clone(),
                        pool: Some(pool.clone()),
                        regions: vec![(TileCoordinate { x: 1, ..start }, one_tile)],
                        ranges: vec![TileRange {
                            count: 1,
                            kind: TileRangeKind::Null,
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(sample_error!())?;
            context
                .set_predication(None, false)
                .map_err(sample_error!())?;
            outputs.push(capture(renderer, expected)?);
        }
        if renderer.statistics().readbacks != readbacks {
            return Err(js("sparse texture sampling or predication used a readback"));
        }
        for (index, (staging, expected)) in outputs.iter().enumerate() {
            let read = context
                .map_texture_2d(renderer, staging, 0, 0, MapMode::Read)
                .await
                .map_err(sample_error!())?;
            let actual = &read.bytes().unwrap()[..4];
            if actual != expected {
                return Err(js(format!(
                    "sparse sample {index}: {actual:?}, expected {expected:?}"
                )));
            }
            read.unmap().map_err(sample_error!())?;
        }
        Ok(())
    }
}
