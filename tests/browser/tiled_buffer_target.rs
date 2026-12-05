#[wasm_bindgen]
impl Probe {
    pub async fn verify_tiled_buffer_render_targets(
        &mut self,
        map_requests: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                RasterizerDesc, TextureResource, TileCommand, TileCoordinate, TileRange,
                TileRangeKind, TileRegion,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, SignedRect, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };

        const TILE: u32 = 65_536;
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(303)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let device = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let vertices = [[-1f32, 1., 0., 1.], [3., 1., 0., 1.], [-1., -3., 0., 1.]];
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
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
                &vertex,
            )
            .map_err(js)?;
        let scissors = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                scissor_enable: true,
                ..RasterizerDesc::default()
            })
            .map_err(js)?;
        context.set_rasterizer_state(Some(&scissors)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&buffer), 16, 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 4.,
                height: 1.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        context
            .set_scissor_rect(Some(SignedRect {
                left: 1,
                top: 0,
                right: 3,
                bottom: 1,
            }))
            .map_err(js)?;

        for (format, color, baseline, foreground) in [
            (
                TypedFormat::Rgba8Unorm,
                [0., 0., 1., 1.],
                &[0, 0, 255, 255][..],
                &[255, 0, 0, 255][..],
            ),
            (
                TypedFormat::R8Uint,
                [11., 0., 0., 0.],
                &[11][..],
                &[173][..],
            ),
        ] {
            let texel_bytes = format.bytes_per_pixel();
            let storage = device
                .create_tiled_buffer(
                    BufferDesc {
                        byte_width: 2 * TILE,
                        bind: BufferBind::RENDER_TARGET,
                        usage: BufferUsage::Default,
                    },
                    None,
                    false,
                )
                .map_err(js)?;
            let pool = device
                .create_tile_pool(BufferDesc {
                    byte_width: 2 * TILE,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                })
                .map_err(js)?;
            let map = |tile| TileCommand::UpdateMappings {
                resource: TextureResource::Buffer(storage.clone()),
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
                    kind: TileRangeKind::Reuse { tile },
                }],
                no_overwrite: false,
            };
            let first = TILE / texel_bytes - 2;
            let target = device
                .create_buffer_render_target_view(&storage, format, first..first + 4)
                .map_err(js)?;
            let staging = device
                .create_buffer(
                    BufferDesc {
                        byte_width: 4 * texel_bytes,
                        bind: BufferBind(0),
                        usage: BufferUsage::Staging(CpuAccess::Read),
                    },
                    None,
                )
                .map_err(js)?;
            let shader = |alternate| {
                if format == TypedFormat::R8Uint {
                    let value = if alternate { 49 } else { 173 };
                    modern_shader_bytes::integer_target_pixel_shader(false, [value, 0, 0, 0])
                } else {
                    let rgba = if alternate {
                        [0., 1., 0., 1.]
                    } else {
                        [1., 0., 0., 1.]
                    };
                    modern_shader_bytes::color_target_pixel_shader(rgba)
                }
            };
            let main = device.create_pixel_shader(&shader(false)).map_err(js)?;
            let alternate = device.create_pixel_shader(&shader(true)).map_err(js)?;
            context.set_render_target(Some(&target)).map_err(js)?;
            context.set_pixel_shader(Some(&main)).map_err(js)?;

            let predicate = device.create_occlusion_predicate().map_err(js)?;
            context.begin_occlusion_predicate(&predicate).map_err(js)?;
            context
                .end_occlusion_predicate(renderer, &predicate)
                .map_err(js)?;
            context
                .execute_tile_command(renderer, &map(0))
                .map_err(js)?;
            for phase in 0..3 {
                let maps = map_requests.call0(&JsValue::UNDEFINED)?.as_f64().unwrap();
                let readbacks = renderer.statistics().readbacks;
                if phase == 1 {
                    context
                        .set_predication(Some(&predicate), true)
                        .map_err(js)?;
                    context
                        .execute_tile_command(renderer, &map(1))
                        .map_err(js)?;
                    context.set_predication(None, false).map_err(js)?;
                }
                if phase < 2 {
                    context
                        .clear_render_target_view(renderer, &target, color)
                        .map_err(js)?;
                } else {
                    context.set_pixel_shader(Some(&alternate)).map_err(js)?;
                    context
                        .set_predication(Some(&predicate), false)
                        .map_err(js)?;
                }
                context.draw(renderer, 3, 0).map_err(js)?;
                context.set_predication(None, false).map_err(js)?;
                context
                    .copy_buffer_region_with_renderer(
                        renderer,
                        &staging,
                        0,
                        &storage,
                        first * texel_bytes..(first + 4) * texel_bytes,
                    )
                    .map_err(js)?;
                if renderer.statistics().readbacks != readbacks
                    || map_requests.call0(&JsValue::UNDEFINED)?.as_f64().unwrap() != maps
                {
                    return Err(js("Tiled buffer RTV used a hidden readback"));
                }
                let clear = [0; 4];
                let expected = if phase == 0 {
                    [
                        baseline,
                        foreground,
                        &clear[..texel_bytes as usize],
                        &clear[..texel_bytes as usize],
                    ]
                } else {
                    [baseline, foreground, foreground, baseline]
                }
                .concat();
                let mapped = context
                    .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                    .await
                    .map_err(js)?;
                if mapped.bytes().unwrap() != expected {
                    return Err(js(format!(
                        "Tiled buffer RTV {format:?} phase {phase}: observed {:?}",
                        mapped.bytes()
                    )));
                }
                mapped.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}
