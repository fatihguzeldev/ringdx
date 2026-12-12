#[wasm_bindgen]
impl Probe {
    pub async fn verify_shared_queues(
        &mut self,
        counters: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, QueueType, ResourceState},
            direct3d11::{Device, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::fence::{FenceBroker, GENERIC_ALL},
        };
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(12)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let d11 = Device::new_for_process(adapter.clone(), renderer, 7).map_err(js)?;
        let context = d11.immediate_context();
        let d12 = Devices::default()
            .create(7, adapter, renderer)
            .map_err(js)?;
        let queue = d12
            .create_command_queue(QueueType::Direct, 0, 1)
            .map_err(js)?;

        let broker = FenceBroker::default();
        let first = d11.create_fence(0, 1).map_err(js)?;
        let second = d12.create_fence(0, 1).map_err(js)?;
        let from_11 = first
            .create_shared_handle(&broker, GENERIC_ALL)
            .map_err(js)?;
        let from_12 = second
            .create_shared_handle(&broker, GENERIC_ALL)
            .map_err(js)?;
        let ready = d12
            .open_shared_fence(&broker, from_11.token())
            .map_err(js)?;
        let done = d11
            .open_shared_fence(&broker, from_12.token())
            .map_err(js)?;
        drop((from_11, from_12));

        let texture = d11
            .create_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::RENDER_TARGET,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let view = d11.create_render_target_view(&texture).map_err(js)?;
        let target = d12
            .create_render_target(2, 2, PixelFormat::Abgr8888, ResourceState::RENDER_TARGET)
            .map_err(js)?;
        let allocator = d12
            .create_command_allocator(QueueType::Direct)
            .map_err(js)?;
        let mut list = d12.create_command_list(0, &allocator).map_err(js)?;
        list.clear_render_target(&target, [0., 1., 0., 1.]);
        list.close().map_err(js)?;
        let counts = || -> Result<Vec<u32>, JsValue> {
            Ok(js_sys::Uint32Array::new(&counters.call0(&JsValue::UNDEFINED)?).to_vec())
        };
        let before = counts()?;
        for _ in 0..10_000 {
            queue.wait(&ready, 0).map_err(js)?;
            context.wait(&done, 0).map_err(js)?;
        }
        d12.submit(renderer).map_err(js)?;
        if counts()? != before {
            return Err(js("satisfied waits caused backend traffic"));
        }
        let value = (1 << 58) + 7;
        queue.wait(&ready, value).map_err(js)?;
        queue.execute_command_lists(&[&list]).map_err(js)?;
        queue.signal(&second, value + 1).map_err(js)?;
        drop(list);
        allocator.reset().map_err(js)?;
        d12.submit(renderer).map_err(js)?;
        if !d12.has_pending_work() || counts()? != before {
            return Err(js("blocked D3D12 work reached the physical queue"));
        }
        context
            .clear_render_target_view(renderer, &view, [1., 0., 0., 1.])
            .map_err(js)?;
        context.signal(renderer, &first, value).map_err(js)?;
        context.wait(&done, value + 1).map_err(js)?;
        d12.queue_progress().await.map_err(js)?;
        d12.submit(renderer).map_err(js)?;
        context.wait_ready().await.map_err(js)?;
        let after = counts()?;
        if done.completed_value() != value + 1
            || ready.completed_value() != value
            || d12.has_pending_work()
            || after[0] != before[0]
            || after[1] - before[1] != 2
            || after[2] - before[2] != 2
        {
            return Err(js(format!(
                "unexpected 11/12 fence values, maps, callbacks or submits: {before:?} -> {after:?}"
            )));
        }
        let pixels = target.read_pixels(renderer).await.map_err(js)?;
        if pixels != [0, 255, 0, 255].repeat(4) {
            return Err(js(format!("D3D12 clear after D3D11 fence: {pixels:?}")));
        }
        Ok(())
    }
}
