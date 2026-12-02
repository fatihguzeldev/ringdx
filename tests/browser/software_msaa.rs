#[wasm_bindgen]
impl Probe {
    pub async fn verify_software_msaa(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc, Device,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Compare, Cull, StencilOp, StencilState,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        for format in [28, 45] {
            if device
                .check_multisample_quality_levels(format, 8)
                .map_err(js)?
                != 1
            {
                return Err(js("D3D11 8x allocation support was not reported"));
            }
        }
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let multisample = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let copy = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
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
        let depth = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z24S8,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                8,
            )
            .map_err(js)?;
        let dsv = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let rtv = device.create_render_target_view(&multisample).map_err(js)?;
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
        let layout = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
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
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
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
        ctx.set_render_targets(Some(&rtv), Some(&dsv)).map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
            .map_err(js)?;
        ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.75), Some(3))
            .map_err(js)?;
        let state = |comparison, face, pass| {
            device
                .create_depth_stencil_state(DepthStencilDesc {
                    depth_compare: comparison,
                    stencil: Some(
                        [StencilState {
                            test: face,
                            fail: StencilOp::Keep,
                            depth_fail: StencilOp::Keep,
                            pass,
                            read_mask: 255,
                            write_mask: 255,
                        }; 2],
                    ),
                    ..Default::default()
                })
                .map_err(js)
        };
        let replace = state(Compare::Less, Compare::Always, StencilOp::Replace)?;
        let equal = state(Compare::Equal, Compare::Equal, StencilOp::Keep)?;
        let less = state(Compare::Less, Compare::Equal, StencilOp::Keep)?;
        for (mask, depth_state, stencil_ref, expected) in [
            (0x81, &replace, 7, [191, 64, 0, 255]),
            (0xff, &equal, 3, [191, 64, 0, 255]),
            (0xff, &less, 3, [0, 255, 0, 255]),
        ] {
            ctx.set_depth_stencil_state(Some(depth_state), stencil_ref)
                .map_err(js)?;
            ctx.set_blend_state(None, None, mask).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.copy_texture_2d(renderer, &copy, &multisample)
                .map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&copy, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let mapping = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if mapping
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|pixel| pixel != expected)
            {
                return Err(js(format!(
                    "D3D11 8x resolved to {:?}, expected {expected:?}",
                    mapping.bytes().unwrap()
                )));
            }
            mapping.unmap().map_err(js)?;
        }
        Ok(())
    }
}
