#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_buffer_reads(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<bool, JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                TextureResource, TileCommand, TileCoordinate, TileRange, TileRangeKind, TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::tiled::TILE_BYTES,
        };
        use std::rc::Rc;

        macro_rules! at {
            () => {
                |error| js(format!("{}:{}: {error:?}", file!(), line!()))
            };
        }
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(123)]).map_err(at!())?;
        let device = Device::new(factory.enum_adapter(0).map_err(at!())?, renderer);
        if device.tiled_resources_tier() < 2 {
            return Ok(false);
        }
        let context = device.immediate_context();
        let pool = device
            .create_tile_pool(BufferDesc {
                byte_width: TILE_BYTES,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            })
            .map_err(at!())?;
        let make_tiled = |tiles| {
            device
                .create_tiled_buffer(
                    BufferDesc {
                        byte_width: TILE_BYTES * tiles,
                        bind: BufferBind::SHADER_RESOURCE,
                        usage: BufferUsage::Default,
                    },
                    Some(BufferLayout::Raw),
                    true,
                )
                .map_err(at!())
        };
        let source = make_tiled(2)?;
        let arguments = make_tiled(1)?;
        let resource = TextureResource::Buffer(source.clone());
        let argument_resource = TextureResource::Buffer(arguments.clone());
        let one = TileRegion {
            tiles: 1,
            box_size: None,
        };
        let coordinate = TileCoordinate::default();
        for resource in [&resource, &argument_resource] {
            context
                .execute_tile_command(
                    renderer,
                    &TileCommand::UpdateMappings {
                        resource: resource.clone(),
                        pool: Some(pool.clone()),
                        regions: vec![(coordinate, one)],
                        ranges: vec![TileRange {
                            count: 1,
                            kind: TileRangeKind::Sequential { first_tile: 0 },
                        }],
                        no_overwrite: false,
                    },
                )
                .map_err(at!())?;
        }
        let mut data = vec![0; TILE_BYTES as usize];
        data[..12].copy_from_slice(bytemuck::bytes_of(&[1u32, 1, 1]));
        data[TILE_BYTES as usize - 16..TILE_BYTES as usize - 12]
            .copy_from_slice(&23u32.to_le_bytes());
        context
            .execute_tile_command(
                renderer,
                &TileCommand::UpdateTiles {
                    resource: argument_resource,
                    start: coordinate,
                    region: one,
                    data: Rc::from(data),
                    no_overwrite: false,
                },
            )
            .map_err(at!())?;

        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_buffer_srv_file(2))
            .map_err(at!())?;
        let output = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(at!())?;
        let target = device
            .create_buffer_unordered_access_view(&output, 0..1)
            .map_err(at!())?;
        context.set_compute_shader(Some(&shader)).map_err(at!())?;
        context
            .set_compute_unordered_access_view(0, Some(&target))
            .map_err(at!())?;
        for (slot, first) in [TILE_BYTES / 4 - 4, TILE_BYTES / 4].into_iter().enumerate() {
            let srv = device
                .create_buffer_shader_resource_view(&source, first..first + 1)
                .map_err(at!())?;
            context
                .set_compute_shader_resource(slot as u32, Some(&srv))
                .map_err(at!())?;
        }
        let staging_desc = BufferDesc {
            byte_width: 4,
            bind: BufferBind(0),
            usage: BufferUsage::Staging(CpuAccess::Read),
        };
        let first = device.create_buffer(staging_desc, None).map_err(at!())?;
        let second = device.create_buffer(staging_desc, None).map_err(at!())?;
        let third = device.create_buffer(staging_desc, None).map_err(at!())?;
        let maps_before = maps.call0(&JsValue::UNDEFINED)?;
        context
            .dispatch_indirect(renderer, &arguments, 0)
            .map_err(at!())?;
        context
            .copy_buffer_with_renderer(renderer, &first, &output)
            .map_err(at!())?;

        let query = device.create_occlusion_predicate().map_err(at!())?;
        context.begin_occlusion_predicate(&query).map_err(at!())?;
        context
            .end_occlusion_predicate(renderer, &query)
            .map_err(at!())?;
        context.set_predication(Some(&query), true).map_err(at!())?;
        context
            .execute_tile_command(
                renderer,
                &TileCommand::UpdateMappings {
                    resource: resource.clone(),
                    pool: Some(pool),
                    regions: vec![(TileCoordinate { x: 1, ..coordinate }, one)],
                    ranges: vec![TileRange {
                        count: 1,
                        kind: TileRangeKind::Reuse { tile: 0 },
                    }],
                    no_overwrite: false,
                },
            )
            .map_err(at!())?;
        context.set_predication(None, false).map_err(at!())?;
        context
            .dispatch_indirect(renderer, &arguments, 0)
            .map_err(at!())?;
        context
            .copy_buffer_with_renderer(renderer, &second, &output)
            .map_err(at!())?;
        let rejected = device.create_occlusion_predicate().map_err(at!())?;
        context
            .begin_occlusion_predicate(&rejected)
            .map_err(at!())?;
        context
            .end_occlusion_predicate(renderer, &rejected)
            .map_err(at!())?;
        context
            .set_predication(Some(&rejected), false)
            .map_err(at!())?;
        context
            .execute_tile_command(
                renderer,
                &TileCommand::UpdateMappings {
                    resource,
                    pool: None,
                    regions: vec![(TileCoordinate { x: 1, ..coordinate }, one)],
                    ranges: vec![TileRange {
                        count: 1,
                        kind: TileRangeKind::Null,
                    }],
                    no_overwrite: false,
                },
            )
            .map_err(at!())?;
        context.set_predication(None, false).map_err(at!())?;
        context
            .dispatch_indirect(renderer, &arguments, 0)
            .map_err(at!())?;
        context
            .copy_buffer_with_renderer(renderer, &third, &output)
            .map_err(at!())?;
        if maps.call0(&JsValue::UNDEFINED)? != maps_before {
            return Err(js(
                "sparse SRV, indirect dispatch, or predication used a readback",
            ));
        }

        for (buffer, expected) in [(&first, 23u32), (&second, 24), (&third, 24)] {
            let map = context
                .map_buffer_with_renderer(renderer, buffer, MapMode::Read)
                .await
                .map_err(at!())?;
            if map.bytes().unwrap() != expected.to_le_bytes() {
                return Err(js(format!(
                    "sparse SRV output {:?}, expected {expected}",
                    map.bytes()
                )));
            }
            map.unmap().map_err(at!())?;
        }
        Ok(true)
    }
}
