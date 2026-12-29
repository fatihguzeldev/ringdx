#[wasm_bindgen]
impl Probe {
    pub async fn measure_dxgi_history(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        kind: u32,
        warm: u32,
        samples: u32,
        now: &js_sys::Function,
    ) -> Result<js_sys::Float64Array, JsValue> {
        let window = 1705;
        let extent = [canvas.width(), canvas.height()];
        if extent[0] < 64 || extent[1] < 32 || kind > 3 || warm < 3 || samples == 0 {
            return Err(js("invalid DXGI history measurement"));
        }
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = measure_history(
            &mut self.renderer,
            window,
            extent,
            kind,
            [warm, samples],
            now,
        )
        .await;
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        match result {
            Ok(rows) => {
                cleanup?;
                Ok(js_sys::Float64Array::from(rows.as_slice()))
            }
            Err(error) => Err(error),
        }
    }
}

async fn measure_history(
    renderer: &mut Renderer,
    window: u64,
    [width, height]: [u32; 2],
    kind: u32,
    [warm, samples]: [u32; 2],
    clock: &js_sys::Function,
) -> Result<Vec<f64>, JsValue> {
    use ringdx::{direct3d11, dxgi};
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(7)]).map_err(js)?;
    let device = direct3d11::Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width,
                height,
                format: PixelFormat::Abgr8888,
                buffer_count: 3,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent: [width, height],
                },
            },
        )
        .await
        .map_err(js)?;
    // A one-column crop requires a full output transform, even on canvases
    // whose native format allows the identity case to be a plain copy.
    let kind = if kind == 3 {
        chain.set_source_size([width - 1, height]).map_err(js)?;
        0
    } else {
        kind
    };
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
        .map_err(js)?;
    let context = device.immediate_context();
    let immutable = |width, height, pixels: &[[u8; 4]]| {
        device
            .create_texture_2d(
                direct3d11::Texture2DDesc {
                    width,
                    height,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: direct3d11::TextureBind::SHADER_RESOURCE,
                    usage: direct3d11::TextureUsage::Immutable,
                },
                Some(&[direct3d11::TextureData {
                    bytes: pixels.as_flattened(),
                    row_pitch: width * 4,
                }]),
            )
            .map_err(js)
    };
    let checkerboard: Vec<_> = (0..width * height)
        .map(|index| {
            let intensity = if ((index % width / 64) ^ (index / width / 64)) & 1 == 0 {
                0
            } else {
                255
            };
            [intensity, intensity, intensity, 255]
        })
        .collect();
    let initial = immutable(width, height, &checkerboard)?;
    drop(checkerboard);
    let patches = [
        immutable(16, 16, &[[255, 0, 0, 255]; 256])?,
        immutable(16, 16, &[[0, 255, 0, 255]; 256])?,
    ];
    let partial = Rect {
        left: 0,
        top: 16,
        right: 16,
        bottom: 32,
    };
    let damage = [partial];
    let scroll = (kind == 2).then_some(dxgi::PresentScroll {
        destination: Rect {
            left: 32,
            top: 0,
            right: 48,
            bottom: 16,
        },
        offset: [32, 0],
    });
    let time = |measuring| {
        clock
            .call1(&JsValue::UNDEFINED, &JsValue::from_bool(measuring))?
            .as_f64()
            .ok_or_else(|| js("invalid measurement clock"))
    };
    let mut rows = Vec::new();
    let mut baseline = renderer.statistics();
    for frame in 0..warm + samples {
        if frame < 3 {
            context
                .copy_texture_region(renderer, (&texture, 0, [0, 0]), (&initial, 0, None))
                .map_err(js)?;
        }
        if frame >= 3 && kind != 0 {
            context
                .copy_texture_region(
                    renderer,
                    (&texture, 0, [partial.left, partial.top]),
                    (&patches[frame as usize & 1], 0, None),
                )
                .map_err(js)?;
        }
        let params = if frame == 0 || kind == 0 {
            dxgi::PresentParameters::default()
        } else {
            dxgi::PresentParameters {
                dirty: &damage,
                scroll,
            }
        };
        if frame == warm {
            baseline = renderer.statistics();
        }
        let measuring = frame >= warm;
        let start = time(measuring)?;
        chain.present1(renderer, 1, 0, params).await.map_err(js)?;
        let accepted = time(measuring)?;
        wait_for_flip_canvas(renderer, window).await?;
        if frame >= warm {
            rows.extend([accepted - start, time(measuring)? - start]);
        }
    }
    let measured = renderer.statistics();
    let bytes = measured.flip_history_copy_bytes - baseline.flip_history_copy_bytes;
    let per_frame = match kind {
        0 => 0,
        1 => 1024,
        _ => 3072,
    };
    if bytes != u64::from(samples) * per_frame || measured.readbacks != baseline.readbacks {
        return Err(js(format!(
            "DXGI mode {kind} copied {bytes} history bytes for {samples} frames or read back"
        )));
    }
    rows.extend([
        bytes as f64,
        (measured.readbacks - baseline.readbacks) as f64,
    ]);
    Ok(rows)
}

include!("dxgi_lifetime.rs");
