#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_compute_statistics(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, Device, PipelineStatistics},
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(277)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &CountedOcclusionProbe(renderer));
        let context = device.immediate_context();
        let empty = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&empty).map_err(js)?;
        context.end_occlusion_predicate(renderer, &empty).map_err(js)?;
        let args = device.create_indirect_buffer(
            BufferDesc {
                byte_width: 20,
                bind: BufferBind::UNORDERED_ACCESS,
                usage: BufferUsage::Default,
            },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0xffff_ffffu32, 0, 1, 1, 0xffff_ffff])),
        ).map_err(js)?;
        let writer = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(2))
            .map_err(js)?;
        let destination = device.create_buffer_unordered_access_view(&args, 1..2).map_err(js)?;
        context.set_compute_shader(Some(&writer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&destination)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;

        let measured = device.create_compute_shader(&modern_shader_bytes::compute_group_statistics_shader())
            .map_err(js)?;
        let outer = device.create_pipeline_statistics_query().map_err(js)?;
        let inner = device.create_pipeline_statistics_query().map_err(js)?;
        context.set_compute_shader(Some(&measured)).map_err(js)?;
        context.begin_pipeline_statistics(&outer).map_err(js)?;
        context.dispatch(renderer, [2, 1, 1]).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.begin_pipeline_statistics(&inner).map_err(js)?;
        deferred.set_compute_shader(Some(&measured)).map_err(js)?;
        deferred.dispatch_indirect(&args, 4).map_err(js)?;
        deferred.set_predication(Some(&empty), false).map_err(js)?;
        deferred.dispatch([5, 1, 1]).map_err(js)?;
        deferred.dispatch_indirect(&args, 4).map_err(js)?;
        deferred.end_pipeline_statistics(&inner).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        context.execute_command_list(renderer, &commands).map_err(js)?;
        context.end_pipeline_statistics(renderer, &outer).map_err(js)?;

        renderer.wait().await.map_err(js)?;
        for (query, cs_invocations) in [(&outer, 240), (&inner, 120)] {
            let actual = context.get_pipeline_statistics(query).map_err(js)?;
            let expected = PipelineStatistics { cs_invocations, ..Default::default() };
            if actual != Some(expected) {
                return Err(js(format!("Pipeline statistics: {actual:?}, expected {expected:?}")));
            }
        }
        Ok(())
    }

    pub async fn verify_d3d11_draw_statistics(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferUsage, Device, InputElement, PipelineStatistics, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(278)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &CountedOcclusionProbe(renderer));
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let geometry = device.create_geometry_shader(&modern_shader_bytes::tessellated_triangle_geometry_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic, semantic_index: 0, slot: 0, offset, format: VertexFormat::Float4,
            per_instance: false,
        };
        let layout = device.create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
            .map_err(js)?;
        let vertex_data = [
            [-0.875f32, 0.875, 0.5, 1., 0., 1., 0., 1.],
            [-0.375, 0.875, 0.5, 1., 0., 1., 0., 1.],
            [-0.875, 0.375, 0.5, 1., 0., 1., 0., 1.],
            [-0.875, 0.875, -0.25, 1., 0., 1., 0., 1.],
            [-0.375, 0.875, 0.5, 1., 0., 1., 0., 1.],
            [-0.875, 0.375, 0.5, 1., 0., 1., 0., 1.],
        ];
        let buffer = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&vertex_data) as u32,
            bind: BufferBind::VERTEX,
            usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&vertex_data))).map_err(js)?;
        let image = device.create_texture_2d(Texture2DDesc {
            width: 4, height: 4, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        }, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport {
            x: 0., y: 0., width: 4., height: 4., near: 0., far: 1.,
        })).map_err(js)?;

        let indices = [0u16, 1, 2, u16::MAX, 3, 4, 5];
        let index = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&indices) as u32,
            bind: BufferBind::INDEX,
            usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&indices))).map_err(js)?;
        context.set_index_buffer(Some(&index), IndexWidth::U16, 0).map_err(js)?;
        for (topology, indexed, geometry) in [
            (Assembly::Triangles, false, None),
            (Assembly::TriangleStrip, true, None),
            (Assembly::Triangles, false, Some(&geometry)),
            (Assembly::TriangleStrip, true, Some(&geometry)),
        ] {
            context.set_topology(Some(topology)).map_err(js)?;
            context.set_geometry_shader(geometry).map_err(js)?;
            let totals = device.create_pipeline_statistics_query().map_err(js)?;
            let covered = device.create_occlusion_query().map_err(js)?;
            context.begin_pipeline_statistics(&totals).map_err(js)?;
            context.begin_occlusion_query(&covered).map_err(js)?;
            if indexed {
                context.draw_indexed(renderer, 7, 0, 0).map_err(js)?;
            } else {
                context.draw(renderer, 6, 0).map_err(js)?;
            }
            context.end_occlusion_query(renderer, &covered).map_err(js)?;
            context.end_pipeline_statistics(renderer, &totals).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let expected = PipelineStatistics {
                ia_vertices: 6,
                ia_primitives: 2,
                vs_invocations: 6,
                gs_invocations: if geometry.is_some() { 2 } else { 0 },
                gs_primitives: if geometry.is_some() { 2 } else { 0 },
                clipping_invocations: 2,
                clipping_primitives: 3,
                ps_invocations: 2,
                ..Default::default()
            };
            let actual = context.get_pipeline_statistics(&totals).map_err(js)?;
            let samples = context.get_occlusion_query_data(&covered).map_err(js)?;
            if actual != Some(expected) || samples != Some(2) {
                return Err(js(format!("Measured {topology:?}: {actual:?}, occlusion {samples:?}, expected {expected:?}")));
            }
        }

        let blocked = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&blocked).map_err(js)?;
        context.end_occlusion_predicate(renderer, &blocked).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        for (factor, use_geometry, enabled) in [
            (1., false, true),
            (0., false, true),
            (1., true, true),
            (1., true, false),
        ] {
            let (hs, ds) = modern_shader_bytes::triangle_tessellation_shaders(factor);
            let hs = device.create_hull_shader(&hs).map_err(js)?;
            let ds = device.create_domain_shader(&ds).map_err(js)?;
            context.set_hull_shader(Some(&hs)).map_err(js)?;
            context.set_domain_shader(Some(&ds)).map_err(js)?;
            context.set_geometry_shader(use_geometry.then_some(&geometry)).map_err(js)?;
            context.set_predication((!enabled).then_some(&blocked), false).map_err(js)?;
            let query = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_pipeline_statistics(&query).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.end_pipeline_statistics(renderer, &query).map_err(js)?;
            context.set_predication(None, false).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let patches = u64::from(enabled);
            let visible = u64::from(enabled && factor != 0.);
            let geometry = u64::from(use_geometry) * visible;
            let expected = PipelineStatistics {
                ia_vertices: patches * 3,
                ia_primitives: patches,
                vs_invocations: patches * 3,
                gs_invocations: geometry,
                gs_primitives: geometry,
                clipping_invocations: visible,
                clipping_primitives: visible,
                ps_invocations: visible,
                hs_invocations: patches,
                ds_invocations: visible * 3,
                ..Default::default()
            };
            let actual = context.get_pipeline_statistics(&query).map_err(js)?;
            if actual != Some(expected) {
                return Err(js(format!("Measured tessellation factor {factor}, enabled={enabled}: {actual:?}, expected {expected:?}")));
            }
        }
        Ok(())
    }
}
