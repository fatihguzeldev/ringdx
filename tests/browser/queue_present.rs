#[wasm_bindgen]
impl Probe {
    pub async fn verify_queue_present(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, QueueType, ResourceState as State, Transition},
            dxcore,
            dxgi::{AdapterDesc, Factory, Output, ResizeBuffers, SwapChainDesc, SwapEffect},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(88)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let core = dxcore::Factory::new(&factory)
            .adapter_by_luid(88)
            .map_err(js)?;
        let device = Devices::default()
            .create(7, adapter.clone(), renderer)
            .map_err(js)?;
        let first = device
            .create_command_queue(QueueType::Direct, 0, 0)
            .map_err(js)?;
        let second = device
            .create_command_queue(QueueType::Direct, 0, 1)
            .map_err(js)?;
        let queues = [first.clone(), second, first];
        let format = PixelFormat::Abgr8888;
        let mut chain = factory
            .create_swap_chain_for_queue(
                &queues[0],
                renderer,
                SwapChainDesc {
                    width: 2,
                    height: 2,
                    format,
                    buffer_count: 2,
                    effect: SwapEffect::FlipSequential,
                    output: Output::Headless,
                },
            )
            .await
            .map_err(js)?;
        chain
            .resize_buffers1(
                renderer,
                ResizeBuffers {
                    width: 4,
                    height: 4,
                    buffer_count: 3,
                    format: None,
                },
                Some(&[0, 1, 0]),
                Some(&queues),
            )
            .await
            .map_err(js)?;
        let mut budget = [0; 32];
        core.query_state(7, 1, &[0; 8], &mut budget).map_err(js)?;
        let usage = adapter
            .query_video_memory_info(7, 0, 0)
            .map_err(js)?
            .current_usage;
        if usage != 3 * 4 * 4 * 4 || budget[8..16] != usage.to_le_bytes() {
            return Err(js("DXGI and DXCore disagreed on resized back buffer usage"));
        }
        let mut slots = [0; 3];
        let fence = device.create_fence(0, 0).map_err(js)?;
        let allocator = device
            .create_command_allocator(QueueType::Direct)
            .map_err(js)?;
        let image = Image::new(4, 4, format).map_err(js)?;
        for (index, color) in [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ]
        .into_iter()
        .enumerate()
        {
            let slot = index % 3;
            let queue = &queues[slot];
            if chain.current_back_buffer_index() != slot as u32
                || !chain.present_queue().is_some_and(|q| q.same_object(queue))
            {
                return Err(js("incorrect queue after flip"));
            }
            let view = chain.get_buffer(slot as u32).map_err(js)?;
            if index < 3 {
                slots[slot] = view.storage_id();
            } else if slots[slot] != view.storage_id() {
                return Err(js("rotating a swap chain replaced a back buffer"));
            }
            let target = device.texture_from_back_buffer(view).map_err(js)?;
            let mut list = device.create_command_list(0, &allocator).map_err(js)?;
            list.transition_texture(
                &target,
                State::PRESENT,
                State::RENDER_TARGET,
                Transition::Full,
            );
            list.clear_render_target(&target, color.map(|v| f32::from(v) / 255.));
            list.transition_texture(
                &target,
                State::RENDER_TARGET,
                State::PRESENT,
                Transition::Full,
            );
            list.close().map_err(js)?;
            queue.execute_command_lists(&[&list]).map_err(js)?;
            chain.present(renderer, 0, 0).await.map_err(js)?;
            let serial = index as u64 + 1;
            queue.signal(&fence, serial).map_err(js)?;
            device.submit(renderer).map_err(js)?;
            // No global idle wait. This queue's signal must cover the frame handoff.
            fence.wait(serial).map_err(js)?.wait().await.map_err(js)?;
            let frame = chain
                .offscreen_frame()
                .map_err(js)?
                .ok_or_else(|| js("signal before first frame"))?;
            if frame.serial() != serial {
                return Err(js("signal before presentation retired"));
            }
            frame.copy_to(renderer, &image).map_err(js)?;
            renderer.synchronize_image(&image).await.map_err(js)?;
            if !image
                .try_read(|bytes| bytes.chunks_exact(4).all(|p| p == color))
                .map_err(js)?
            {
                return Err(js(format!(
                    "unexpected presented pixels for frame {serial}"
                )));
            }
        }
        Ok(())
    }
}
