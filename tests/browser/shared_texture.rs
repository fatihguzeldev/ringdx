#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d9_shared_texture(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, Pool, PresentationParameters, SharedResources, SharedTextureDesc, SurfaceKind,
            Usage, interop::SharedContext11,
        };
        let factory = Factory::for_renderer(
            d3d::programmed::SdkProfile::D3d9Ex,
            Default::default(),
            &self.renderer,
        );
        let p = PresentationParameters::windowed(4, 4, PixelFormat::Xrgb8888);
        let mut producer = factory.create_device(7, 11, p).map_err(js)?;
        let mut reader = factory.create_device(9, 22, p).map_err(js)?;
        let mut registry = SharedResources::new();
        let desc = SharedTextureDesc {
            width: 3,
            height: 2,
            format: PixelFormat::Abgr8888,
            usage: Usage(Usage::RENDER_TARGET),
        };
        let (texture, handle) = registry.export_texture(&mut producer, desc).map_err(js)?;
        let imported = registry
            .open_texture(&mut reader, handle, desc)
            .map_err(js)?;
        let surface = imported.surface(0, 0).map_err(js)?;
        let mut context = SharedContext11::new(factory.adapter_guid(0).map_err(js)?);
        let rt = context
            .open_shared_resource(&registry, handle)
            .map_err(js)?;
        let before = self.renderer.statistics();
        context
            .clear_render_target_view(&rt, [1.0, 0.25, 0.0, 0.5])
            .map_err(js)?;
        context.flush(&mut self.renderer).map_err(js)?;
        if self.renderer.statistics().readbacks != before.readbacks
            || rt.image().id() != surface.image().id()
        {
            return Err(js("interop duplicated or read back the shared allocation"));
        }
        let read = reader
            .create_surface(
                3,
                2,
                desc.format,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        reader
            .get_render_target_data(&mut self.renderer, &surface, &read)
            .await
            .map_err(js)?;
        let correct = read
            .image()
            .try_read(|bytes| bytes.chunks_exact(4).all(|p| p == [255, 64, 0, 128]))
            .map_err(js)?;
        if !correct || self.renderer.statistics().readbacks != before.readbacks + 1 {
            return Err(js(
                "flushed D3D11 clear not visible in D3D9 native RGBA layout",
            ));
        }
        context
            .clear_render_target_view(&rt, [0.0, 0.0, 1.0, 0.0])
            .map_err(js)?;
        drop((texture, rt, surface, imported));
        if context.open_shared_resource(&registry, handle).is_ok() {
            return Err(js(
                "queued GPU command extended the legacy handle's lifetime",
            ));
        }
        context.flush(&mut self.renderer).map_err(js)?;
        Ok(())
    }
    pub async fn verify_d3d9_scaled_copy(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{Factory, Pool, PresentationParameters, SurfaceKind, Version};
        let mut device = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 2, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let dst = device.back_buffer(0).map_err(js)?;
        let source = device
            .create_surface(
                2,
                1,
                PixelFormat::Argb8888,
                SurfaceKind::RenderTarget,
                Pool::Default,
                false,
            )
            .map_err(js)?;
        let read = device
            .create_surface(
                4,
                2,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        device
            .color_fill(&mut self.renderer, &source, None, 0xffff0000)
            .map_err(js)?;
        device
            .color_fill(
                &mut self.renderer,
                &source,
                Some(Rect {
                    left: 1,
                    top: 0,
                    right: 2,
                    bottom: 1,
                }),
                0xff0000ff,
            )
            .map_err(js)?;
        for (filter, red) in [(1, [255, 255, 0, 0]), (2, [255, 191, 64, 0])] {
            device
                .stretch_rect(&mut self.renderer, &source, None, &dst, None, filter)
                .map_err(js)?;
            device
                .get_render_target_data(&mut self.renderer, &dst, &read)
                .await
                .map_err(js)?;
            let ok = read
                .image()
                .try_read(|bytes| {
                    bytes.chunks_exact(4).enumerate().all(|(i, p)| {
                        let r = red[i % 4];
                        p == [255 - r, 0, r, 255]
                    })
                })
                .map_err(js)?;
            if !ok {
                return Err(js("incorrect StretchRect filter or ColorFill region"));
            }
        }
        Ok(())
    }
    pub async fn verify_d3d9_mono_texture(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, LockFlags, Pool, PresentationParameters, Primitive, SurfaceKind, Version,
        };
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 2, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let back = d.back_buffer(0).map_err(js)?;
        let read = d
            .create_surface(
                4,
                2,
                PixelFormat::Argb8888,
                SurfaceKind::Plain,
                Pool::SystemMemory,
                true,
            )
            .map_err(js)?;
        let mask = d
            .create_mono_surface(4, 1, Pool::Default, false, true)
            .map_err(js)?;
        d.set_fvf(0x104).map_err(js)?;
        for (state, value) in [(22, 1), (7, 0), (14, 0), (137, 0)] {
            d.set_render_state(state, value).map_err(js)?;
        }
        d.set_mono_texture(0, Some(&mask)).map_err(js)?;
        d.set_stage_state(0, 1, 2).map_err(js)?;
        d.set_stage_state(0, 4, 2).map_err(js)?;
        d.set_sampler_state(0, 5, 8).map_err(js)?;
        d.set_sampler_state(0, 6, 8).map_err(js)?;
        d.set_convolution_mono_kernel(3, 1, None, None)
            .map_err(js)?;
        for (bits, u, expected) in [
            (0x80, -0.125f32, 85u8),
            (0xc0, 0.125, 170),
            (0x10, 0.125, 0),
        ] {
            let mut lock = mask.lock(LockFlags(0)).map_err(js)?;
            lock.bytes_mut().map_err(js)?[0] = bits;
            lock.unlock().map_err(js)?;
            let vertices: Vec<u8> = [[-1., -1.], [-1., 3.], [5., -1.], [5., 3.]]
                .into_iter()
                .flat_map(|[x, y]| [x, y, 0.5, 1., u, 0.5])
                .flat_map(f32::to_le_bytes)
                .collect();
            d.begin_scene().map_err(js)?;
            d.draw_primitive_up(
                &mut self.renderer,
                Primitive::TriangleStrip,
                2,
                &vertices,
                24,
            )
            .map_err(js)?;
            d.end_scene().map_err(js)?;
            d.get_render_target_data(&mut self.renderer, &back, &read)
                .await
                .map_err(js)?;
            let correct = read
                .image()
                .try_read(|bytes| bytes.iter().all(|b| *b == expected))
                .map_err(js)?;
            if !correct {
                return Err(js(format!(
                    "packed A1 sample at {u} expected {expected}, got {:?}",
                    read.image().try_read(|p| p[..4].to_vec()).map_err(js)?
                )));
            }
        }
        Ok(())
    }
}
