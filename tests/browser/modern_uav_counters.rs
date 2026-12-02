#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_uav_counters(&mut self) -> Result<(), JsValue> {
        use ringdx::direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, Error, MapMode,
            UavCounter,
        };

        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let append = device
            .create_compute_shader(&modern_shader_bytes::compute_counter_shader(false, false))
            .map_err(js)?;
        let consume = device
            .create_compute_shader(&modern_shader_bytes::compute_counter_shader(false, true))
            .map_err(js)?;
        let count = device
            .create_compute_shader(&modern_shader_bytes::compute_counter_shader(true, false))
            .map_err(js)?;
        let desc = BufferDesc {
            byte_width: 32,
            usage: BufferUsage::Default,
            bind: BufferBind::UNORDERED_ACCESS,
        };
        let buffer = device
            .create_storage_buffer(
                desc,
                BufferLayout::Structured { stride: 4 },
                Some(bytemuck::bytes_of(&[77u32; 8])),
            )
            .map_err(js)?;
        let output = device
            .create_storage_buffer(desc, BufferLayout::Structured { stride: 4 }, None)
            .map_err(js)?;
        let initial = [99u32; 8];
        let staging = || {
            device
                .create_buffer(
                    BufferDesc {
                        bind: BufferBind(0),
                        usage: BufferUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    Some(bytemuck::bytes_of(&initial)),
                )
                .map_err(js)
        };
        let counters = staging()?;
        let contents = staging()?;
        let consumed = staging()?;
        let primary = device
            .create_buffer_unordered_access_view_with_counter(&buffer, 1..7, UavCounter::Append)
            .map_err(js)?;
        let independent = device
            .create_buffer_unordered_access_view_with_counter(&buffer, 1..7, UavCounter::Append)
            .map_err(js)?;
        let ordered = device
            .create_buffer_unordered_access_view_with_counter(&buffer, 1..7, UavCounter::Counter)
            .map_err(js)?;
        let plain = device
            .create_buffer_unordered_access_view(&output, 0..8)
            .map_err(js)?;
        if context.copy_structure_count(renderer, &counters, 0, &plain)
            != Err(Error::INVALID_ARGUMENT)
            || context.copy_structure_count(renderer, &counters, 1, &primary)
                != Err(Error::INVALID_ARGUMENT)
        {
            return Err(js(
                "CopyStructureCount accepted an invalid view or unaligned offset",
            ));
        }
        context.set_compute_shader(Some(&append)).map_err(js)?;
        context
            .set_compute_unordered_access_view_with_initial_count(0, Some(&primary), 2)
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;
        context
            .set_compute_unordered_access_view_with_initial_count(0, Some(&primary), u32::MAX)
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 4, &primary)
            .map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 8, &independent)
            .map_err(js)?;

        context.set_compute_shader(Some(&consume)).map_err(js)?;
        context
            .set_compute_unordered_access_view(1, Some(&plain))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 12, &primary)
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &contents, &buffer)
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &consumed, &output)
            .map_err(js)?;

        context.set_compute_shader(Some(&count)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&primary))
            .map_err(js)?;
        if context.dispatch(renderer, [1, 1, 1]) != Err(Error::INVALID_CALL) {
            return Err(js(
                "order-preserving counter shader accepted an append view",
            ));
        }
        context
            .set_compute_unordered_access_view_with_initial_count(0, Some(&ordered), u32::MAX - 1)
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 16, &ordered)
            .map_err(js)?;

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_compute_shader(Some(&append)).map_err(js)?;
        deferred
            .set_compute_unordered_access_view_with_initial_count(0, Some(&primary), 0)
            .map_err(js)?;
        deferred.dispatch([1, 1, 1]).map_err(js)?;
        deferred
            .copy_structure_count(&counters, 20, &primary)
            .map_err(js)?;
        let list = deferred.finish_command_list().map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 24, &primary)
            .map_err(js)?;
        for _ in 0..2 {
            context.execute_command_list(renderer, &list).map_err(js)?;
        }

        let structured = device
            .create_storage_buffer(
                desc,
                BufferLayout::Structured { stride: 8 },
                Some(bytemuck::bytes_of(&[55u32; 8])),
            )
            .map_err(js)?;
        let structured_view = device
            .create_buffer_unordered_access_view_with_counter(
                &structured,
                1..3,
                UavCounter::Counter,
            )
            .map_err(js)?;
        let raw = device
            .create_storage_buffer(
                desc,
                BufferLayout::Raw,
                Some(bytemuck::bytes_of(&[66u32; 8])),
            )
            .map_err(js)?;
        let raw_view = device
            .create_buffer_unordered_access_view(&raw, 4..7)
            .map_err(js)?;
        let cleared = staging()?;
        let raw_result = staging()?;
        let preserved_count = staging()?;
        let marker = 0x7fc0dead;
        context
            .set_compute_unordered_access_view_with_initial_count(1, Some(&structured_view), 19)
            .map_err(js)?;
        context
            .clear_unordered_access_view_uint(renderer, &structured_view, [marker, 1, 2, 3])
            .map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred
            .clear_unordered_access_view_uint(&raw_view, [12, 13, 14, 15])
            .map_err(js)?;
        let list = deferred.finish_command_list().map_err(js)?;
        context.execute_command_list(renderer, &list).map_err(js)?;

        let no_pixels = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&no_pixels).map_err(js)?;
        context
            .end_occlusion_predicate(renderer, &no_pixels)
            .map_err(js)?;
        context
            .set_predication(Some(&no_pixels), false)
            .map_err(js)?;
        context.set_compute_shader(Some(&append)).map_err(js)?;
        context
            .set_compute_unordered_access_view_with_initial_count(0, Some(&primary), 5)
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 0, &primary)
            .map_err(js)?;
        context.set_predication(None, false).map_err(js)?;
        context
            .copy_structure_count(renderer, &counters, 28, &primary)
            .map_err(js)?;

        context
            .copy_buffer_with_renderer(renderer, &cleared, &structured)
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &raw_result, &raw)
            .map_err(js)?;
        context
            .copy_structure_count(renderer, &preserved_count, 0, &structured_view)
            .map_err(js)?;

        for (buffer, expected) in [
            (&counters, [99u32, 4, 0, 3, 0, 1, 3, 5]),
            (&contents, [77, 77, 77, 42, 42, 77, 77, 77]),
            (&consumed, [42, 0, 0, 0, 0, 0, 0, 0]),
            (&cleared, [55, 55, marker, marker, marker, marker, 55, 55]),
            (&raw_result, [66, 66, 66, 66, 12, 12, 12, 66]),
            (&preserved_count, [19, 99, 99, 99, 99, 99, 99, 99]),
        ] {
            let mapping = context
                .map_buffer_with_renderer(renderer, buffer, MapMode::Read)
                .await
                .map_err(js)?;
            if mapping.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "D3D11 UAV counter bytes differed: {:?}, expected {expected:?}",
                    mapping.bytes()
                )));
            }
            mapping.unmap().map_err(js)?;
        }
        Ok(())
    }
}
