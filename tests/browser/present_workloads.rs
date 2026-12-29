use ringdx::direct3d::programmed as ex;
struct OverlayWork {
    source: ex::mono::MonoSurface,
    glyph: ex::mono::MonoSurface,
    src_rect: ex::Buffer,
    dst_rect: ex::Buffer,
    producer: ex::Device,
    produced: ex::Surface,
    shared: ex::Surface,
}
#[wasm_bindgen]
pub struct PresentWorkload {
    gpu: Renderer,
    device: ex::Device,
    overlay: Option<OverlayWork>,
    last: Option<Image>,
    accepted: u32,
}
#[wasm_bindgen]
pub async fn setup_present_workload(
    canvas: web_sys::HtmlCanvasElement,
    latency: u32,
    copy: bool,
    overlay: bool,
    synchronized: bool,
) -> Result<PresentWorkload, JsValue> {
    use ex::*;
    let (width, height) = (canvas.width(), canvas.height());
    let factory = Factory::new(Version::D3d9Ex);
    let params = PresentationParameters {
        window: 1,
        swap_effect: if copy {
            SwapEffect::Copy
        } else {
            SwapEffect::FlipEx
        },
        back_buffer_count: if copy { 1 } else { 3 },
        interval: if synchronized { 1 } else { 0x8000_0000 },
        ..PresentationParameters::windowed(width, height, PixelFormat::Argb8888)
    };
    let mut device = factory.create_device(1, 1, params).map_err(js)?;
    device.set_maximum_frame_latency(latency).map_err(js)?;
    let overlay = if overlay {
        let src = device
            .create_mono_surface(8, 8, Pool::Default, true, false)
            .map_err(js)?;
        let glyph = device
            .create_mono_surface(8, 8, Pool::Default, false, true)
            .map_err(js)?;
        let mut lock = src.lock(LockFlags(0)).map_err(js)?;
        for (y, row) in lock
            .bytes_mut()
            .map_err(js)?
            .chunks_exact_mut(src.pitch())
            .enumerate()
        {
            row[0] = if y % 2 == 0 { 0xaa } else { 0x55 };
        }
        lock.unlock().map_err(js)?;
        let mut descriptors = |bytes: [u8; 8]| -> std::result::Result<_, JsValue> {
            let b = device
                .create_buffer(BufferKind::Vertex, 8, Usage(Usage::TEXT_API), Pool::Default)
                .map_err(js)?;
            let mut lock = b.lock(0, 8, LockFlags(0)).map_err(js)?;
            lock.bytes_mut().map_err(js)?.copy_from_slice(&bytes);
            lock.unlock().map_err(js)?;
            Ok(b)
        };
        let src_rect = descriptors([0, 0, 0, 0, 8, 0, 8, 0])?;
        let dst_rect = descriptors([0; 8])?;
        let desc = SharedTextureDesc {
            width: 8,
            height: 8,
            format: PixelFormat::Argb8888,
            usage: Usage(Usage::RENDER_TARGET),
        };
        let mut producer = factory
            .create_device(
                2,
                2,
                PresentationParameters::windowed(8, 8, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let mut registry = SharedResources::new();
        let (tex, token) = registry.export_texture(&mut producer, desc).map_err(js)?;
        let opened = registry
            .open_texture(&mut device, token, desc)
            .map_err(js)?;
        let produced = tex.surface(0, 0).map_err(js)?;
        let shared = opened.surface(0, 0).map_err(js)?;
        if produced.image().id() != shared.image().id() {
            return Err(js("shared view allocated duplicate storage"));
        }
        device.set_fvf(0x104).map_err(js)?;
        for (k, v) in [
            (22, 1),
            (7, 0),
            (14, 0),
            (137, 0),
            (27, 1),
            (19, 5),
            (20, 6),
        ] {
            device.set_render_state(k, v).map_err(js)?;
        }
        device.set_mono_texture(0, Some(&glyph)).map_err(js)?;
        device.set_stage_state(0, 1, 2).map_err(js)?;
        device.set_stage_state(0, 4, 2).map_err(js)?;
        let vertices = [
            [-0.5f32, -0.5, 0., 0.],
            [7.5, -0.5, 1., 0.],
            [-0.5, 7.5, 0., 1.],
            [7.5, 7.5, 1., 1.],
        ]
        .into_iter()
        .flat_map(|[x, y, u, v]| [x + 8., y, 0., 1., u, v])
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
        let quad = device
            .create_buffer(BufferKind::Vertex, vertices.len(), Usage(0), Pool::Default)
            .map_err(js)?;
        let mut lock = quad.lock(0, vertices.len(), LockFlags(0)).map_err(js)?;
        lock.bytes_mut().map_err(js)?.copy_from_slice(&vertices);
        lock.unlock().map_err(js)?;
        device.set_stream(0, Some(&quad), 0, 24).map_err(js)?;
        Some(OverlayWork {
            source: src,
            glyph,
            src_rect,
            dst_rect,
            producer,
            produced,
            shared,
        })
    } else {
        None
    };
    Ok(PresentWorkload {
        gpu: Renderer::new(Some(canvas)).await.map_err(js)?,
        device,
        overlay,
        last: None,
        accepted: 0,
    })
}
impl PresentWorkload {
    fn record(&mut self, frame: ex::Presented) -> Result<bool, JsValue> {
        if frame.status == ex::PresentStatus::Occluded {
            if frame.count != u64::from(self.accepted) {
                return Err(js("occlusion consumed a present serial"));
            }
            return Ok(false);
        }
        if frame.status != ex::PresentStatus::Presented
            || frame.count != u64::from(self.accepted) + 1
        {
            return Err(js("present serial skipped"));
        }
        self.accepted += 1;
        self.last = Some(frame.image);
        Ok(true)
    }
}
#[wasm_bindgen]
impl PresentWorkload {
    pub fn render(&mut self, frame: u32) -> Result<(), JsValue> {
        let back = self.device.back_buffer(0).map_err(js)?;
        self.device
            .color_fill(
                &mut self.gpu,
                &back,
                None,
                if frame.is_multiple_of(2) {
                    0xff102030
                } else {
                    0xff304050
                },
            )
            .map_err(js)?;
        if let Some(o) = &self.overlay {
            o.producer
                .color_fill(&mut self.gpu, &o.produced, None, 0xff408020)
                .map_err(js)?;
            let rect = Rect {
                left: 0,
                top: 0,
                right: 8,
                bottom: 8,
            };
            self.device
                .stretch_rect(&mut self.gpu, &o.shared, None, &back, Some(rect), 1)
                .map_err(js)?;
            self.device
                .compose_rects(
                    &o.source,
                    &o.glyph,
                    &o.src_rect,
                    1,
                    &o.dst_rect,
                    ex::mono::ComposeOp::Copy,
                    [0, 0],
                )
                .map_err(js)?;
            self.device.begin_scene().map_err(js)?;
            self.device
                .draw_primitive(&mut self.gpu, ex::Primitive::TriangleStrip, 0, 2)
                .map_err(js)?;
            self.device.end_scene().map_err(js)?;
        }
        Ok(())
    }
    pub fn check_occluded(&self, window: u32, host_occluded: bool) -> Result<bool, JsValue> {
        self.device
            .check_device_state_on(&self.gpu, u64::from(window), host_occluded)
            .map(|status| status == ex::PresentStatus::Occluded)
            .map_err(js)
    }
    pub fn try_present(&mut self, flags: u32) -> Result<bool, JsValue> {
        match self.device.present(
            &mut self.gpu,
            ex::PresentRequest {
                flags,
                ..Default::default()
            },
        ) {
            Ok(frame) => self.record(frame),
            Err(ex::Error::WAS_STILL_DRAWING) => Ok(false),
            Err(e) => Err(js(e)),
        }
    }
    pub async fn wait_present(&mut self) -> Result<bool, JsValue> {
        let frame = self
            .device
            .present_when_ready(&mut self.gpu, ex::PresentRequest::full())
            .await
            .map_err(js)?;
        self.record(frame)
    }
    pub async fn verify(&mut self, frame: u32) -> Result<(), JsValue> {
        let image = self.last.as_ref().ok_or_else(|| js("no accepted frame"))?;
        self.gpu.readback(image).await.map_err(js)?;
        let bg = if frame.is_multiple_of(2) {
            [48, 32, 16, 255]
        } else {
            [80, 64, 48, 255]
        };
        let valid = image
            .try_read(|bytes| {
                let pixel = |x: usize| &bytes[4 * x..4 * x + 4];
                pixel(25) == bg
                    && if self.overlay.is_some() {
                        pixel(0) == [32, 128, 64, 255] && pixel(8) == [255; 4] && pixel(9) == bg
                    } else {
                        pixel(0) == bg
                    }
            })
            .map_err(js)?;
        if !valid {
            return Err(js("presented buffer pixels"));
        }
        Ok(())
    }
    pub async fn verify_resize_retirement(&mut self) -> Result<u32, JsValue> {
        let mut params = self.device.presentation_parameters();
        let old = (0..params.back_buffer_count)
            .map(|i| {
                self.device
                    .back_buffer(i)
                    .map(|s| s.image().downgrade())
                    .map_err(js)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.last = None;
        params.width = 64;
        params.height = 32;
        self.device.reset(1, params).map_err(js)?;
        self.gpu.compact().map_err(js)?;
        self.gpu.wait().await.map_err(js)?;
        let new = self.device.back_buffer(0).map_err(js)?;
        if old.iter().any(|image| image.upgrade().is_some())
            || (new.image().width(), new.image().height()) != (64, 32)
        {
            return Err(js(
                "ResetEx retained an expired back buffer or failed to resize",
            ));
        }
        Ok(old.len() as u32)
    }
    pub fn counters(&self) -> Vec<u64> {
        let s = self.gpu.statistics();
        vec![
            s.texture_bytes_uploaded,
            s.readbacks,
            s.batches,
            s.render_passes,
            self.device.last_present_count(),
            u64::from(self.device.present_stats().is_ok()),
        ]
    }
}

#[wasm_bindgen]
pub async fn verify_copy_rectangles(
    canvas: web_sys::HtmlCanvasElement,
    eight: bool,
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ex::*;
    use ringdx::graphics::SignedRect;
    let version = if eight { Version::D3d8 } else { Version::D3d9 };
    let params = PresentationParameters {
        swap_effect: if eight {
            SwapEffect::CopyVsync
        } else {
            SwapEffect::Copy
        },
        interval: if eight { 0 } else { 0x8000_0000 },
        ..PresentationParameters::windowed(4, 2, PixelFormat::Argb8888)
    };
    let mut device = Factory::new(version)
        .create_device(1, 1, params)
        .map_err(js)?;
    let back = device.back_buffer(0).map_err(js)?;
    let mut gpu = Renderer::new(Some(canvas)).await.map_err(js)?;
    let rgba = |rgb: [u8; 3]| Some([rgb[0], rgb[1], rgb[2], 255].map(|v| f32::from(v) / 255.));
    device
        .clear(&mut gpu, &[], rgba([176, 32, 48]), None, None)
        .map_err(js)?;
    device
        .present_when_ready(&mut gpu, PresentRequest::full())
        .await
        .map_err(js)?;
    device
        .clear(&mut gpu, &[], rgba([48, 64, 176]), None, None)
        .map_err(js)?;
    device
        .clear(
            &mut gpu,
            &[Rect {
                left: 0,
                top: 0,
                right: 1,
                bottom: 2,
            }],
            rgba([48, 176, 64]),
            None,
            None,
        )
        .map_err(js)?;
    // Read back before presenting. Waiting on a GPU mapping after present can cross
    // the compositor boundary and expire the canvas image before JS captures it.
    if eight {
        let dest = device
            .create_surface(
                4,
                2,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        let rects = [
            Rect {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
            Rect {
                left: 2,
                top: 1,
                right: 3,
                bottom: 2,
            },
        ];
        let before = gpu.statistics().readbacks;
        device
            .copy_rects(&mut gpu, &back, &dest, &rects, None)
            .await
            .map_err(js)?;
        let lock = dest
            .lock(None, LockFlags(LockFlags::READ_ONLY))
            .map_err(js)?;
        for (y, row) in lock.bytes().chunks_exact(lock.pitch() as usize).enumerate() {
            for (x, pixel) in row[..16].chunks_exact(4).enumerate() {
                let expected = match (x, y) {
                    (0, 0) => [64, 176, 48, 255],
                    (2, 1) => [176, 64, 48, 255],
                    _ => [0; 4],
                };
                if pixel != expected {
                    return Err(js("CopyRects copied the wrong native pixels"));
                }
            }
        }
        if gpu.statistics().readbacks - before != 1 {
            return Err(js(
                "CopyRects must synchronize the source once for both rectangles",
            ));
        }
    }
    let region = PresentRequest {
        source: Some(SignedRect::new(-1, 0, 3, 2)),
        destination: Some(SignedRect::new(-2, 1, 6, 3)),
        dirty_region: (!eight)
            .then(|| vec![SignedRect::new(0, 0, 1, 2), SignedRect::new(2, 0, 3, 2)]),
        ..Default::default()
    };
    device
        .present_when_ready(&mut gpu, region)
        .await
        .map_err(js)?;
    // The host supplies the last compositor snapshot, including desktop pixels
    // outside the client. A later clear of the back buffer must not leak into it.
    let desktop = js_sys::Uint8Array::new(&capture.call0(&JsValue::UNDEFINED)?).to_vec();
    let display =
        Image::from_bytes(10, 6, PixelFormat::Abgr8888, 40, desktop.clone()).map_err(js)?;
    device
        .clear(&mut gpu, &[], rgba([0, 0, 0]), None, None)
        .map_err(js)?;
    let output = device
        .create_surface(
            10,
            6,
            PixelFormat::Argb8888,
            SurfaceKind::Plain,
            Pool::SystemMemory,
            true,
        )
        .map_err(js)?;
    device
        .get_front_buffer_data(&mut gpu, &display, &output)
        .await
        .map_err(js)?;
    if !output
        .image()
        .try_read(|bytes| {
            bytes
                .chunks_exact(4)
                .zip(desktop.chunks_exact(4))
                .all(|(bgra, rgba)| bgra == [rgba[2], rgba[1], rgba[0], rgba[3]])
        })
        .map_err(js)?
    {
        return Err(js(
            "front buffer ignored host desktop or returned the wrong channels",
        ));
    }
    if device.back_buffer(0).map_err(js)?.id() != back.id() || device.last_present_count() != 2 {
        return Err(js("copy effect rotated back buffer or lost receipt"));
    }
    Ok(())
}

#[wasm_bindgen]
pub async fn verify_present_windows(
    primary: web_sys::HtmlCanvasElement,
    alternate: web_sys::HtmlCanvasElement,
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ex::*;
    use ringdx::graphics::SignedRect;
    let params = PresentationParameters {
        window: 7,
        swap_effect: SwapEffect::Copy,
        interval: 0x8000_0000,
        ..PresentationParameters::windowed(4, 2, PixelFormat::Argb8888)
    };
    let mut d = Factory::new(Version::D3d9)
        .create_device(1, 1, params)
        .map_err(js)?;
    let mut gpu = Renderer::new(Some(primary)).await.map_err(js)?;
    gpu.register_present_window(42, alternate.clone())
        .map_err(js)?;
    if gpu.register_present_window(42, alternate).is_ok() {
        return Err(js("duplicate window registered"));
    }
    let rgba = |rgb: [u8; 3]| Some([rgb[0], rgb[1], rgb[2], 255].map(|c| f32::from(c) / 255.));
    d.clear(&mut gpu, &[], rgba([176, 32, 48]), None, None)
        .map_err(js)?;
    d.present_when_ready(&mut gpu, PresentRequest::full())
        .await
        .map_err(js)?;
    d.clear(&mut gpu, &[], rgba([48, 64, 176]), None, None)
        .map_err(js)?;
    let override_window = PresentRequest {
        window_override: Some(42),
        ..Default::default()
    };
    d.present_when_ready(&mut gpu, override_window.clone())
        .await
        .map_err(js)?;
    let swap = d
        .create_additional_swap_chain(PresentationParameters {
            window: 42,
            ..params
        })
        .map_err(js)?;
    let extra = swap.back_buffer(0).map_err(js)?;
    d.color_fill(&mut gpu, &extra, None, 0xff30b040)
        .map_err(js)?;
    let left = PresentRequest {
        destination: Some(SignedRect::new(0, 0, 1, 2)),
        ..Default::default()
    };
    d.present_chain_when_ready(&mut gpu, Some(&swap), left)
        .await
        .map_err(js)?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::TRUE)?;
    d.clear(&mut gpu, &[], rgba([224, 192, 0]), None, None)
        .map_err(js)?;
    d.present_when_ready(
        &mut gpu,
        PresentRequest {
            destination: Some(SignedRect::new(3, 0, 4, 2)),
            ..Default::default()
        },
    )
    .await
    .map_err(js)?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::FALSE)?;
    gpu.unregister_present_window(42).map_err(js)?;
    let count = d.last_present_count();
    if !matches!(
        d.present_when_ready(&mut gpu, override_window).await,
        Err(ex::Error::NOT_AVAILABLE)
    ) || d.last_present_count() != count
    {
        return Err(js("unregistered output accepted or consumed serial"));
    }
    Ok(())
}
