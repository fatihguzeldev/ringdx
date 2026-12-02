#[wasm_bindgen]
impl Probe {
    pub async fn verify_dxgi_d3d11(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
        fail_next_allocation: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 73;
        self.renderer
            .register_present_window(window, canvas.clone())
            .map_err(js)?;
        let result = verify_dxgi_back_buffer(
            &mut self.renderer,
            window,
            &canvas,
            capture,
            fail_next_allocation,
        )
        .await;
        let result = match result {
            Ok(()) => {
                verify_dxgi_fullscreen_without_host(
                    &mut self.renderer,
                    window,
                    [canvas.width(), canvas.height()],
                )
                .await
            }
            Err(error) => Err(error),
        };
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        result.and(cleanup)
    }
}

async fn verify_dxgi_back_buffer(
    renderer: &mut Renderer,
    window: u64,
    canvas: &web_sys::HtmlCanvasElement,
    capture: &js_sys::Function,
    fail_next_allocation: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{direct3d11, dxgi};
    let extent = [canvas.width(), canvas.height()];
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(7)]).map_err(js)?;
    let device = direct3d11::Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let context = device.immediate_context();
    let before = renderer.statistics();
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width: extent[0],
                height: extent[1],
                format: PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Sequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent,
                },
            },
        )
        .await
        .map_err(js)?;
    let original_desc = chain.desc();
    let original_generation = chain.generation();
    let buffer = chain.get_buffer(0).map_err(js)?;
    let original_id = buffer.storage_id();
    let texture = device.texture_from_back_buffer(buffer).map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    drop(texture);
    let resize = dxgi::ResizeBuffers {
        width: 6,
        height: 3,
        format: None,
        buffer_count: 2,
    };

    context
        .clear_render_target_view(renderer, &view, [1.0, 0.25, 0.0, 1.0])
        .map_err(js)?;
    if !matches!(
        chain.resize_buffers(renderer, resize).await,
        Err(dxgi::Error::INVALID_CALL)
    ) || chain.desc() != original_desc
        || chain.generation() != original_generation
    {
        return Err(js("resize replaced a back buffer retained by a D3D11 view"));
    }
    let batches = renderer.statistics().batches;
    if chain
        .present(renderer, 0, dxgi::PRESENT_TEST)
        .await
        .map_err(js)?
        != dxgi::PresentStatus::Tested
        || chain.present_count() != 0
        || renderer.statistics().batches != batches
    {
        return Err(js(
            "DXGI test present changed frame state or flushed pending drawing",
        ));
    }
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(0.0))?;

    let mut deferred = device.create_deferred_context().map_err(js)?;
    deferred
        .clear_render_target_view(&view, [0.0, 0.5, 1.0, 1.0])
        .map_err(js)?;
    let commands = deferred.finish_command_list().map_err(js)?;
    drop(deferred);
    drop(view);
    if !matches!(
        chain.resize_buffers(renderer, resize).await,
        Err(dxgi::Error::INVALID_CALL)
    ) || chain.generation() != original_generation
    {
        return Err(js("resize ignored an unexecuted D3D11 command list"));
    }
    drop(commands);

    fail_next_allocation.call0(&JsValue::NULL)?;
    if !matches!(
        chain.resize_buffers(renderer, resize).await,
        Err(dxgi::Error::UNSUPPORTED)
    ) || chain.desc() != original_desc
        || chain.generation() != original_generation
        || chain.get_buffer(0).map_err(js)?.storage_id() != original_id
    {
        return Err(js("failed WebGPU preparation changed the back buffer set"));
    }
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(0.0))?;

    chain.resize_buffers(renderer, resize).await.map_err(js)?;
    let buffer = chain.get_buffer(0).map_err(js)?;
    let resized_id = buffer.storage_id();
    if chain.generation() == original_generation
        || resized_id == original_id
        || buffer.extent() != [resize.width, resize.height]
    {
        return Err(js("resize did not publish replacement storage"));
    }
    canvas.set_width(resize.width);
    canvas.set_height(resize.height);
    let texture = device.texture_from_back_buffer(buffer).map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0.0, 0.5, 1.0, 1.0])
        .map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(1.0))?;
    let rotated = chain.get_buffer(0).map_err(js)?;
    let rotated_id = rotated.storage_id();
    let rotated = device.texture_from_back_buffer(rotated).map_err(js)?;
    if rotated_id == resized_id
        || !matches!(view.resource(), direct3d11::TextureResource::Texture2D(resource) if resource.same_object(&rotated))
    {
        return Err(js(
            "present changed the view identity or did not rotate its backing",
        ));
    }

    context
        .clear_render_target_view(renderer, &view, [0.25, 1.0, 0.0, 1.0])
        .map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(2.0))?;

    let after = renderer.statistics();
    if after.readbacks != before.readbacks
        || after.texture_bytes_uploaded != before.texture_bytes_uploaded
    {
        return Err(js(
            "DXGI preparation or presentation staged back buffer bytes on the CPU",
        ));
    }
    Ok(())
}

async fn verify_dxgi_fullscreen_without_host(
    renderer: &mut Renderer,
    window: u64,
    extent: [u32; 2],
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::abi::{Export, Frame, Interface, Process, ReturnValue, SwapChainMethod},
        direct3d11::creation::{DRIVER_HARDWARE, SDK_VERSION},
        dxgi::{self, AdapterDesc, Factory},
        graphics::PointerWidth,
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
        let mut process = Process::new(factory);
        let mut host = FeatureLevelGuest {
            width,
            memory: [0; 256],
            interfaces: Vec::new(),
            window: Some((window, extent)),
        };
        let descriptor = 128;
        let words = [extent[0], extent[1], 60, 1, 28, 0, 0, 1, 0, 0x20, 2];
        for (index, word) in words.into_iter().enumerate() {
            let offset = descriptor + index * 4;
            host.memory[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        let (window_offset, pointer_size) = match width {
            PointerWidth::Bits32 => (44, 4),
            PointerWidth::Bits64 => (48, 8),
        };
        let handle = descriptor + window_offset;
        let tail = handle + pointer_size;
        host.memory[handle..tail].copy_from_slice(&window.to_le_bytes()[..pointer_size]);
        // Request exclusive fullscreen at creation.
        host.memory[tail + 4..tail + 8].copy_from_slice(&1u32.to_le_bytes());
        let words = [
            0,
            DRIVER_HARDWARE,
            0,
            0,
            0,
            0,
            SDK_VERSION,
            descriptor as u32,
            16,
            0,
            0,
            0,
        ];
        let frame = match width {
            PointerWidth::Bits32 => {
                host.memory[52..100].copy_from_slice(bytemuck::bytes_of(&words));
                Frame::X86 { stack_pointer: 48 }
            }
            PointerWidth::Bits64 => {
                for (index, value) in words[4..].iter().enumerate() {
                    let start = 40 + index * 8;
                    host.memory[start..start + 8].copy_from_slice(&u64::from(*value).to_le_bytes());
                }
                Frame::X64 {
                    stack_pointer: 0,
                    integer: [0, DRIVER_HARDWARE.into(), 0, 0],
                    xmm_low_word: [0; 4],
                }
            }
        };
        let creation = process
            .invoke_export(
                &mut host,
                renderer,
                Export::D3D11CreateDeviceAndSwapChain,
                frame,
            )
            .await
            .map_err(js)?;
        if creation.value != ReturnValue::HResult(0x087a0001) {
            return Err(js(format!(
                "exclusive DXGI creation did not fall back to windowed: {creation:?}"
            )));
        }
        let swap = host.pointer(16).map_err(js)?;
        process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::GetContainingOutput as u32,
                &[24],
            )
            .await
            .map_err(js)?;
        let target = host.pointer(24).map_err(js)?;
        if host.reference(target).map_err(js)?.interface() != Interface::DxgiOutput {
            return Err(js("DXGI window has no monitor identity"));
        }
        let status = process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::SetFullscreenState as u32,
                &[1, target],
            )
            .await;
        if status != Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into()) {
            return Err(js(format!(
                "a browser canvas claimed exclusive fullscreen: {status:?}"
            )));
        }
        process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::GetFullscreenState as u32,
                &[32, 40],
            )
            .await
            .map_err(js)?;
        if host.memory[32..36] != [0; 4] || host.pointer(40).map_err(js)? != 0 {
            return Err(js("failed fullscreen claim changed guest output state"));
        }
        let present = process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::Present as u32,
                &[0, dxgi::PRESENT_TEST.into()],
            )
            .await
            .map_err(js)?;
        if present != 0 {
            return Err(js(format!(
                "windowed test present returned {present:#x} after failed fullscreen"
            )));
        }
    }
    Ok(())
}
