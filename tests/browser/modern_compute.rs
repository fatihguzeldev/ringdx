#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_compute(&mut self) -> Result<(), JsValue> {
        use ringdx::direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
        };

        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &self.renderer);
        let context = device.immediate_context();
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader())
            .map_err(js)?;
        let initial = [777u32; 16];
        let output = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                Some(bytemuck::bytes_of(&initial)),
            )
            .map_err(js)?;
        let view = device
            .create_buffer_unordered_access_view(&output, 3..11)
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&view))
            .map_err(js)?;
        for _ in 0..3 {
            context
                .dispatch(&mut self.renderer, [3, 1, 1])
                .map_err(js)?;
        }
        let mut expected = initial;
        for (id, value) in expected[3..11].iter_mut().enumerate() {
            *value = id as u32 + 7;
        }
        let expected_bytes = bytemuck::bytes_of(&expected);
        let dest = device
            .create_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                Some(&[0xa5; 64]),
            )
            .map_err(js)?;
        context
            .copy_buffer_region_with_renderer(&mut self.renderer, &dest, 2, &output, 1..63)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(&mut self.renderer, &dest, MapMode::Read)
            .await
            .map_err(js)?;
        let contents = map.bytes().unwrap();
        if contents[..2] != [0xa5, 0xa5] || contents[2..] != expected_bytes[1..63] {
            return Err(js(format!(
                "D3D11 compute UAV and unaligned copy differed: {contents:?}"
            )));
        }
        map.unmap().map_err(js)?;

        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;
        context
            .dispatch(&mut self.renderer, [3, 1, 1])
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(&mut self.renderer, &dest, &output)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(&mut self.renderer, &dest, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap() != expected_bytes {
            return Err(js("D3D11 unbound UAV dispatch modified an earlier view"));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}
