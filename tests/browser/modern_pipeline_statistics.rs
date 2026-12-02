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
}
