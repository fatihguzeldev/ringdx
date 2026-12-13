#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_attachments(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, Device,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureResource, TextureUsage,
                TileCommand, TileCoordinate, TileCopyDirection, TileRange, TileRangeKind,
                TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
                tiled::TILE_BYTES,
            },
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(301)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 256,
            height: 128,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let mut color = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let mut depth = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z24S8,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                4,
            )
            .map_err(js)?;
        let mut resolved = device.create_texture_2d(desc, None).map_err(js)?;
        for texture in [&mut color, &mut depth, &mut resolved] {
            device.make_tiled_texture_2d(texture).map_err(js)?;
        }
        let pool = device
            .create_tile_pool(BufferDesc {
                byte_width: 5 * TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(js)?;
        for (texture, first_tile, count) in [(&color, 0, 2), (&depth, 2, 1), (&resolved, 3, 2)] {
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: TextureResource::Texture2D(texture.clone()),
                        pool: Some(pool.clone()),
                        regions: vec![(
                            TileCoordinate::default(),
                            TileRegion {
                                tiles: count,
                                box_size: None,
                            },
                        )],
                        ranges: vec![TileRange {
                            count,
                            kind: TileRangeKind::Sequential { first_tile },
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(js)?;
        }
        let [tile_width, _, _] = device
            .resource_tiling(&TextureResource::Texture2D(color.clone()))
            .map_err(js)?
            .ok_or_else(|| js("sparse render target has no tile layout"))?
            .tile_shape();
        let rtv = device.create_render_target_view(&color).map_err(js)?;
        let dsv = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let mut reads = renderer.statistics().readbacks;
        context
            .clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.])
            .map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &dsv, Some(1.), Some(93))
            .map_err(js)?;
        let tile_readback = device
            .create_buffer(
                BufferDesc {
                    byte_width: TILE_BYTES,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let tile_address = ((9 * tile_width + tile_width - 1) * 4 * 4) as usize;
        let observe_tile =
            async |renderer: &mut Renderer, texture: &ringdx::direct3d11::Texture2D| {
                context
                    .execute_tile_command(
                        renderer,
                        &TileCommand::CopyTiles {
                            resource: TextureResource::Texture2D(texture.clone()),
                            start: TileCoordinate::default(),
                            region: TileRegion {
                                tiles: 1,
                                box_size: None,
                            },
                            buffer: tile_readback.clone(),
                            buffer_offset: 0,
                            direction: TileCopyDirection::TilesToBuffer,
                            no_overwrite: false,
                        },
                    )
                    .map_err(js)?;
                let map = context
                    .map_buffer_with_renderer(renderer, &tile_readback, MapMode::Read)
                    .await
                    .map_err(js)?;
                let sample: [u8; 4] = map.bytes().unwrap()[tile_address..tile_address + 4]
                    .try_into()
                    .unwrap();
                map.unmap().map_err(js)?;
                Ok::<_, JsValue>(sample)
            };
        if renderer.statistics().readbacks != reads {
            return Err(js("sparse attachment clear read GPU data"));
        }
        let cleared_depth = observe_tile(renderer, &depth).await?;
        if cleared_depth != [255, 255, 255, 93] {
            return Err(js(format!("sparse mapped depth clear: {cleared_depth:?}")));
        }
        reads = renderer.statistics().readbacks;
        context
            .set_render_targets(Some(&rtv), Some(&dsv))
            .map_err(js)?;
        let depth_state = device
            .create_depth_stencil_state(DepthStencilDesc::default())
            .map_err(js)?;
        context
            .set_depth_stencil_state(Some(&depth_state), 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: (tile_width - 1) as f32,
                y: 9.,
                width: 2.,
                height: 1.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset,
            per_instance: false,
        };
        let input = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
            .map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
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
            .map_err(js)?;
        let count = device
            .create_typed_buffer_unordered_access_view(&args, TypedFormat::R32Uint, 0..1)
            .map_err(js)?;
        let dense_depth = device
            .create_multisampled_texture_2d(depth.desc(), 4)
            .map_err(js)?;
        let dense_dsv = device
            .create_depth_stencil_view(&dense_depth, 0)
            .map_err(js)?;
        for (z, c) in [(0.5, [0., 1., 0., 1.]), (0.75, [1., 0., 0., 1.])] {
            if z > 0.5 {
                context
                    .copy_texture_2d(renderer, &dense_depth, &depth)
                    .map_err(js)?;
                context
                    .set_render_targets(Some(&rtv), Some(&dense_dsv))
                    .map_err(js)?;
            }
            let vertices: [[f32; 8]; 3] = [[-1., 1., z, 1.], [3., 1., z, 1.], [-1., -3., z, 1.]]
                .map(|[x, y, z, w]| [x, y, z, w, c[0], c[1], c[2], c[3]]);
            let stream = device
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
                .set_vertex_buffer(0, Some(&stream), 32, 0)
                .map_err(js)?;
            context
                .clear_unordered_access_view_uint(renderer, &count, [3; 4])
                .map_err(js)?;
            context
                .draw_instanced_indirect(renderer, &args, 0)
                .map_err(js)?;
            if z == 0.5 {
                if renderer.statistics().readbacks != reads {
                    return Err(js("sparse attachment draw read GPU arguments"));
                }
                let rendered_color = observe_tile(renderer, &color).await?;
                let rendered_depth = observe_tile(renderer, &depth).await?;
                if rendered_color != [0, 255, 0, 255] || rendered_depth != [0, 0, 128, 93] {
                    return Err(js(format!(
                        "sparse physical samples after draw: color {rendered_color:?}, depth {rendered_depth:?}"
                    )));
                }
                reads = renderer.statistics().readbacks;
            }
        }
        // Preserve the underlying sample bits through a differently typed
        // dense image before reading the same sparse pages via UNORM again.
        let srgb = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Argb8888Srgb,
                    ..desc
                },
                4,
            )
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &srgb, &color)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &color, &srgb)
            .map_err(js)?;
        let dense_msaa = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        context
            .copy_texture_2d(renderer, &dense_msaa, &color)
            .map_err(js)?;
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
        for (label, source) in [("sparse", &color), ("dense", &dense_msaa)] {
            context
                .resolve_texture_2d(renderer, (&resolved, 0, 0), (source, 0, 0))
                .map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("tiled draw, resolve or copy read GPU-derived data"));
            }
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let bytes = map.bytes().unwrap();
            let address = (9 * desc.width + tile_width - 1) as usize * 4;
            // The mapped left pixel retains .5. The NULL right pixel copies zero.
            // Less rejects .75 at both pixels, keeping the left green and the right blue.
            if bytes[address..address + 8] != [0, 255, 0, 255, 255, 0, 0, 255] {
                return Err(js(format!(
                    "{label} resolve across the sparse color/depth boundary: {:?}",
                    &bytes[address..address + 8]
                )));
            }
            map.unmap().map_err(js)?;
            reads = renderer.statistics().readbacks;
        }
        self.verify_tiled_overlap().await
    }
}

impl Probe {
    async fn verify_tiled_overlap(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{ContextMethod, DeviceMethod, Export, Interface, Process, ReturnValue},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{PointerWidth, tiled::TILE_BYTES},
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(315)]).map_err(js)?;
        let mut host = FeatureLevelGuest {
            width: PointerWidth::Bits64,
            memory: [0; 2048],
            interfaces: Vec::new(),
            window: None,
        };
        let mut process = Process::new(factory);
        host.words(8, &[0xb100]);
        let frame = host.export_frame(&[0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 24, 40, 48]);
        let created = process
            .invoke_export(&mut host, renderer, Export::D3D11CreateDevice, frame)
            .await
            .map_err(js)?;
        if created.value != ReturnValue::HResult(0) {
            return Err(js(format!(
                "Creating the sparse overlap device: {created:?}"
            )));
        }
        let device = host.pointer(24).map_err(js)?;
        let context = host.pointer(48).map_err(js)?;
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                process
                    .invoke(&mut host, renderer, $object, $slot, $args)
                    .await
                    .map_err(|error| js(format!("Sparse overlap slot {}: {error:?}", $slot)))?
            };
        }
        host.memory[256..272].copy_from_slice(&Interface::DeviceContext2.iid());
        call!(context, 0, &[256, 64]);
        let context = host.pointer(64).map_err(js)?;
        host.words(272, &[256, 128, 1, 1, 28, 1, 0, 0, 8, 0, 0x40000]);
        call!(device, DeviceMethod::CreateTexture2D as u32, &[272, 0, 72]);
        let texture = host.pointer(72).map_err(js)?;
        host.words(320, &[2 * TILE_BYTES, 0, 0, 0, 0x20000, 0]);
        call!(device, DeviceMethod::CreateBuffer as u32, &[320, 0, 80]);
        let pool = host.pointer(80).map_err(js)?;
        host.words(344, &[0]);
        call!(context, 134, &[texture, 1, 0, 0, pool, 1, 0, 344, 0, 0]);

        let reads = renderer.statistics().readbacks;
        host.words(352, &[126, 0, 0, 130, 3, 1]);
        host.words(384, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        call!(
            context,
            ContextMethod::UpdateSubresource as u32,
            &[texture, 0, 352, 384, 16, 48]
        );
        host.words(432, &[126, 0, 0, 129, 2, 1]);
        call!(context, 115, &[texture, 0, 127, 1, 0, texture, 0, 432, 0]);
        host.words(432, &[126, 0, 0, 129, 1, 1]);
        call!(context, 115, &[texture, 0, 127, 0, 0, texture, 0, 432, 0]);

        host.words(464, &[4, 3, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0]);
        call!(device, DeviceMethod::CreateTexture2D as u32, &[464, 0, 88]);
        let staging = host.pointer(88).map_err(js)?;
        call!(
            context,
            ContextMethod::CopySubresourceRegion as u32,
            &[staging, 0, 0, 0, 0, texture, 0, 352]
        );
        if renderer.statistics().readbacks != reads {
            return Err(js("Overlapping sparse copies read back GPU data"));
        }
        call!(context, ContextMethod::Map as u32, &[staging, 0, 1, 0, 512]);
        let bytes = host.pointer(512).map_err(js)? as usize;
        let pitch = u32::from_le_bytes(host.memory[520..524].try_into().unwrap()) as usize;
        for (row, expected) in [[1u32, 1, 2, 3], [5, 1, 2, 3], [9, 5, 6, 7]]
            .into_iter()
            .enumerate()
        {
            let start = bytes + row * pitch;
            if &host.memory[start..start + 16] != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "Overlapping sparse copy row {row}: {:?}",
                    &host.memory[start..start + 16]
                )));
            }
        }
        call!(context, ContextMethod::Unmap as u32, &[staging, 0]);
        process.retire(&mut host);
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_texture_uav_aliases(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture3DDesc, TextureBind, TextureResource, TextureUsage, TileCommand,
                TileCoordinate, TileRange, TileRangeKind, TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{TypedFormat, tiled::TILE_BYTES},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(301)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture3DDesc {
            width: 64,
            height: 64,
            depth: 64,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let mut first = device.create_texture_3d(desc, None).map_err(js)?;
        let mut second = device.create_texture_3d(desc, None).map_err(js)?;
        device.make_tiled_texture_3d(&mut first).map_err(js)?;
        device.make_tiled_texture_3d(&mut second).map_err(js)?;
        let pool = device
            .create_tile_pool(BufferDesc {
                byte_width: TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(js)?;
        let [tile_width, _, tile_depth] = device
            .resource_tiling(&TextureResource::Texture3D(first.clone()))
            .map_err(js)?
            .ok_or_else(|| js("sparse typed volume has no layout"))?
            .tile_shape();
        for image in [&first, &second] {
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: TextureResource::Texture3D(image.clone()),
                        pool: Some(pool.clone()),
                        regions: vec![(
                            TileCoordinate {
                                z: 1,
                                ..Default::default()
                            },
                            TileRegion {
                                tiles: 1,
                                box_size: None,
                            },
                        )],
                        ranges: vec![TileRange {
                            count: 1,
                            kind: TileRangeKind::Sequential { first_tile: 0 },
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(js)?;
        }
        let a = device
            .create_volume_unordered_access_view(&first, 0, 0, desc.depth)
            .map_err(js)?;
        let b = device
            .create_volume_unordered_access_view(&second, 0, 0, desc.depth)
            .map_err(js)?;
        let result = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                None,
            )
            .map_err(js)?;
        let result_view = device
            .create_buffer_unordered_access_view(&result, 0..4)
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_sparse_volume_alias(
                tile_width,
                tile_depth + 1,
            ))
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_texture_unordered_access_view(0, Some(&a))
            .map_err(js)?;
        context
            .set_compute_texture_unordered_access_view(1, Some(&b))
            .map_err(js)?;
        context
            .set_compute_unordered_access_view(2, Some(&result_view))
            .map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context
            .clear_texture_unordered_access_view_uint(renderer, &a, [41; 4])
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &result)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("typed volume UAV aliases performed a hidden readback"));
        }
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let bytes = map.bytes().unwrap();
        if bytes[..12] != *bytemuck::bytes_of(&[99u32, 0, 41]) {
            return Err(js(format!(
                "volume UAV alias/null/clear results: {:?}",
                &bytes[..12]
            )));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}
