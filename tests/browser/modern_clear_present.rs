#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d11_clear_views(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        clock: &js_sys::Function,
        phase: &js_sys::Function,
        inspect: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{DeviceMethod, Interface, Process, SwapChainMethod},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let extent = [canvas.width(), canvas.height()];
        let renderer = &mut self.renderer;
        let window = 311u64;
        renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = async {
            let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
            let mut process = Process::new(factory);
            let mut host = FeatureLevelGuest {
                width: PointerWidth::Bits64,
                memory: [0; 2048],
                interfaces: Vec::new(),
                window: Some((window, extent)),
            };
            host.words(128, &[extent[0], extent[1], 60, 1, 28, 0, 0, 1, 0, 0x20, 1]);
            host.memory[176..184].copy_from_slice(&window.to_le_bytes());
            host.words(184, &[1, 1, 0]);
            process
                .d3d11_create_device_and_swap_chain(
                    &mut host,
                    renderer,
                    [
                        0,
                        u64::from(DRIVER_HARDWARE),
                        0,
                        0,
                        0,
                        0,
                        u64::from(SDK_VERSION),
                        128,
                        16,
                        24,
                        0,
                        32,
                    ],
                )
                .await
                .map_err(js)?;
            let swap = host.pointer(16).map_err(js)?;
            let device = host.pointer(24).map_err(js)?;
            let context = host.pointer(32).map_err(js)?;
            host.memory[208..224].copy_from_slice(&Interface::Texture2D.iid());
            host.memory[224..240].copy_from_slice(&Interface::DeviceContext1.iid());
            process
                .invoke(&mut host, renderer, context, 0, &[224, 40])
                .await
                .map_err(js)?;
            let context = host.pointer(40).map_err(js)?;
            host.words(272, &[0, 0, extent[0] / 2, extent[1] / 2]);

            let mut samples = Vec::with_capacity(512);
            let start = || revision_clock(clock);
            for mode in 2..4 {
                process
                    .invoke(
                        &mut host,
                        renderer,
                        swap,
                        SwapChainMethod::GetBuffer as u32,
                        &[0, 208, 48],
                    )
                    .await
                    .map_err(js)?;
                let back = host.pointer(48).map_err(js)?;
                process
                    .invoke(
                        &mut host,
                        renderer,
                        device,
                        DeviceMethod::CreateRenderTargetView as u32,
                        &[back, 0, 56],
                    )
                    .await
                    .map_err(js)?;
                let view = host.pointer(56).map_err(js)?;
                let region = if mode == 2 { [0, 0] } else { [272, 1] };
                let clear = [view, 256, region[0], region[1]];
                host.words(256, &[0, 1.0f32.to_bits(), 0, 1.0f32.to_bits()]);
                process
                    .invoke(&mut host, renderer, context, 132, &clear)
                    .await
                    .map_err(js)?;
                host.words(256, &[0, 0, 1.0f32.to_bits(), 1.0f32.to_bits()]);
                process
                    .invoke(&mut host, renderer, context, 132, &[view, 256, 0, 0])
                    .await
                    .map_err(js)?;
                renderer.wait().await.map_err(js)?;
                let before = renderer.statistics();
                phase.call1(&JsValue::NULL, &JsValue::from(mode))?;
                for frame in 0..256 {
                    let bright = 1.0f32.to_bits();
                    let color = if frame % 2 == 0 {
                        [bright, 0, 0, bright]
                    } else {
                        [0, bright, 0, bright]
                    };
                    host.words(256, &color);
                    let timestamp = start()?;
                    process
                        .invoke(&mut host, renderer, context, 132, &clear)
                        .await
                        .map_err(js)?;
                    samples.push((start()? - timestamp) * 1e3);
                }
                renderer.wait().await.map_err(js)?;
                phase.call1(&JsValue::NULL, &JsValue::from(-1))?;
                if renderer.statistics().readbacks != before.readbacks {
                    return Err(js("ClearView read back before explicit output observation"));
                }
                process
                    .invoke(
                        &mut host,
                        renderer,
                        swap,
                        SwapChainMethod::Present as u32,
                        &[0, 0],
                    )
                    .await
                    .map_err(js)?;
                inspect.call1(&JsValue::NULL, &JsValue::from(mode))?;
                process
                    .invoke(&mut host, renderer, view, 2, &[])
                    .await
                    .map_err(js)?;
                process
                    .invoke(&mut host, renderer, back, 2, &[])
                    .await
                    .map_err(js)?;
            }
            Ok(samples)
        }
        .await;
        let retired = renderer.unregister_present_window(window).map_err(js);
        result.and_then(|samples| retired.map(|()| samples))
    }

    pub async fn measure_d3d11_shared_present(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        clock: &js_sys::Function,
        phase: &js_sys::Function,
        inspect: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{Device, SharedTextures, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory, Output, SwapChainDesc, SwapEffect},
        };
        let extent = [canvas.width(), canvas.height()];
        let renderer = &mut self.renderer;
        let window = 312u64;
        renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = async {
            let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
            let adapter = factory.enum_adapter(0).map_err(js)?;
            let producer = Device::new(adapter.clone(), renderer);
            let consumer = Device::new(adapter, renderer);
            let write = producer.immediate_context();
            let read = consumer.immediate_context();
            let desc = Texture2DDesc {
                width: extent[0],
                height: extent[1],
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            };
            let shares = SharedTextures::default();
            let mut source = producer.create_texture_2d(desc, None).map_err(js)?;
            shares.export_keyed(&mut source).map_err(js)?;
            let alias = shares
                .open(&consumer, source.shared_token().unwrap())
                .map_err(js)?
                .unwrap();
            let (give, take) = (source.keyed_mutex().unwrap(), alias.keyed_mutex().unwrap());
            let view = producer.create_render_target_view(&source).map_err(js)?;
            let mut chain = factory
                .create_swap_chain(
                    consumer.dxgi_device(),
                    renderer,
                    SwapChainDesc {
                        width: extent[0],
                        height: extent[1],
                        format: desc.format,
                        buffer_count: 1,
                        effect: SwapEffect::Sequential,
                        output: Output::Window {
                            handle: window,
                            extent,
                        },
                    },
                )
                .await
                .map_err(js)?;
            let back = consumer
                .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
                .map_err(js)?;
            let mut samples = Vec::with_capacity(64);
            let mut readbacks = 0;
            for frame in 0..36 {
                if frame == 4 {
                    readbacks = renderer.statistics().readbacks;
                    phase.call1(&JsValue::NULL, &JsValue::from(4))?;
                }
                let start = revision_clock(clock)?;
                give.try_acquire(0).map_err(js)?;
                let color = if frame % 2 == 0 {
                    [1., 0., 0., 1.]
                } else {
                    [0., 1., 0., 1.]
                };
                write
                    .clear_render_target_view(renderer, &view, color)
                    .map_err(js)?;
                give.release(renderer, 1).map_err(js)?;
                take.try_acquire(1).map_err(js)?;
                read.copy_texture_2d(renderer, &back, &alias).map_err(js)?;
                take.release(renderer, 0).map_err(js)?;
                chain.present(renderer, 0, 0).await.map_err(js)?;
                let accepted = revision_clock(clock)?;
                renderer.wait().await.map_err(js)?;
                if frame >= 4 {
                    samples.extend([accepted - start, revision_clock(clock)? - start]);
                }
            }
            phase.call1(&JsValue::NULL, &JsValue::from(-1))?;
            if renderer.statistics().readbacks != readbacks {
                return Err(js(
                    "Shared texture presentation mapped the producer or destination",
                ));
            }
            inspect.call1(&JsValue::NULL, &JsValue::from(4))?;
            Ok(samples)
        }
        .await;
        let retired = renderer.unregister_present_window(window).map_err(js);
        result.and_then(|samples| retired.map(|()| samples))
    }
}

fn revision_clock(clock: &js_sys::Function) -> Result<f64, JsValue> {
    clock
        .call0(&JsValue::NULL)?
        .as_f64()
        .ok_or_else(|| js("Invalid D3D11 benchmark clock"))
}
