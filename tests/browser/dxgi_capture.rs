#[wasm_bindgen]
impl Probe {
    pub async fn verify_dxgi_desktop_duplication(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::graphics::{Clear, Image, Rect, Renderer as _};
        let renderer = &mut self.renderer;
        let image = Image::new(3, 2, PixelFormat::Argb8888).map_err(js)?;
        // A sealed, virtual host image. Clear the protected column on the GPU before publication.
        for (rect, color) in [
            (
                Rect {
                    left: 0,
                    top: 0,
                    right: image.width(),
                    bottom: image.height(),
                },
                [1., 0., 0., 1.],
            ),
            (
                Rect {
                    left: 1,
                    top: 0,
                    right: 2,
                    bottom: 2,
                },
                [0., 0., 0., 1.],
            ),
            (
                Rect {
                    left: 2,
                    top: 1,
                    right: 3,
                    bottom: 2,
                },
                [0., 1., 0., 1.],
            ),
        ] {
            renderer
                .clear(Clear {
                    target: &image,
                    depth: None,
                    rects: &[rect],
                    color: Some(color),
                    z: None,
                    stencil: None,
                })
                .map_err(js)?;
        }
        renderer.submit_pending().map_err(js)?;
        let pixels = [
            [0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 255, 255],
            [0, 0, 255, 255, 0, 0, 0, 255, 0, 255, 0, 255],
        ];
        verify_guest_capture(
            renderer,
            maps,
            11,
            ringdx::webgpu::WindowSliceFrame {
                image,
                protected_masked_out: true,
                refresh_count: 1,
                present_time_ns: 100,
            },
            pixels.as_flattened(),
        )
        .await
    }
}

async fn verify_guest_capture(
    renderer: &mut Renderer,
    maps: &js_sys::Function,
    monitor: u64,
    frame: ringdx::webgpu::WindowSliceFrame,
    pixels: &[u8],
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            abi::{ContextMethod, DeviceMethod, Interface, Process},
            creation::{DRIVER_UNKNOWN, SDK_VERSION},
        },
        dxgi::{AdapterDesc, Factory},
        graphics::PointerWidth,
    };
    let readbacks_before = renderer.statistics().readbacks;
    let map_count = || -> Result<f64, JsValue> {
        maps.call0(&JsValue::UNDEFINED)?
            .as_f64()
            .ok_or_else(|| js("desktop duplication needs a GPU map counter"))
    };
    let maps_before = map_count()?;
    let [width, height] = [frame.image.width(), frame.image.height()];
    let protected = u32::from(frame.protected_masked_out).to_le_bytes();
    if frame.image.cpu_is_current() {
        return Err(js(
            "desktop capture fixture did not author pixels on the GPU",
        ));
    }
    let mut host = DesktopGuest {
        inner: FeatureLevelGuest {
            width: PointerWidth::Bits64,
            memory: [0; 2048],
            interfaces: Vec::new(),
            window: Some((12, [width, height])),
        },
        monitor,
        frame,
        mapped: false,
    };
    let mut process = Process::new(Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?);
    host.inner.memory[384..400].copy_from_slice(&Interface::DxgiFactory2.iid());
    host.inner.memory[400..416].copy_from_slice(&Interface::DxgiOutput1.iid());
    host.inner.memory[416..432].copy_from_slice(&Interface::Texture2D.iid());
    host.inner.words(432, &[0xa000]);
    host.inner
        .words(448, &[width, height, 1, 1, 87, 1, 0, 3, 0, 0x20000, 0]);
    process
        .create_dxgi_factory(&mut host, 384, 16)
        .map_err(js)?;

    macro_rules! call {
        ($receiver:expr, $method:expr, $arguments:expr) => {
            process
                .invoke(&mut host, renderer, $receiver, $method, $arguments)
                .await
                .map_err(js)?
        };
    }
    let factory = host.inner.pointer(16).map_err(js)?;
    call!(factory, 7, &[0, 24]);
    let adapter = host.inner.pointer(24).map_err(js)?;
    call!(adapter, 7, &[0, 32]);
    let output = host.inner.pointer(32).map_err(js)?;
    call!(output, 0, &[400, 40]);
    let output = host.inner.pointer(40).map_err(js)?;
    process
        .d3d11_create_device(
            &mut host,
            renderer,
            [
                adapter,
                DRIVER_UNKNOWN.into(),
                0,
                0,
                432,
                1,
                SDK_VERSION.into(),
                48,
                0,
                56,
            ],
        )
        .map_err(js)?;
    let device = host.inner.pointer(48).map_err(js)?;
    let context = host.inner.pointer(56).map_err(js)?;
    call!(output, 22, &[device, 64]);
    let duplication = host.inner.pointer(64).map_err(js)?;
    call!(duplication, 8, &[0, 192, 72]);
    if host.inner.memory[216..220] != protected {
        return Err(js("desktop duplication lost the protected-content report"));
    }
    if process
        .invoke(&mut host, renderer, duplication, 12, &[112])
        .await
        != Err(ringdx::dxgi::Error::UNSUPPORTED.into())
    {
        return Err(js("GPU desktop duplication allowed a direct desktop map"));
    }
    let resource = host.inner.pointer(72).map_err(js)?;
    call!(resource, 0, &[416, 80]);
    let texture = host.inner.pointer(80).map_err(js)?;
    call!(device, DeviceMethod::CreateTexture2D as u32, &[448, 0, 88]);
    let staging = host.inner.pointer(88).map_err(js)?;
    call!(
        context,
        ContextMethod::CopyResource as u32,
        &[staging, texture]
    );
    call!(duplication, 14, &[]);
    call!(texture, 2, &[]);
    call!(resource, 2, &[]);
    if renderer.statistics().readbacks != readbacks_before || map_count()? != maps_before {
        return Err(js(
            "duplicating and copying a GPU desktop performed a hidden readback",
        ));
    }

    call!(context, ContextMethod::Map as u32, &[staging, 0, 1, 0, 96]);
    let address = host.inner.pointer(96).map_err(js)? as usize;
    let pitch = u32::from_le_bytes(host.inner.memory[104..108].try_into().unwrap()) as usize;
    let row_bytes = width as usize * 4;
    for (row, expected) in pixels.chunks_exact(row_bytes).enumerate() {
        let start = address + row * pitch;
        if host.inner.memory.get(start..start + row_bytes) != Some(expected) {
            return Err(js(
                "desktop duplication returned incorrect masked BGRA pixels",
            ));
        }
    }
    call!(context, ContextMethod::Unmap as u32, &[staging, 0]);
    if host.mapped
        || renderer.statistics().readbacks != readbacks_before + 1
        || map_count()? != maps_before + 1.
    {
        return Err(js(
            "desktop duplication did not perform exactly one explicit staging read",
        ));
    }
    Ok(())
}

struct DesktopGuest {
    inner: FeatureLevelGuest,
    monitor: u64,
    frame: ringdx::webgpu::WindowSliceFrame,
    mapped: bool,
}

impl ringdx::direct3d11::abi::Host for DesktopGuest {
    fn pointer_width(&self) -> ringdx::graphics::PointerWidth {
        self.inner.pointer_width()
    }

    fn validate_read(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> {
        self.inner.validate_read(address, len)
    }

    fn validate_write(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> {
        self.inner.validate_write(address, len)
    }

    fn read(&self, address: u64, bytes: &mut [u8]) -> ringdx::direct3d11::Result<()> {
        self.inner.read(address, bytes)
    }

    fn interface(
        &self,
        address: u64,
    ) -> ringdx::direct3d11::Result<ringdx::direct3d11::abi::InterfaceRef> {
        self.inner.interface(address)
    }

    fn publish(
        &mut self,
        writes: &[ringdx::direct3d11::abi::Write<'_>],
    ) -> ringdx::direct3d11::Result<()> {
        self.inner.publish(writes)
    }

    fn dxgi_monitor(
        &self,
        target: ringdx::dxgi::MonitorTarget,
    ) -> ringdx::direct3d11::Result<ringdx::dxgi::MonitorDesc> {
        use ringdx::dxgi::MonitorTarget;
        let target = match target {
            MonitorTarget::Handle {
                adapter_luid: 7,
                handle,
            } if handle == self.monitor => MonitorTarget::Handle {
                adapter_luid: 7,
                handle: 11,
            },
            MonitorTarget::AdapterIndex {
                adapter_luid: 7,
                index: 0,
            } => target,
            _ => return Err(ringdx::dxgi::Error::NOT_FOUND.into()),
        };
        let mut desc = self.inner.dxgi_monitor(target)?;
        desc.handle = self.monitor;
        Ok(desc)
    }

    fn dxgi_capture_source(
        &self,
        target: ringdx::dxgi::MonitorTarget,
    ) -> ringdx::direct3d11::Result<Box<dyn ringdx::dxgi::CaptureSource>> {
        use ringdx::dxgi::{Error, MonitorTarget};
        if target
            != (MonitorTarget::Handle {
                adapter_luid: 7,
                handle: self.monitor,
            })
        {
            return Err(Error::UNSUPPORTED.into());
        }
        Ok(Box::new(SealedDesktop(self.frame.clone())))
    }

    fn allocate_mapping(
        &mut self,
        bytes: &[u8],
        writable: bool,
    ) -> ringdx::direct3d11::Result<u64> {
        let address = 1536;
        if self.mapped || writable {
            return Err(ringdx::direct3d11::Error::INVALID_CALL);
        }
        let span = self.inner.span(address, bytes.len())?;
        self.inner.memory[span].copy_from_slice(bytes);
        self.mapped = true;
        Ok(address)
    }

    fn release_mapping(&mut self, address: u64) {
        assert_eq!(address, 1536);
        self.mapped = false;
    }
}

struct SealedDesktop(ringdx::webgpu::WindowSliceFrame);

impl ringdx::dxgi::CaptureSource for SealedDesktop {
    fn description(&self) -> ringdx::dxgi::CaptureDesc {
        ringdx::dxgi::CaptureDesc {
            mode: ringdx::dxgi::DisplayMode {
                extent: [self.0.image.width(), self.0.image.height()],
                refresh: [60, 1],
                format: Some(PixelFormat::Argb8888),
                scanline_ordering: 1,
                scaling: 1,
            },
            rotation: 1,
            system_memory: false,
        }
    }

    fn poll(&self, after: u64) -> ringdx::dxgi::Result<ringdx::dxgi::CapturePoll> {
        use ringdx::dxgi::{CaptureFrame, CapturePoll};
        if after != 0 {
            return Ok(CapturePoll::Pending(Default::default()));
        }
        Ok(CapturePoll::Frame(Box::new(CaptureFrame {
            sequence: 1,
            image: self.0.image.clone(),
            present_time: self.0.present_time_ns as i64,
            mouse_time: 0,
            accumulated: 1,
            rects_coalesced: false,
            protected_masked_out: self.0.protected_masked_out,
            cursor: None,
            cursor_shape: None,
            moves: Vec::new(),
            dirty: None,
        })))
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_dxgi_spanning_window(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        observe_canvas: &js_sys::Function,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let renderer = &mut self.renderer;
        let window = 1769;
        renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let outcome = verify_spanning_frame(renderer, window, observe_canvas, maps).await;
        let retired = renderer.unregister_present_window(window).map_err(js);
        outcome.and(retired)
    }
}

async fn verify_spanning_frame(
    renderer: &mut Renderer,
    window: u64,
    observe_canvas: &js_sys::Function,
    maps: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        graphics::{BlitCompletion, Clear, Image, PresentOutputRestriction, Rect, Renderer as _},
        webgpu::WindowOutputSlice,
    };
    let readbacks = renderer.statistics().readbacks;
    let before_maps = maps.call0(&JsValue::UNDEFINED)?;
    let key = Some(window);
    let source = Image::new(4, 2, PixelFormat::Argb8888).map_err(js)?;
    let left = Rect {
        left: 0,
        top: 0,
        right: 2,
        bottom: 2,
    };
    let right = Rect {
        left: 2,
        top: 0,
        right: 4,
        bottom: 2,
    };
    for (rect, color) in [(left, [1., 0., 0., 1.]), (right, [0., 1., 0., 1.])] {
        renderer
            .clear(Clear {
                target: &source,
                depth: None,
                rects: &[rect],
                color: Some(color),
                z: None,
                stencil: None,
            })
            .map_err(js)?;
    }
    renderer
        .set_present_window_slices(
            key,
            &[
                WindowOutputSlice {
                    monitor: 11,
                    viewport: left,
                },
                WindowOutputSlice {
                    monitor: 12,
                    viewport: right,
                },
            ],
        )
        .map_err(js)?;
    let permitted = renderer
        .request_present_window_slice(key, 11)
        .await
        .map_err(js)?;
    let restricted = renderer
        .request_present_window_slice(key, 12)
        .await
        .map_err(js)?;
    let retirement = BlitCompletion::default();
    let restriction = PresentOutputRestriction::new(11, retirement.clone());
    submit_restricted_window(renderer, &source, window, &restriction)?;
    wait_for_flip_canvas(renderer, window).await?;
    observe_canvas.call0(&JsValue::UNDEFINED)?;

    let frame = |ticket: ringdx::webgpu::PendingWindowSlice| {
        ticket
            .frame()
            .ok_or_else(|| js("the virtual compositor did not publish its monitor slice"))?
            .map_err(js)
    };
    let permitted = frame(permitted)?;
    let restricted = frame(restricted)?;
    if permitted.protected_masked_out
        || !restricted.protected_masked_out
        || permitted.refresh_count != restricted.refresh_count
        || renderer.statistics().readbacks != readbacks
        || maps.call0(&JsValue::UNDEFINED)? != before_maps
    {
        return Err(js(
            "a spanning flip lost its GPU-only per-monitor protection",
        ));
    }
    let black = [0, 0, 0, 255].repeat(4);
    verify_guest_capture(renderer, maps, 11, permitted, &[0, 0, 255, 255].repeat(4)).await?;
    verify_guest_capture(renderer, maps, 12, restricted, &black).await?;

    let replacement = renderer
        .request_present_window_slice(key, 11)
        .await
        .map_err(js)?;
    submit_restricted_window(renderer, &source, window, &restriction)?;
    // Retire the queued frame's allowed monitor before refresh. The replacement retains
    // the same numerical handle and can only capture a masked frame.
    retirement.complete();
    wait_for_flip_canvas(renderer, window).await?;
    let replacement = frame(replacement)?;
    if !replacement.protected_masked_out || replacement.copied_bytes() != 0 {
        return Err(js(
            "a queued flip revealed pixels after its monitor retired",
        ));
    }
    verify_guest_capture(renderer, maps, 11, replacement, &black).await
}

fn submit_restricted_window(
    renderer: &mut Renderer,
    image: &ringdx::graphics::Image,
    window: u64,
    restriction: &ringdx::graphics::PresentOutputRestriction,
) -> Result<(), JsValue> {
    use ringdx::graphics::{FlipPresentation, Renderer as _};
    renderer
        .with_present_window(window, 0, |renderer| {
            renderer
                .present_flip_image(
                    image,
                    FlipPresentation {
                        interval: 1,
                        restart: false,
                        rotation: 1,
                        gamma: None,
                        background: [0., 0., 0., 1.],
                        alpha: 3,
                        scaling: 0,
                        restricted_output: Some(restriction),
                        layout: Default::default(),
                        statistics: None,
                        window_lease: None,
                        surface_lease: None,
                    },
                )
                .map(drop)
        })
        .map_err(js)
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_dxgi_desktop_capture(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        warm: u32,
        samples: u32,
        now: &js_sys::Function,
    ) -> Result<js_sys::Float64Array, JsValue> {
        if canvas.width() == 0 || canvas.height() == 0 || samples == 0 {
            return Err(js("invalid DXGI capture measurement"));
        }
        let window = 1770;
        let extent = [canvas.width(), canvas.height()];
        let renderer = &mut self.renderer;
        renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let measured = measure_gpu_capture(renderer, window, extent, [warm, samples], now).await;
        let retired = renderer.unregister_present_window(window).map_err(js);
        let rows = measured?;
        retired?;
        Ok(js_sys::Float64Array::from(rows.as_slice()))
    }
}

async fn measure_gpu_capture(
    renderer: &mut Renderer,
    window: u64,
    [width, height]: [u32; 2],
    [warm, samples]: [u32; 2],
    now: &js_sys::Function,
) -> Result<Vec<f64>, JsValue> {
    use ringdx::{
        graphics::{BlitCompletion, Clear, Image, PresentOutputRestriction, Rect, Renderer as _},
        webgpu::WindowOutputSlice,
    };
    let clock = || -> Result<f64, JsValue> {
        now.call0(&JsValue::UNDEFINED)?
            .as_f64()
            .ok_or_else(|| js("DXGI capture clock returned no timestamp"))
    };
    let image = Image::new(width, height, PixelFormat::Argb8888).map_err(js)?;
    let viewport = Rect {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    renderer
        .clear(Clear {
            target: &image,
            depth: None,
            rects: &[viewport],
            color: Some([0., 0.5, 1., 1.]),
            z: None,
            stencil: None,
        })
        .map_err(js)?;
    renderer
        .set_present_window_slices(
            Some(window),
            &[WindowOutputSlice {
                monitor: 11,
                viewport,
            }],
        )
        .map_err(js)?;
    let initial_reads = renderer.statistics().readbacks;
    let mut copied = 0;
    let mut rows = Vec::with_capacity(samples as usize * 2 + 2);
    let restriction = PresentOutputRestriction::new(11, BlitCompletion::default());
    for frame in 0..warm.saturating_add(samples) {
        let begin = clock()?;
        let capture = renderer
            .request_present_window_slice(Some(window), 11)
            .await
            .map_err(js)?;
        submit_restricted_window(renderer, &image, window, &restriction)?;
        let preparation = clock()? - begin;
        capture.available().wait().await;
        let snapshot = capture
            .frame()
            .ok_or_else(|| js("DXGI capture did not publish"))?
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let retired = clock()? - begin;
        if frame >= warm {
            rows.extend([preparation, retired]);
            copied += snapshot.copied_bytes();
        }
    }
    rows.extend([
        copied as f64,
        (renderer.statistics().readbacks - initial_reads) as f64,
    ]);
    Ok(rows)
}
