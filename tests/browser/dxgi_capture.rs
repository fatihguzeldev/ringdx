#[wasm_bindgen]
impl Probe {
    pub async fn verify_dxgi_desktop_duplication(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{ContextMethod, DeviceMethod, Interface, Process},
                creation::{DRIVER_UNKNOWN, SDK_VERSION},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Clear, Image, PointerWidth, Rect, Renderer as _},
        };

        let renderer = &mut self.renderer;
        let readbacks_before = renderer.statistics().readbacks;
        let map_count = || -> Result<f64, JsValue> {
            maps.call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("desktop duplication needs a GPU map counter"))
        };
        let maps_before = map_count()?;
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
        if image.cpu_is_current() {
            return Err(js(
                "desktop capture fixture did not author pixels on the GPU",
            ));
        }
        let mut host = DesktopGuest {
            inner: FeatureLevelGuest {
                width: PointerWidth::Bits64,
                memory: [0; 2048],
                interfaces: Vec::new(),
                window: Some((12, [3, 2])),
            },
            image,
            mapped: false,
        };
        let mut process = Process::new(Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?);
        host.inner.memory[384..400].copy_from_slice(&Interface::DxgiFactory2.iid());
        host.inner.memory[400..416].copy_from_slice(&Interface::DxgiOutput1.iid());
        host.inner.memory[416..432].copy_from_slice(&Interface::Texture2D.iid());
        host.inner.words(432, &[0xa000]);
        host.inner
            .words(448, &[3, 2, 1, 1, 87, 1, 0, 3, 0, 0x20000, 0]);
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
        if host.inner.memory[216..220] != 1u32.to_le_bytes() {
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
        let pixels = [
            [0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 255, 255],
            [0, 0, 255, 255, 0, 0, 0, 255, 0, 255, 0, 255],
        ];
        for (row, expected) in pixels.into_iter().enumerate() {
            let start = address + row * pitch;
            if host.inner.memory.get(start..start + 12) != Some(expected.as_slice()) {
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
}

struct DesktopGuest {
    inner: FeatureLevelGuest,
    image: ringdx::graphics::Image,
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
        self.inner.dxgi_monitor(target)
    }

    fn dxgi_capture_source(
        &self,
        target: ringdx::dxgi::MonitorTarget,
    ) -> ringdx::direct3d11::Result<Box<dyn ringdx::dxgi::CaptureSource>> {
        use ringdx::dxgi::{Error, MonitorTarget};
        if target
            != (MonitorTarget::Handle {
                adapter_luid: 7,
                handle: 11,
            })
        {
            return Err(Error::UNSUPPORTED.into());
        }
        Ok(Box::new(SealedDesktop(self.image.clone())))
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

struct SealedDesktop(ringdx::graphics::Image);

impl ringdx::dxgi::CaptureSource for SealedDesktop {
    fn description(&self) -> ringdx::dxgi::CaptureDesc {
        ringdx::dxgi::CaptureDesc {
            mode: ringdx::dxgi::DisplayMode {
                extent: [3, 2],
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
            image: self.0.clone(),
            present_time: 100,
            mouse_time: 0,
            accumulated: 1,
            rects_coalesced: false,
            protected_masked_out: true,
            cursor: None,
            cursor_shape: None,
            moves: Vec::new(),
            dirty: None,
        })))
    }
}
