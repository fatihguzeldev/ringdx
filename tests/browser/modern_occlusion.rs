#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_occlusion(&mut self, maps: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, DepthStencilDesc, Device, Error, InputElement,
                RasterizerDesc, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Compare, Cull, SignedRect, StencilOp, StencilState,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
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
        let color = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let color = device.create_render_target_view(&color).map_err(js)?;
        let depth = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z16,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                4,
            )
            .map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &depth, Some(0.25), None)
            .map_err(js)?;
        context.set_render_target(Some(&color)).map_err(js)?;

        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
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
                &vertex,
            )
            .map_err(js)?;
        let geometry: [[f32; 8]; 3] = [
            [-1., 1., 0.5, 1., 1., 0., 0., 1.],
            [3., 1., 0.5, 1., 1., 0., 0., 1.],
            [-1., -3., 0.5, 1., 1., 0., 0., 1.],
        ];
        let geometry = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&geometry) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&geometry)),
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&geometry), 32, 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        let rasterizer = device
            .create_rasterizer_state(RasterizerDesc {
                cull: Cull::None,
                scissor_enable: true,
                ..Default::default()
            })
            .map_err(js)?;
        context
            .set_rasterizer_state(Some(&rasterizer))
            .map_err(js)?;
        let viewport = Viewport {
            x: 0.,
            y: 0.,
            width: 4.,
            height: 4.,
            near: 0.,
            far: 1.,
        };
        context
            .set_viewports(&[viewport, Viewport { x: 12., ..viewport }])
            .map_err(js)?;
        let full = SignedRect::new(-1, -1, 4, 4);
        let empty = SignedRect::new(0, 0, 0, 0);
        context.set_scissor_rects(&[full, empty]).map_err(js)?;

        let visible = device.create_occlusion_predicate().map_err(js)?;
        let masked = device.create_occlusion_predicate().map_err(js)?;
        let rejected = device.create_occlusion_predicate().map_err(js)?;
        let clipped = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&visible).map_err(js)?;
        context.set_blend_state(None, None, 1).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.begin_occlusion_predicate(&masked).map_err(js)?;
        context.set_blend_state(None, None, 0).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &masked)
            .map_err(js)?;
        if context
            .get_occlusion_predicate_data(&visible)
            .map_err(js)?
            .is_some()
        {
            return Err(js("active predicate became visible before End"));
        }

        context.set_blend_state(None, None, 1).map_err(js)?;
        context.set_scissor_rects(&[empty, full]).map_err(js)?;
        context.begin_occlusion_predicate(&clipped).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &clipped)
            .map_err(js)?;
        context.set_scissor_rects(&[full, empty]).map_err(js)?;

        context
            .set_render_targets(Some(&color), Some(&depth))
            .map_err(js)?;
        context.set_blend_state(None, None, 1).map_err(js)?;
        context.begin_occlusion_predicate(&rejected).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &rejected)
            .map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &visible)
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        for (query, label, expected) in [
            (&visible, "overlapping 4x visibility", true),
            (&masked, "sample mask", false),
            (&rejected, "depth reject", false),
            (
                &clipped,
                "slot-zero scissor clips despite another active rectangle",
                false,
            ),
        ] {
            let actual = observe_query(renderer, || context.get_occlusion_predicate_data(query)).await?;
            if actual != Some(expected) {
                return Err(js(format!(
                    "{label} returned {actual:?}, expected {expected}"
                )));
            }
        }

        // Numeric and boolean results must agree for the same primitive and
        // generation, even when a single sample survives a 4x draw.
        let count = device.create_occlusion_query().map_err(js)?;
        let one = SignedRect::new(0,0,1,1);
        for (clip, mask, depth_value, expected) in [
            (full, 0, 1., 0),
            (one, 1, 1., 1),
            (full, 15, 1., 64),
            (full, 15, 0.25, 0),
        ] {
            context.clear_depth_stencil_view(renderer, &depth, Some(depth_value), None).map_err(js)?;
            context.set_scissor_rects(&[clip, empty]).map_err(js)?;
            context.set_blend_state(None, None, mask).map_err(js)?;
            context.begin_occlusion_query(&count).map_err(js)?;
            context.begin_occlusion_predicate(&visible).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.end_occlusion_predicate(renderer, &visible).map_err(js)?;
            context.end_occlusion_query(renderer, &count).map_err(js)?;
            let actual = observe_query(renderer, || context.get_occlusion_query_data(&count)).await?;
            let flag = observe_query(renderer, || context.get_occlusion_predicate_data(&visible)).await?;
            if actual != Some(expected) || flag != Some(expected != 0) {
                return Err(js(format!("4x mask {mask} depth {depth_value}: {actual:?}, {flag:?}; expected {expected}")));
            }
        }
        let color = device.create_texture_2d(desc, None).map_err(js)?;
        let color = device.create_render_target_view(&color).map_err(js)?;
        let depth = device
            .create_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z24S8,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(renderer, &depth, Some(1.), Some(1))
            .map_err(js)?;
        context
            .set_render_targets(Some(&color), Some(&depth))
            .map_err(js)?;
        let stencil_face = StencilState {
            test: Compare::Equal,
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: StencilOp::Keep,
            read_mask: u8::MAX,
            write_mask: 0,
        };
        let stencil = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_enable: false,
                depth_write: false,
                stencil: Some([stencil_face; 2]),
                ..Default::default()
            })
            .map_err(js)?;
        context
            .set_depth_stencil_state(Some(&stencil), 2)
            .map_err(js)?;
        context.begin_occlusion_predicate(&rejected).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &rejected)
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if observe_query(renderer, || context.get_occlusion_predicate_data(&rejected)).await?
            != Some(false)
        {
            return Err(js("stencil-rejected predicate passed"));
        }

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.begin_occlusion_predicate(&visible).map_err(js)?;
        let empty = deferred.finish_command_list().map_err(js)?;
        context.begin_occlusion_predicate(&visible).map_err(js)?;
        if context.execute_command_list(renderer, &empty) != Err(Error::INVALID_CALL) {
            return Err(js("deferred predicate changed a live immediate query"));
        }
        context
            .end_occlusion_predicate(renderer, &visible)
            .map_err(js)?;
        context.execute_command_list(renderer, &empty).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if observe_query(renderer, || context.get_occlusion_predicate_data(&visible)).await? != Some(false) {
            return Err(js("reissued deferred predicate exposed its prior result"));
        }

        // The count and predicate are the draw's only outputs.
        context.set_render_targets(None, None).map_err(js)?;
        let count = device.create_occlusion_query().map_err(js)?;
        let args = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let output = device.create_buffer_unordered_access_view(&args, 0..1).map_err(js)?;
        let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&output)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let disabled = device.create_depth_stencil_state(DepthStencilDesc {
            depth_enable: false,
            depth_write: false,
            ..Default::default()
        }).map_err(js)?;
        for (pixel_enabled, depth_enabled, mask, expected) in [
            (true, true, u32::MAX, 16),
            (true, true, 0, 0),
            (true, true, 2, 0),
            (false, false, u32::MAX, 0),
            (false, true, u32::MAX, 16),
        ] {
            context.set_pixel_shader(pixel_enabled.then_some(&pixel)).map_err(js)?;
            context.set_depth_stencil_state((!depth_enabled).then_some(&disabled), 0).map_err(js)?;
            context.set_blend_state(None, None, mask).map_err(js)?;
            let before = maps.call0(&JsValue::UNDEFINED)?;
            let readbacks = renderer.statistics().readbacks;
            context.begin_occlusion_query(&count).map_err(js)?;
            context.begin_occlusion_predicate(&visible).map_err(js)?;
            context.draw_instanced_indirect_with_readback(renderer, &args, 0).await.map_err(js)?;
            context.end_occlusion_predicate(renderer, &visible).map_err(js)?;
            context.end_occlusion_query(renderer, &count).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != readbacks || maps.call0(&JsValue::UNDEFINED)? != before {
                return Err(js("Targetless occlusion mapped indirect arguments or query progress"));
            }
            let samples = observe_query(renderer, || context.get_occlusion_query_data(&count)).await?;
            let predicate = observe_query(renderer, || context.get_occlusion_predicate_data(&visible)).await?;
            if samples != Some(expected) || predicate != Some(expected != 0) {
                return Err(js(format!(
                    "Targetless occlusion with PS={pixel_enabled}, depth={depth_enabled}, mask={mask:#x}:                     got {samples:?} samples, predicate {predicate:?}; expected {expected} samples"
                )));
            }
        }
        Ok(())
    }
}
