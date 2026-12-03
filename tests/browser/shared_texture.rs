#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d9_shared_texture(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Factory, Pool, PresentationParameters, SharedResources, SharedTextureDesc, SurfaceKind,
            Usage,
        };
        use ringdx::{direct3d11, dxgi};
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
        let adapter = dxgi::AdapterDesc::new(factory.adapter_luid(0).map_err(js)?)
            .with_legacy_id(factory.adapter_guid(0).map_err(js)?);
        let dxgi = dxgi::Factory::new(vec![adapter]).map_err(js)?;
        let device = direct3d11::Device::new(dxgi.enum_adapter(0).map_err(js)?, &self.renderer);
        let context = device.immediate_context();
        let shared = device.open_shared_resource(&registry, handle).map_err(js)?;
        let target = device.create_render_target_view(&shared).map_err(js)?;
        let blit = reader
            .create_surface(3, 2, desc.format, SurfaceKind::RenderTarget, Pool::Default, false)
            .map_err(js)?;
        let before = self.renderer.statistics();
        context
            .clear_render_target_view(&mut self.renderer, &target, [1.0, 0.25, 0.0, 0.5])
            .map_err(js)?;
        reader
            .color_fill(
                &mut self.renderer,
                &surface,
                Some(Rect { left: 2, top: 0, right: 3, bottom: 2 }),
                0xff0000ff,
            )
            .map_err(js)?;
        reader
            .stretch_rect(&mut self.renderer, &surface, None, &blit, None, 0)
            .map_err(js)?;
        context.flush(&mut self.renderer).map_err(js)?;
        let after = self.renderer.statistics();
        if after.readbacks != before.readbacks
            || after.texture_bytes_uploaded != before.texture_bytes_uploaded
        {
            return Err(js(
                "interop transferred shared texture contents through the CPU",
            ));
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
            .get_render_target_data(&mut self.renderer, &blit, &read)
            .await
            .map_err(js)?;
        let correct = read
            .image()
            .try_read(|bytes| {
                bytes.chunks_exact(4).enumerate().all(|(i, pixel)| {
                    pixel == if i % 3 == 2 { [0, 0, 255, 255] } else { [255, 64, 0, 128] }
                })
            })
            .map_err(js)?;
        if !correct || self.renderer.statistics().readbacks != before.readbacks + 1 {
            return Err(js(
                "D3D9Ex blit did not observe both ordered writes to shared RGBA storage",
            ));
        }
        context
            .clear_render_target_view(&mut self.renderer, &target, [0.0, 0.0, 1.0, 0.0])
            .map_err(js)?;
        drop((texture, target, shared, surface, imported));
        if device.open_shared_resource(&registry, handle).is_ok() {
            return Err(js(
                "queued GPU command extended the legacy handle's lifetime",
            ));
        }
        context.flush(&mut self.renderer).map_err(js)?;
        Ok(())
    }
    pub async fn verify_d3d9_scaled_copy(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{
            Error, Factory, LockFlags, Pool, PresentationParameters, SharedResources,
            SurfaceFormatEx, SurfaceKind, Usage, Version,
        };
        let mut device = Factory::new(Version::D3d9Ex)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 2, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let dst = device.back_buffer(0).map_err(js)?;
        let mut registry = SharedResources::new();
        let source = device
            .create_render_target_ex(
                &mut registry,
                SurfaceFormatEx {
                    width: 2,
                    height: 1,
                    format: 21,
                    usage: Usage(0),
                },
                0,
                0,
                true,
                None,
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
        let busy = LockFlags(LockFlags::READ_ONLY | LockFlags::DO_NOT_WAIT);
        if !matches!(
            device
                .lock_surface(&mut self.renderer, &source, None, busy)
                .await,
            Err(Error::WAS_STILL_DRAWING)
        ) {
            return Err(js(
                "busy lockable render target did not report WASSTILLDRAWING",
            ));
        }
        let pixels = device
            .lock_surface(
                &mut self.renderer,
                &source,
                None,
                LockFlags(LockFlags::READ_ONLY),
            )
            .await
            .map_err(js)?;
        if pixels.bytes()[..8] != [0, 0, 255, 255, 255, 0, 0, 255] {
            return Err(js("blocking render-target lock returned stale pixels"));
        }
        pixels.unlock().map_err(js)?;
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
    pub async fn verify_d3d9_depth_planes(&mut self) -> Result<(), JsValue> {
        use PixelFormat as F;
        use d3d::programmed::{
            Factory, LockFlags, Pool, PresentationParameters, SurfaceKind, Version,
        };
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, PresentationParameters::windowed(4, 3, F::Argb8888))
            .map_err(js)?;
        let live = d
            .create_surface(4, 3, F::Z24S8, SurfaceKind::Depth, Pool::Default, false)
            .map_err(js)?;
        d.set_depth_stencil(Some(&live)).map_err(js)?;
        d.clear(&mut self.renderer, &[], None, Some(0.25), Some(0xc1))
            .map_err(js)?;
        let plane = |d: &mut d3d::programmed::Device, format| {
            d.create_surface(4, 3, format, SurfaceKind::Plain, Pool::SystemMemory, true)
                .map_err(js)
        };
        let stencil = plane(&mut d, F::Stencil8Lockable)?;
        let z = plane(&mut d, F::Z32FloatLockable)?;
        let region = Rect {
            left: 1,
            top: 1,
            right: 3,
            bottom: 2,
        };
        {
            let mut map = stencil.lock(Some(region), LockFlags(0)).map_err(js)?;
            map.bytes_mut().map_err(js)?[..2].copy_from_slice(&[0x36, 0x9a]);
            map.unlock().map_err(js)?;
            let mut map = z.lock(Some(region), LockFlags(0)).map_err(js)?;
            for (dst, v) in map
                .bytes_mut()
                .map_err(js)?
                .chunks_exact_mut(4)
                .zip([0.75f32, 0.5])
            {
                dst.copy_from_slice(&v.to_le_bytes());
            }
            map.unlock().map_err(js)?;
        }
        let before = self.renderer.statistics().readbacks;
        d.update_surface(&mut self.renderer, &stencil, Some(region), &live, [0, 2])
            .await
            .map_err(js)?;
        d.update_surface(&mut self.renderer, &z, Some(region), &live, [1, 2])
            .await
            .map_err(js)?;
        if self.renderer.statistics().readbacks != before {
            return Err(js("component upload read back its destination"));
        }
        d.update_surface(&mut self.renderer, &live, None, &stencil, [0, 0])
            .await
            .map_err(js)?;
        d.update_surface(&mut self.renderer, &live, None, &z, [0, 0])
            .await
            .map_err(js)?;
        let sm = stencil
            .lock(None, LockFlags(LockFlags::READ_ONLY))
            .map_err(js)?;
        let zm = z.lock(None, LockFlags(LockFlags::READ_ONLY)).map_err(js)?;
        for y in 0..3 {
            for x in 0..4 {
                let expected_stencil = match (x, y) {
                    (0, 2) => 0x36,
                    (1, 2) => 0x9a,
                    _ => 0xc1,
                };
                let expected_depth = match (x, y) {
                    (1, 2) => 0.75,
                    (2, 2) => 0.5,
                    _ => 0.25,
                };
                let i = y * zm.pitch() as usize + x * 4;
                let depth = f32::from_le_bytes(zm.bytes()[i..i + 4].try_into().unwrap());
                if sm.bytes()[y * sm.pitch() as usize + x] != expected_stencil
                    || (depth - expected_depth).abs() > 0.00001
                {
                    return Err(js(format!(
                        "incorrect depth/stencil at ({x}, {y}): {depth}, {}",
                        sm.bytes()[y * sm.pitch() as usize + x]
                    )));
                }
            }
        }
        Ok(())
    }
}
