#[wasm_bindgen]
impl Probe {
    pub async fn verify_dxgi_waitable(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        hold: &js_sys::Function,
        release: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 1714;
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result =
            verify_dxgi_waitable_retirement(&mut self.renderer, window, hold, release).await;
        let retired = self.renderer.unregister_present_window(window).map_err(js);
        result.and(retired)
    }

    pub async fn measure_dxgi_waitable(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        latency: u32,
        frames: u32,
        mark: &js_sys::Function,
        drained: js_sys::Promise,
    ) -> Result<(), JsValue> {
        let renderer = &mut self.renderer;
        let window = 1715;
        let extent = [canvas.width(), canvas.height()];
        renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let measurement = async {
            let (mut chain, event) = browser_waitable_chain(renderer, window, extent, (latency + 1).max(3)).await?;
            chain.set_maximum_frame_latency(latency).map_err(js)?;
            let baseline = renderer.statistics().readbacks;
            for frame in 0..frames {
                let phase = |phase: u8| {
                    mark.call2(
                        &JsValue::UNDEFINED,
                        &JsValue::from(frame),
                        &JsValue::from(phase),
                    )
                };
                phase(0)?;
                event.wait().await.map_err(js)?;
                phase(1)?;
                if chain.present(renderer, 1, 0).await.map_err(js)?
                    != ringdx::dxgi::PresentStatus::Presented
                {
                    return Err(js("DXGI waitable benchmark did not accept a frame"));
                }
                phase(2)?;
            }
            wasm_bindgen_futures::JsFuture::from(drained).await?;
            if renderer.statistics().readbacks != baseline {
                return Err(js("DXGI waitable benchmark performed a hidden readback"));
            }
            Ok(())
        }
        .await;
        let cleanup = renderer.unregister_present_window(window).map_err(js);
        measurement.and(cleanup)
    }

    pub async fn verify_dxgi_media(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 1713;
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = verify_dxgi_decode(&mut self.renderer, window, capture, maps).await;
        let retired = self.renderer.unregister_present_window(window).map_err(js);
        result.and(retired)
    }
}

async fn verify_dxgi_decode(
    renderer: &mut Renderer,
    window: u64,
    capture: &js_sys::Function,
    maps: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        dxgi,
        graphics::{Clear, Image, Rect, Renderer as _, SignedRect, TypedFormat},
    };

    struct Surface(u64);
    impl dxgi::CoreWindowLease for Surface {
        fn window(&self) -> u64 {
            self.0
        }
    }

    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(7)]).map_err(js)?;
    let device = dxgi::Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let map_count = maps.call0(&JsValue::UNDEFINED)?;
    let initial = renderer.statistics();
    let luma = Image::new(4, 2, PixelFormat::R8Unorm).map_err(js)?;
    let chroma = Image::new(2, 1, PixelFormat::Rg8Unorm).map_err(js)?;
    renderer
        .clear(Clear {
            target: &luma,
            depth: None,
            rects: &[],
            color: Some([16.0 / 255.0, 0.0, 0.0, 1.0]),
            z: None,
            stencil: None,
        })
        .map_err(js)?;
    renderer
        .clear(Clear {
            target: &luma,
            depth: None,
            rects: &[Rect {
                left: 2,
                top: 0,
                right: 3,
                bottom: 2,
            }],
            color: Some([235.0 / 255.0, 0.0, 0.0, 1.0]),
            z: None,
            stencil: None,
        })
        .map_err(js)?;
    renderer
        .clear(Clear {
            target: &chroma,
            depth: None,
            rects: &[],
            color: Some([128.0 / 255.0, 128.0 / 255.0, 0.0, 1.0]),
            z: None,
            stencil: None,
        })
        .map_err(js)?;
    renderer.submit_pending().map_err(js)?;

    let buffers = dxgi::DecodeBuffers::new(
        device.clone(),
        vec![dxgi::DecodedFrame {
            luma,
            chroma,
            chroma_siting: [0.0, 0.5],
        }],
    )
    .map_err(js)?;
    let mut chain = dxgi::DecodeSwapChain::new(
        &factory,
        device.clone(),
        renderer,
        buffers.clone(),
        Box::new(Surface(window)),
        None,
        0,
    )
    .map_err(js)?;
    chain.set_source(SignedRect::new(1, 0, 3, 2)).map_err(js)?;
    chain.set_target(SignedRect::new(1, 0, 3, 2)).map_err(js)?;
    chain.present(renderer, 0, 1, 0).await.map_err(js)?;
    if buffers.frame_reusable(0).map_err(js)? {
        return Err(js(
            "DXGI decoder reused a slice before handoff and GPU retirement",
        ));
    }
    chain.set_color_space(0).map_err(js)?;
    chain.set_target(SignedRect::new(0, 1, 2, 2)).map_err(js)?;
    chain.set_extent([2, 2]).map_err(js)?;
    wait_for_flip_canvas(renderer, window).await?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(0.))?;
    if !buffers.frame_reusable(0).map_err(js)? {
        return Err(js("DXGI decoder slice stayed pinned after GPU retirement"));
    }
    chain.present(renderer, 0, 1, 0).await.map_err(js)?;
    wait_for_flip_canvas(renderer, window).await?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(1.))?;
    drop(chain);

    if renderer.statistics().texture_bytes_uploaded != initial.texture_bytes_uploaded {
        return Err(js(
            "DXGI NV12 compositor uploaded its GPU-produced planes from the CPU",
        ));
    }

    let p010 = |format, width, height, pitch, codes: &[u16]| {
        let bytes = codes
            .iter()
            .flat_map(|code| (code << 6).to_le_bytes())
            .collect();
        Image::from_bytes(width, height, PixelFormat::Typed(format), pitch, bytes).map_err(js)
    };
    let buffers = dxgi::DecodeBuffers::new(
        device.clone(),
        vec![dxgi::DecodedFrame {
            luma: p010(TypedFormat::R16Unorm, 2, 2, 4, &[502; 4])?,
            chroma: p010(TypedFormat::Rg16Unorm, 1, 1, 4, &[512, 960])?,
            chroma_siting: [0.5, 0.5],
        }],
    )
    .map_err(js)?;
    let mut chain = dxgi::DecodeSwapChain::new(
        &factory,
        device,
        renderer,
        buffers,
        Box::new(Surface(window)),
        None,
        0,
    )
    .map_err(js)?;
    chain.present(renderer, 0, 1, 0).await.map_err(js)?;
    wait_for_flip_canvas(renderer, window).await?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(2.))?;
    verify_dxgi_crop_and_matrix(renderer, window, capture).await?;
    if renderer.statistics().readbacks != initial.readbacks
        || maps.call0(&JsValue::UNDEFINED)? != map_count
    {
        return Err(js("DXGI media compositor performed a GPU-to-CPU readback"));
    }
    Ok(())
}

async fn verify_dxgi_crop_and_matrix(
    renderer: &mut Renderer,
    window: u64,
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::graphics::{FlipPresentation, Image, PresentationTransform, Renderer as _};

    let bytes = [10, 20, 30, 40, 50, 60, 70, 80].map(|value| [value, value, value, 255]);
    let image = Image::from_bytes(
        4,
        2,
        PixelFormat::Abgr8888,
        16,
        bytes.as_flattened().to_vec(),
    )
    .map_err(js)?;
    let presentation = |layout, alpha| FlipPresentation {
        interval: 1,
        restart: false,
        rotation: 0,
        gamma: None,
        layout,
        alpha,
        background: [5.0 / 255.0, 0.0, 0.0, 1.0],
        scaling: 0,
        restricted_output: None,
        statistics: None,
        window_lease: None,
        surface_lease: None,
    };
    let layouts = [
        PresentationTransform {
            source_extent: [2, 2],
            scale: [0.5, 0.5],
            offset: [1.0, 1.0],
        },
        PresentationTransform::default(),
    ];
    for (index, layout) in layouts.into_iter().enumerate() {
        renderer
            .with_present_window(window, 0, |renderer| {
                renderer.present_flip_image(&image, presentation(layout, 3))
            })
            .map_err(js)?;
        wait_for_flip_canvas(renderer, window).await?;
        capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64((index + 3) as f64))?;
    }
    let rgba = Image::from_bytes(4, 2, PixelFormat::Abgr8888, 16, [255, 0, 0, 128].repeat(8))
        .map_err(js)?;
    renderer
        .with_present_window(window, 0, |renderer| {
            renderer.validate_flip_target(2)?;
            renderer.present_flip_image(&rgba, presentation(PresentationTransform::default(), 2))
        })
        .map_err(js)?;
    wait_for_flip_canvas(renderer, window).await?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(5.))?;

    // Each linear input maps to the matching sRGB byte. Scale to the full
    // canvas and apply a non-identity red gamma ramp with straight alpha.
    let gamma = std::rc::Rc::new(std::array::from_fn(|channel| {
        std::array::from_fn(|i| (if channel == 0 { 255 - i } else { i }) as u16 * 257)
    }));
    let linear: Vec<_> = [0.25f32, 0.5, 1., 0.5, 0.5, 0.25, 0., 0.5].into_iter()
        .flat_map(|v| half::f16::from_f32(v).to_le_bytes()).collect();
    for (i, (width, format, bytes)) in [
        (2, PixelFormat::Typed(ringdx::graphics::TypedFormat::Rgba16Float), linear),
        (2, PixelFormat::Abgr8888Srgb, vec![137,188,255,128,188,137,0,128]),
        (1, PixelFormat::Abgr8888, vec![255,0,0,128]),
    ].into_iter().enumerate() {
        let image = Image::from_bytes(width, 1, format, bytes.len() as u32, bytes).map_err(js)?;
        let mut frame = presentation(PresentationTransform::default(), 2);
        frame.gamma = Some(&gamma);
        frame.rotation = if i == 2 {2} else {1};
        renderer.with_present_window(window,0,|r|r.present_flip_image(&image, frame)).map_err(js)?;
        wait_for_flip_canvas(renderer,window).await?;
        capture.call1(&JsValue::UNDEFINED,&JsValue::from_f64(6. + i as f64))?;
    }
    Ok(())
}

async fn verify_dxgi_waitable_retirement(
    renderer: &mut Renderer,
    window: u64,
    hold: &js_sys::Function,
    release: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::dxgi;
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Waker},
    };

    let (mut chain, guest_handle) = browser_waitable_chain(renderer, window, [4, 2], 3).await?;
    let mut initial = pin!(guest_handle.wait());
    if !matches!(
        initial
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        std::task::Poll::Ready(Ok(()))
    ) {
        return Err(js(
            "DXGI waitable frame credit was missing before the first frame",
        ));
    }
    let mut first = pin!(guest_handle.wait());
    let mut second = pin!(guest_handle.wait());
    if !first
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
        || !second
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    {
        return Err(js(
            "DXGI initial frame credit signaled more than one waiter",
        ));
    }

    hold.call0(&JsValue::UNDEFINED)?;
    chain.present(renderer, 1, 0).await.map_err(js)?;
    let composed = renderer
        .with_present_window(window, 0, |renderer| renderer.next_display_refresh(2))
        .map_err(js)?
        .ok_or_else(|| js("DXGI waitable fixture lost its compositor clock"))?;
    composed.wait().await;
    if !first
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
        || !second
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    {
        return Err(js(
            "DXGI waitable event signaled before its WebGPU queue receipt",
        ));
    }
    if chain.present(renderer, 1, dxgi::PRESENT_DO_NOT_WAIT).await
        != Err(dxgi::Error::WAS_STILL_DRAWING)
    {
        return Err(js("DXGI accepted another waitable frame before retirement"));
    }
    release.call0(&JsValue::UNDEFINED)?;

    first.await.map_err(js)?;
    if !second
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
    {
        return Err(js("DXGI retirement signaled more than one waiter"));
    }
    chain.present(renderer, 1, 0).await.map_err(js)?;
    second.await.map_err(js)?;
    Ok(())
}

async fn browser_waitable_chain(
    renderer: &mut Renderer,
    window: u64,
    [width, height]: [u32; 2],
    buffer_count: u32,
) -> Result<(ringdx::dxgi::SwapChain, ringdx::dxgi::FrameLatencyEvent), JsValue> {
    use ringdx::dxgi;
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(7)]).map_err(js)?;
    let device = dxgi::Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let chain = factory
        .create_waitable_swap_chain(
            &device,
            renderer,
            dxgi::SwapChainDesc {
                width,
                height,
                format: PixelFormat::Abgr8888,
                buffer_count,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent: [width, height],
                },
            },
        )
        .await
        .map_err(js)?;
    let event = chain
        .frame_latency_event()
        .ok_or_else(|| js("DXGI waitable chain did not export an event"))?
        .clone();
    Ok((chain, event))
}
