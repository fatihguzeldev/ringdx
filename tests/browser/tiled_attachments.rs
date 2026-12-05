#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_attachments(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, Device,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureResource, TextureUsage,
                TileCommand, TileCoordinate, TileRange, TileRangeKind, TileRegion,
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
        let device = Device::new(
            factory.enum_adapter(0).map_err(js)?,
            &CountedOcclusionProbe(renderer),
        );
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
            let vertices = [[-1., 1., z, 1.], [3., 1., z, 1.], [-1., -3., z, 1.]]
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
        }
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
        for source in [&color, &dense_msaa] {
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
            // Only the first depth tile was mapped. Its .5 write survives the copy and rejects .75.
            if bytes[address..address + 8] != [0, 255, 0, 255, 255, 0, 0, 255] {
                return Err(js(format!(
                    "sparse color/depth across tile boundary: {:?}",
                    &bytes[address..address + 8]
                )));
            }
            map.unmap().map_err(js)?;
            reads = renderer.statistics().readbacks;
        }
        Ok(())
    }
}
