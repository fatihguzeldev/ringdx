#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_buffer_uav_aliases(
        &mut self,
        map_requests: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureResource,
                TextureUsage, TileCommand, TileCoordinate, TileRange, TileRangeKind, TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };

        macro_rules! at {
            () => {
                |error| js(format!("{}:{}: {error:?}", file!(), line!()))
            };
            ($phase:expr) => {
                |error| {
                    js(format!(
                        "{}:{} phase {}: {error:?}",
                        file!(),
                        line!(),
                        $phase
                    ))
                }
            };
        }

        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(304)])
            .map_err(at!())?
            .enum_adapter(0)
            .map_err(at!())?;
        let device = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let tiled = |tiles: u32| {
            device
                .create_tiled_buffer(
                    BufferDesc {
                        byte_width: tiles * 65_536,
                        bind: BufferBind::UNORDERED_ACCESS,
                        usage: BufferUsage::Default,
                    },
                    Some(BufferLayout::Raw),
                    false,
                )
                .map_err(at!())
        };
        let storage = tiled(3)?;
        let alias = tiled(1)?;
        let pool = device
            .create_tile_pool(BufferDesc {
                byte_width: 2 * 65_536,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(at!())?;
        let map = |buffer: &ringdx::direct3d11::Buffer, tile, page| TileCommand::UpdateMappings {
            resource: TextureResource::Buffer(buffer.clone()),
            pool: Some(pool.clone()),
            regions: vec![(
                TileCoordinate {
                    x: tile,
                    ..Default::default()
                },
                TileRegion {
                    tiles: 1,
                    box_size: None,
                },
            )],
            ranges: vec![TileRange {
                count: 1,
                kind: TileRangeKind::Reuse { tile: page },
            }],
            no_overwrite: false,
        };
        for update in [map(&storage, 0, 0), map(&storage, 2, 0), map(&alias, 0, 0)] {
            context
                .execute_tile_command(renderer, &update)
                .map_err(at!())?;
        }
        let storage_view = device
            .create_buffer_unordered_access_view(&storage, 0..3 * 16_384)
            .map_err(at!())?;
        let alias_view = device
            .create_buffer_unordered_access_view(&alias, 0..16_384)
            .map_err(at!())?;
        let output = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 12,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                None,
            )
            .map_err(at!())?;
        let output_view = device
            .create_buffer_unordered_access_view(&output, 0..3)
            .map_err(at!())?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 20,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(at!())?;
        let compute = device
            .create_compute_shader(&modern_shader_bytes::tiled_uav_alias_shader(false))
            .map_err(at!())?;
        context.set_compute_shader(Some(&compute)).map_err(at!())?;
        for (slot, view) in [&storage_view, &alias_view, &output_view]
            .into_iter()
            .enumerate()
        {
            context
                .set_compute_unordered_access_view(slot as u32, Some(view))
                .map_err(at!())?;
        }

        for (phase, expected) in [
            (0, [0u32, 12, 0, 12, 0]),
            (1, [99, 12, u32::MAX, 12, 99]),
            (2, [89, 18, u32::MAX, 18, 89]),
        ] {
            context
                .update_buffer(&output, &[0xff; 12])
                .map_err(at!(phase))?;
            let maps = map_requests.call0(&JsValue::UNDEFINED)?.as_f64().unwrap();
            let reads = renderer.statistics().readbacks;
            if phase == 1 {
                let predicate = device.create_occlusion_predicate().map_err(at!(phase))?;
                context
                    .begin_occlusion_predicate(&predicate)
                    .map_err(at!(phase))?;
                context
                    .end_occlusion_predicate(renderer, &predicate)
                    .map_err(at!(phase))?;
                context
                    .set_predication(Some(&predicate), true)
                    .map_err(at!(phase))?;
                context
                    .execute_tile_command(renderer, &map(&storage, 1, 1))
                    .map_err(at!(phase))?;
                context.set_predication(None, false).map_err(at!(phase))?;
            }
            if phase == 2 {
                for slot in 0..3 {
                    context
                        .set_compute_unordered_access_view(slot, None)
                        .map_err(at!(phase))?;
                }
                let triangle = [[-1f32, 1., 0., 1.], [3., 1., 0., 1.], [-1., -3., 0., 1.]];
                let vertices = device
                    .create_buffer(
                        BufferDesc {
                            byte_width: 48,
                            bind: BufferBind::VERTEX,
                            usage: BufferUsage::Immutable,
                        },
                        Some(bytemuck::bytes_of(&triangle)),
                    )
                    .map_err(at!(phase))?;
                let vs = device
                    .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
                    .map_err(at!(phase))?;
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
                    .map_err(at!(phase))?;
                let ps = device
                    .create_pixel_shader(&modern_shader_bytes::tiled_uav_alias_shader(true))
                    .map_err(at!(phase))?;
                let target = device
                    .create_texture_2d(
                        Texture2DDesc {
                            width: 1,
                            height: 1,
                            mip_levels: 1,
                            format: PixelFormat::Abgr8888,
                            bind: TextureBind::RENDER_TARGET,
                            usage: TextureUsage::Default,
                        },
                        None,
                    )
                    .map_err(at!(phase))?;
                let target = device
                    .create_render_target_view(&target)
                    .map_err(at!(phase))?;
                let uavs = [&storage_view, &alias_view, &output_view].map(|view| OutputUavSlot {
                    view: Some(OutputUav::Buffer(view)),
                    initial_count: u32::MAX,
                });
                context
                    .set_output_merger(Some((&[Some(&target)], None)), Some((1, &uavs)))
                    .map_err(at!(phase))?;
                context
                    .set_viewport(Some(Viewport {
                        x: 0.,
                        y: 0.,
                        width: 1.,
                        height: 1.,
                        near: 0.,
                        far: 1.,
                    }))
                    .map_err(at!(phase))?;
                context.set_cull_mode(Cull::None).map_err(at!(phase))?;
                context
                    .set_topology(Some(Assembly::Triangles))
                    .map_err(at!(phase))?;
                context
                    .set_input_layout(Some(&layout))
                    .map_err(at!(phase))?;
                context
                    .set_vertex_buffer(0, Some(&vertices), 16, 0)
                    .map_err(at!(phase))?;
                context.set_vertex_shader(Some(&vs)).map_err(at!(phase))?;
                context.set_pixel_shader(Some(&ps)).map_err(at!(phase))?;
                context.draw(renderer, 3, 0).map_err(at!(phase))?;
            } else {
                context.dispatch(renderer, [1, 1, 1]).map_err(at!(phase))?;
            }
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::Barrier {
                        before: Some(TextureResource::Buffer(storage.clone())),
                        after: Some(TextureResource::Buffer(alias.clone())),
                    },
                )
                .map_err(at!(phase))?;
            context
                .copy_buffer_region_with_renderer(renderer, &staging, 0, &output, 0..12)
                .map_err(at!(phase))?;
            context
                .copy_buffer_region_with_renderer(renderer, &staging, 12, &alias, 0..4)
                .map_err(at!(phase))?;
            context
                .copy_buffer_region_with_renderer(renderer, &staging, 16, &storage, 65_536..65_540)
                .map_err(at!(phase))?;
            if renderer.statistics().readbacks != reads
                || map_requests.call0(&JsValue::UNDEFINED)?.as_f64().unwrap() != maps
            {
                return Err(js(
                    "A tiled UAV command or remap requested a hidden readback",
                ));
            }
            let mapped = context
                .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                .await
                .map_err(at!(phase))?;
            if mapped.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "Tiled UAV alias phase {phase}: observed {:?}",
                    mapped.bytes()
                )));
            }
            mapped.unmap().map_err(at!(phase))?;
        }
        Ok(())
    }
}
