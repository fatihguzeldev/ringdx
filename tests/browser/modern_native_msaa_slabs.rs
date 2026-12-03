#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_native_sample_slabs(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, Device,
                InputElement, MapMode, RasterizerDesc, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Compare, Cull, Rect, SignedRect,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).map_err(js)?;
        let device = Device::new(
            factory.enum_adapter(0).map_err(js)?,
            &CountedOcclusionProbe(renderer),
        );
        let ctx = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let position = InputElement {
            semantic: "POSITION",
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset: 0,
            per_instance: false,
        };
        let color = InputElement {
            semantic: "COLOR",
            offset: 16,
            ..position
        };
        let layout = device
            .create_input_layout(&[position, color], &vertex)
            .map_err(js)?;
        let vertices: [[f32; 8]; 3] = [
            [-1., -1., 0.5, 1., 0., 1., 0., 1.],
            [-1., 3., 0.5, 1., 0., 1., 0., 1.],
            [3., -1., 0.5, 1., 0., 1., 0., 1.],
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
        let raster = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                scissor_enable: true,
                ..Default::default()
            })
            .map_err(js)?;
        ctx.set_rasterizer_state(Some(&raster)).map_err(js)?;
        ctx.set_scissor_rect(Some(SignedRect::new(4096, 2046, 4097, 2048)))
            .map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 4097.,
            height: 2048.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;

        let desc = Texture2DDesc {
            width: 4097,
            height: 2048,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let color = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let rtv = device.create_render_target_view(&color).map_err(js)?;
        let depth = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z32Float,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                4,
            )
            .map_err(js)?;
        let dsv = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
            .map_err(js)?;
        ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.75), None)
            .map_err(js)?;
        ctx.set_render_targets(Some(&rtv), Some(&dsv)).map_err(js)?;
        ctx.set_blend_state(None, None, 5).map_err(js)?;
        let green = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        ctx.set_pixel_shader(Some(&green)).map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        ctx.begin_occlusion_query(&query).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.end_occlusion_query(renderer, &query).map_err(js)?;

        let blue = device
            .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([
                0., 0., 1., 1.,
            ]))
            .map_err(js)?;
        let equal = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_compare: Compare::Equal,
                depth_write: false,
                ..Default::default()
            })
            .map_err(js)?;
        ctx.set_depth_stencil_state(Some(&equal), 0).map_err(js)?;
        ctx.set_blend_state(None, None, u32::MAX).map_err(js)?;
        ctx.set_pixel_shader(Some(&blue)).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;

        let resolved = device.create_texture_2d(desc, None).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 1,
                    height: 1,
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&color, 0, 0))
            .map_err(js)?;
        for (y, expected) in [
            (2045, [255, 0, 0, 255]),
            (2046, [128, 0, 128, 255]),
            (2047, [128, 0, 128, 255]),
        ] {
            let region = Rect {
                left: 4096,
                top: y,
                right: 4097,
                bottom: y + 1,
            };
            ctx.copy_texture_region(
                renderer,
                (&staging, 0, [0, 0]),
                (&resolved, 0, Some(region)),
            )
            .map_err(js)?;
            let map = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap()[..4] != expected {
                return Err(js(format!(
                    "4x native color/depth bridge row {y}: {:?}, expected {expected:?}",
                    &map.bytes().unwrap()[..4]
                )));
            }
            map.unmap().map_err(js)?;
        }
        if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(4) {
            return Err(js(
                "4x native attachment bridge did not count all four passing samples",
            ));
        }
        Ok(())
    }
}
