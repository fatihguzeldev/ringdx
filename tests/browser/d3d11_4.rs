#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_4(
        &mut self,
        maps: &js_sys::Function,
        completions: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, Error,
                MapMode,
            },
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(114)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let device = Device::new(adapter.clone(), renderer);
        let independent = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let peer = independent.immediate_context();
        let desc = BufferDesc {
            byte_width: 16,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let layout = BufferLayout::Structured { stride: 4 };
        let args = device
            .create_indirect_buffer(
                desc,
                Some(layout),
                Some(bytemuck::bytes_of(&[u32::MAX, 0, 1, 1])),
            )
            .map_err(js)?;
        let width = device
            .create_buffer_unordered_access_view(&args, 1..2)
            .map_err(js)?;
        let result = device
            .create_storage_buffer(desc, layout, None)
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
        let producer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(7))
            .map_err(js)?;
        let consumer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(13))
            .map_err(js)?;
        let value = (1 << 57) + 3;
        let fence = device.create_fence(0, 0).map_err(js)?;
        let other = independent.create_fence(0, 0).map_err(js)?;
        let count = |callback: &js_sys::Function| {
            callback
                .call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("missing queue counter"))
        };
        let before_maps = count(maps)?;
        let before_completions = count(completions)?;
        let before_reads = renderer.statistics().readbacks;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&width))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.signal(renderer, &fence, value).map_err(js)?;
        context.wait(&fence, value).map_err(js)?;
        context.set_compute_shader(Some(&consumer)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&output))
            .map_err(js)?;
        if context.dispatch_indirect(renderer, &args, 4) != Err(Error::WAS_STILL_DRAWING) {
            return Err(js("D3D11 dispatch overtook an unresolved fence"));
        }
        // An independent immediate context can signal at the same physical checkpoint.
        peer.signal(renderer, &other, 5).map_err(js)?;
        context.wait_ready().await.map_err(js)?;
        other.wait(5).map_err(js)?.wait().await.map_err(js)?;
        if fence.completed_value() != value || count(completions)? != before_completions + 1. {
            return Err(js("D3D11 signals did not share the producer checkpoint"));
        }
        context.dispatch_indirect(renderer, &args, 4).map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &result)
            .map_err(js)?;
        context.signal(renderer, &fence, 2).map_err(js)?;
        fence.wait(2).map_err(js)?.wait().await.map_err(js)?;
        // A smaller wait may already be satisfied by the old value. Wait on a fresh fence for the rewind.
        let end = device.create_fence(0, 0).map_err(js)?;
        context.signal(renderer, &end, 1).map_err(js)?;
        end.wait(1).map_err(js)?.wait().await.map_err(js)?;
        if fence.completed_value() != 2
            || count(completions)? != before_completions + 2.
            || renderer.statistics().readbacks != before_reads
            || count(maps)? != before_maps
        {
            return Err(js("D3D11 fence published early or read back indirect data"));
        }
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..4] != (7_u32 * 13).to_le_bytes() {
            return Err(js("D3D11 indirect dispatch ignored the GPU-produced count"));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn measure_d3d11_4(
        &mut self,
        fanout: u32,
        clock: &js_sys::Function,
        completions: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, Device},
            dxgi::{AdapterDesc, Factory},
        };
        use std::sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        };

        if !matches!(fanout, 1 | 16 | 1024) {
            return Err(js("unexpected D3D11 fence fanout"));
        }
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(114)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let device = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let buffer = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(js)?;
        let output = device
            .create_buffer_unordered_access_view(&buffer, 0..1)
            .map_err(js)?;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(1))
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&output))
            .map_err(js)?;
        let fence = device.create_fence(0, 0).map_err(js)?;
        let signals = Arc::new(AtomicU32::new(0));
        let count = signals.clone();
        let event = Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let now = || revision2_workload_time(clock);
        let callbacks = || revision2_workload_time(completions);
        let mut setup = 0.;
        let mut enqueue = [0.; 20];
        let mut stall = [0.; 20];
        let start_callbacks = callbacks()?;
        for batch in 0..20 {
            let first = batch as u64 * 50 + 1;
            let start = now()?;
            for value in first..first + 50 {
                for _ in 0..fanout {
                    fence
                        .set_event_on_completion(value, event.clone())
                        .map_err(js)?;
                }
            }
            setup += now()? - start;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            let start = now()?;
            for value in first..first + 50 {
                context.signal(renderer, &fence, value).map_err(js)?;
            }
            let submitted = now()?;
            fence
                .wait(first + 49)
                .map_err(js)?
                .wait()
                .await
                .map_err(js)?;
            stall[batch] = now()? - submitted;
            let before_waits = callbacks()?;
            let before_batches = renderer.statistics().batches;
            let start_waits = now()?;
            for value in first..first + 50 {
                context.wait(&fence, value).map_err(js)?;
            }
            enqueue[batch] = (submitted - start + now()? - start_waits) * 1000. / 50.;
            if before_waits != callbacks()? || renderer.statistics().batches != before_batches {
                return Err(js("A satisfied D3D11 Wait requested GPU work"));
            }
        }
        let requests = callbacks()? - start_callbacks;
        if signals.load(Ordering::Relaxed) != 1000 * fanout || requests != 20. {
            return Err(js(format!(
                "D3D11 fence fanout mismatch: {} events, {requests} markers",
                signals.load(Ordering::Relaxed)
            )));
        }
        enqueue.sort_unstable_by(f64::total_cmp);
        stall.sort_unstable_by(f64::total_cmp);
        Ok(vec![setup, enqueue[18], stall[18], requests])
    }
}
