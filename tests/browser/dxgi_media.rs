#[wasm_bindgen]
impl Probe {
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
    if renderer.statistics().readbacks != initial.readbacks
        || maps.call0(&JsValue::UNDEFINED)? != map_count
    {
        return Err(js("DXGI media compositor performed a GPU-to-CPU readback"));
    }
    Ok(())
}
