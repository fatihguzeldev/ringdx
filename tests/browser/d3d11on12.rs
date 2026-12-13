#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11on12(&mut self, counters: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, HeapType, QueueType, ResourceState as S, Transition},
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                TextureResource, on12::ResourceFlags,
            },
            dxgi::{AdapterDesc, Factory, Output, SwapChainDesc, SwapEffect},
            graphics::SignedRect,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(1112)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let native = Devices::default()
            .create(11, adapter.clone(), renderer)
            .map_err(js)?;
        let queue = native
            .create_command_queue(QueueType::Direct, 0, 0)
            .map_err(js)?;
        let device =
            Device::bind_on12(&native, renderer, std::slice::from_ref(&queue), 0).map_err(js)?;
        let ctx = device.immediate_context();
        let source = native
            .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
            .map_err(js)?;
        source
            .write(0, bytemuck::bytes_of(&[u32::MAX, 0, 1, 1]))
            .map_err(js)?;
        let args = native
            .create_buffer(HeapType::Default, 16, S::COMMON)
            .map_err(js)?;
        let allocator = native
            .create_command_allocator(QueueType::Direct)
            .map_err(js)?;
        let desc = BufferDesc {
            byte_width: 16,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let result = device
            .create_storage_buffer(desc, BufferLayout::Structured { stride: 4 }, None)
            .map_err(js)?;
        let output = device
            .create_buffer_unordered_access_view(&result, 0..1)
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let consumer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(13))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&consumer)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&output))
            .map_err(js)?;
        let maps = || -> Result<u32, JsValue> {
            Ok(js_sys::Uint32Array::new(&counters.call0(&JsValue::UNDEFINED)?).get_index(0))
        };
        let before = (maps()?, renderer.statistics().readbacks);
        let mut wrapped = None;
        for width in [3, 7] {
            let mut list = native.create_command_list(0, &allocator).map_err(js)?;
            list.copy_buffer_region(&args, 0, &source, 0, 16);
            list.transition_buffer(&args, S::COPY_DEST, S::UNORDERED_ACCESS, Transition::Full);
            let producer = native
                .create_compute_pipeline(&modern_shader_bytes::compute_store_raw_word(width))
                .map_err(js)?;
            let table = producer.create_table().map_err(js)?;
            table.write_uav(0, Some((&args, 4..8))).map_err(js)?;
            list.set_compute_table(&table);
            list.dispatch([1, 1, 1]);
            list.transition_buffer(
                &args,
                S::UNORDERED_ACCESS,
                S::INDIRECT_ARGUMENT,
                Transition::Full,
            );
            list.close().map_err(js)?;
            queue.execute_command_lists(&[&list]).map_err(js)?;
            native.submit(renderer).map_err(js)?;
            if wrapped.is_none() {
                wrapped = Some(
                    device
                        .create_wrapped_buffer(
                            &args,
                            ResourceFlags {
                                misc: 0x10,
                                ..Default::default()
                            },
                            S::INDIRECT_ARGUMENT,
                            S::COMMON,
                        )
                        .map_err(js)?,
                );
            }
            let indirect = wrapped.as_ref().unwrap();
            device
                .acquire_wrapped_resources(&[TextureResource::Buffer(indirect.clone())])
                .map_err(js)?;
            ctx.dispatch_indirect(renderer, indirect, 4).map_err(js)?;
            device.release_wrapped_resources(None).map_err(js)?;
            ctx.flush(renderer).map_err(js)?;
        }
        if before != (maps()?, renderer.statistics().readbacks) {
            return Err(js("On12 read the GPU-produced argument stream"));
        }
        ctx.copy_buffer_with_renderer(renderer, &staging, &result)
            .map_err(js)?;
        let map = ctx
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..4] != (10u32 * 13).to_le_bytes() {
            return Err(js("On12 did not observe both GPU indirect widths"));
        }
        map.unmap().map_err(js)?;

        // D3D11 renders all four samples of the existing D3D12 allocation.
        // D3D12 resolves that exact allocation after the release reaches Flush.
        let msaa = native
            .create_texture_2d([4, 4], PixelFormat::Abgr8888, 4, 1, S::COMMON)
            .map_err(js)?;
        let resolved = native
            .create_render_target(4, 4, PixelFormat::Abgr8888, S::RESOLVE_DEST)
            .map_err(js)?;
        let before = (maps()?, renderer.statistics().readbacks);
        let samples = device
            .create_wrapped_texture(
                &msaa,
                Default::default(),
                S::RENDER_TARGET,
                S::RESOLVE_SOURCE,
            )
            .map_err(js)?;
        let rtv = device.create_render_target_view(&samples).map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.])
            .map_err(js)?;
        device
            .release_wrapped_resources(Some(&[TextureResource::Texture2D(samples)]))
            .map_err(js)?;
        ctx.flush(renderer).map_err(js)?;
        let mut list = native.create_command_list(0, &allocator).map_err(js)?;
        list.resolve_subresource(&resolved, &msaa);
        list.close().map_err(js)?;
        queue.execute_command_lists(&[&list]).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        if before != (maps()?, renderer.statistics().readbacks)
            || resolved.read_pixels(renderer).await.map_err(js)? != [0, 0, 255, 255].repeat(16)
        {
            return Err(js("D3D11On12 four-sample color was lost during resolve"));
        }

        let mut chain = factory
            .create_swap_chain_for_queue(
                &queue,
                renderer,
                SwapChainDesc {
                    width: 4,
                    height: 4,
                    format: PixelFormat::Abgr8888,
                    buffer_count: 2,
                    effect: SwapEffect::FlipSequential,
                    output: Output::Headless,
                },
            )
            .await
            .map_err(js)?;
        let target = native
            .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
            .map_err(js)?;
        let mut list = native.create_command_list(0, &allocator).map_err(js)?;
        list.transition_texture(&target, S::PRESENT, S::RENDER_TARGET, Transition::Full);
        list.clear_render_target(&target, [0., 1., 0., 1.]);
        list.close().map_err(js)?;
        queue.execute_command_lists(&[&list]).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        let usage = || {
            adapter
                .query_video_memory_info(11, 0, 0)
                .map(|i| i.current_usage)
                .map_err(js)
        };
        let before = (
            usage()?,
            renderer.statistics().texture_bytes_uploaded,
            renderer.statistics().readbacks,
        );
        let color = device
            .create_wrapped_texture(&target, Default::default(), S::RENDER_TARGET, S::PRESENT)
            .map_err(js)?;
        let view = device.create_render_target_view(&color).map_err(js)?;
        let unwrapped = device
            .unwrap_underlying_resource(&color, &queue)
            .map_err(js)?;
        if !unwrapped.same_object(&target) || chain.present(renderer, 0, 0).await.is_ok() {
            return Err(js("checkout lost identity or permitted presentation"));
        }
        device.return_underlying_resource(&color, &[]).map_err(js)?;
        ctx.clear_render_target_rects(
            renderer,
            &view,
            [1., 0., 0., 1.],
            &[SignedRect::new(0, 0, 2, 4)],
        )
        .map_err(js)?;
        device.release_wrapped_resources(None).map_err(js)?;
        ctx.flush(renderer).map_err(js)?;
        if before
            != (
                usage()?,
                renderer.statistics().texture_bytes_uploaded,
                renderer.statistics().readbacks,
            )
        {
            return Err(js(
                "On12 duplicated or transferred its swap-chain allocation",
            ));
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        let done = native.create_fence(0, 0).map_err(js)?;
        queue.signal(&done, 1).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        done.wait(1).map_err(js)?.wait().await.map_err(js)?;
        let pixels = target.read_pixels(renderer).await.map_err(js)?;
        let row = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
        ]
        .concat();
        if pixels != row.repeat(4) {
            return Err(js(format!("On12 overlay pixels {pixels:?}")));
        }
        // Both interfaces submit to the same direct queue. Drain the browser
        // before each negative assertion so a slow callback cannot hide a bypass.
        use ringdx::graphics::fence::{FenceBroker, GENERIC_ALL};
        let broker = FenceBroker::default();
        let gate = native.create_fence(0, 1).map_err(js)?;
        let handle = gate
            .create_shared_handle(&broker, GENERIC_ALL)
            .map_err(js)?;
        let gate11 = device
            .open_shared_fence(&broker, handle.token())
            .map_err(js)?;
        drop(handle);
        let done11 = device.create_fence(0, 0).map_err(js)?;
        queue.wait(&gate, 3).map_err(js)?;
        ctx.signal(renderer, &done11, 17).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if done11.completed_value() != 0 {
            return Err(js("11On12 signal passed a native wait"));
        }
        gate.signal(3).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        done11.wait(17).map_err(js)?.wait().await.map_err(js)?;

        ctx.wait(&gate11, 5).map_err(js)?;
        ctx.wait(&gate11, 4).map_err(js)?;
        queue.signal(&done, 23).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if done.completed_value() != 1 {
            return Err(js("native signal passed an 11On12 wait"));
        }
        gate.signal(5).map_err(js)?;
        ctx.wait_ready().await.map_err(js)?;
        native.submit(renderer).map_err(js)?;
        done.wait(23).map_err(js)?.wait().await.map_err(js)?;
        Ok(())
    }

    pub fn measure_d3d11on12(
        &mut self,
        clock: &js_sys::Function,
        iterations: u32,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, ResourceState as S},
            direct3d11::{Device, TextureResource},
            dxgi::{AdapterDesc, Factory},
        };
        if !matches!(iterations, 1000 | 10_000) {
            return Err(js("invalid On12 iterations"));
        }
        let now = || {
            clock
                .call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(1112)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let native = Devices::default()
            .create(11, adapter, renderer)
            .map_err(js)?;
        let device = Device::bind_on12(&native, renderer, &[], 0).map_err(js)?;
        let ctx = device.immediate_context();
        let target = native
            .create_render_target(64, 64, PixelFormat::Abgr8888, S::COMMON)
            .map_err(js)?;
        let texture = device
            .create_wrapped_texture(&target, Default::default(), S::RENDER_TARGET, S::PRESENT)
            .map_err(js)?;
        let view = device.create_render_target_view(&texture).map_err(js)?;
        let resources = [TextureResource::Texture2D(texture)];
        let mut samples = Vec::with_capacity(100);
        let start = now()?;
        for _ in 0..100 {
            let begin = now()?;
            for _ in 0..iterations / 100 {
                device.acquire_wrapped_resources(&resources).map_err(js)?;
                device
                    .release_wrapped_resources(Some(&resources))
                    .map_err(js)?;
            }
            samples.push((now()? - begin) * 100_000. / f64::from(iterations));
        }
        let total = now()? - start;
        samples.sort_by(f64::total_cmp);
        let mut result = vec![total, samples[94]];
        for _ in 0..2 {
            let begin = now()?;
            device.acquire_wrapped_resources(&resources).map_err(js)?;
            ctx.clear_render_target_view(renderer, &view, [1., 0., 0., 1.])
                .map_err(js)?;
            device
                .release_wrapped_resources(Some(&resources))
                .map_err(js)?;
            ctx.flush(renderer).map_err(js)?;
            result.push(now()? - begin);
        }
        Ok(result)
    }
}
