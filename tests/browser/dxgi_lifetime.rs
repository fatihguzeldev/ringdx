#[wasm_bindgen]
impl Probe {
    pub async fn verify_submitted_shares(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                CpuAccess, Device, MapMode, SharedResourceAccess, SharedTextures, Texture2DDesc,
                TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let f = Factory::new(vec![AdapterDesc::new(23)]).map_err(js)?;
        let producer = Device::new(f.enum_adapter(0).map_err(js)?, renderer);
        let consumer = Device::new(f.enum_adapter(0).map_err(js)?, renderer);
        let shares = SharedTextures::default();
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let mut first = producer.create_texture_2d(desc, None).map_err(js)?;
        let mut second = producer.create_texture_2d(desc, None).map_err(js)?;
        shares.export(&mut first).map_err(js)?;
        shares.enable_nt_sharing(&mut second).map_err(js)?;
        let legacy = first.shared_token().unwrap();
        let handle = shares
            .create_resource_handle(&second, SharedResourceAccess::READ, None)
            .map_err(js)?;
        let token = handle.token();
        let dest = consumer
            .create_texture_2d(
                Texture2DDesc {
                    width: 4,
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let a = producer.immediate_context();
        let b = consumer.immediate_context();
        renderer.compact().map_err(js)?;
        let start = renderer.statistics();
        let producer_lock = second.keyed_mutex().unwrap();
        producer_lock.try_acquire(0).map_err(js)?;
        for (texture, color) in [(&first, [1., 0., 0., 1.]), (&second, [0., 1., 0., 1.])] {
            let view = producer.create_render_target_view(texture).map_err(js)?;
            a.clear_render_target_view(renderer, &view, color)
                .map_err(js)?;
        }
        producer_lock.release(renderer, 7).map_err(js)?;
        drop(producer_lock);
        let imported = shares.open(&consumer, legacy).map_err(js)?.unwrap();
        b.copy_texture_region(renderer, (&dest, 0, [0, 0]), (&imported, 0, None))
            .map_err(js)?;
        renderer.submit_pending().map_err(js)?;
        drop((first, second, imported));
        if shares.open(&consumer, legacy).map_err(js)?.is_some() {
            return Err(js("submitted work kept a legacy token open"));
        }
        let alias = shares.open_resource_handle(&consumer, token).map_err(js)?;
        drop(handle);
        if shares.open_resource_handle(&consumer, token).is_ok() {
            return Err(js("closed NT handle reopened"));
        }
        let consumer_lock = alias.keyed_mutex().unwrap();
        consumer_lock.try_acquire(7).map_err(js)?;
        let before = renderer.statistics().resident_images;
        producer.dxgi_device().trim(renderer).map_err(js)?;
        let after = renderer.statistics().resident_images;
        if after >= before {
            return Err(js(format!(
                "Trim did not evict retired legacy backing ({before} -> {after})"
            )));
        }
        b.copy_texture_region(renderer, (&dest, 0, [2, 0]), (&alias, 0, None))
            .map_err(js)?;
        consumer_lock.release(renderer, 0).map_err(js)?;
        let stats = renderer.statistics();
        if stats.readbacks != start.readbacks
            || stats.texture_bytes_uploaded != start.texture_bytes_uploaded
            || stats.resident_images != after
        {
            return Err(js(
                "retained shared alias required a read, upload or duplicate backing",
            ));
        }
        let map = b
            .map_texture_2d(renderer, &dest, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        for row in 0..2 {
            let at = row * map.row_pitch() as usize;
            if map.bytes().unwrap()[at..at + 16]
                != [
                    0, 0, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255, 0, 255, 0, 255,
                ]
            {
                return Err(js("Trim lost submitted pixels or the live NT texture"));
            }
        }
        map.unmap().map_err(js)
    }

    pub async fn measure_offers(
        &mut self,
        count: u32,
        samples: u32,
        clock: &js_sys::Function,
        release: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{
                Device, OfferPriority, OfferResource, SharedTextures, Texture2DDesc, TextureBind,
                TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
        };
        let now = || {
            clock
                .call0(&JsValue::NULL)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let r = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(33)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, r);
        let ctx = device.immediate_context();
        let registry = SharedTextures::default();
        let desc = Texture2DDesc {
            width: 8,
            height: 8,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        // Consume every restored image before offering it again. A full clear
        // would legally elide the CPU upload that this workload measures.
        let consumer = device.create_texture_2d(desc, None).map_err(js)?;
        let mut batch = Vec::new();
        for _ in 0..count {
            let t = device.create_texture_2d(desc, None).map_err(js)?;
            batch.push(OfferResource::Texture2D(t));
        }
        let mut rows = Vec::new();
        let reads = r.statistics().readbacks;
        for index in 0..=samples {
            let baseline = r.statistics().texture_bytes_uploaded;
            for resource in &batch {
                let OfferResource::Texture2D(t) = resource else {
                    unreachable!()
                };
                ctx.update_texture_2d(
                    r,
                    t,
                    0,
                    None,
                    TextureData {
                        bytes: &[0x5a; 256],
                        row_pitch: 32,
                    },
                )
                .map_err(js)?;
                ctx.copy_texture_2d(r, &consumer, t).map_err(js)?;
            }
            r.wait().await.map_err(js)?;
            let uploaded = r.statistics();
            let upload = uploaded.texture_bytes_uploaded - baseline;
            let begin = now()?;
            registry
                .offer_resources(&device, r, &batch, OfferPriority::Low)
                .map_err(js)?;
            let offered = now()?;
            r.wait().await.map_err(js)?;
            let retired = now()?;
            let freed = registry
                .discard_offered_resources(r, u64::MAX)
                .map_err(js)?;
            let discarded = now()?;
            let remaining = r.statistics().resident_images;
            if uploaded.resident_images.checked_sub(remaining) != Some(count as usize) {
                return Err(js("offer did not release exactly the backing set"));
            }
            // Account for released resident textures before reclaim can allocate
            // replacements. Keep the host observation outside both timers.
            release.call1(&JsValue::NULL, &JsValue::from_f64(freed as f64))?;
            let reclaiming = now()?;
            let results = registry
                .reclaim_resources(&device, r, &batch)
                .await
                .map_err(js)?;
            let reclaimed = now()?;
            if upload != 256 * u64::from(count)
                || freed != upload
                || results.len() != count as usize
                || results.contains(&false)
                || r.statistics().readbacks != reads
            {
                return Err(js(format!("offered {count} textures freed {freed} bytes after uploading {upload}")));
            }
            if index != 0 {
                rows.extend([
                    offered - begin,
                    discarded - retired,
                    reclaimed - reclaiming,
                    freed as f64,
                    upload as f64,
                ]);
            }
        }
        Ok(rows)
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_transfer_retirement(
        &mut self,
        phase: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            dxgi,
            graphics::{Clear, Image, RenderError},
        };
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Waker},
        };
        let mark = |name: &str| -> Result<_, JsValue> {
            let action = phase.call1(&JsValue::NULL, &JsValue::from_str(name))?;
            Ok(wasm_bindgen_futures::JsFuture::from(
                js_sys::Promise::resolve(&action),
            ))
        };
        let r = &mut self.renderer;
        let f = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(4)]).map_err(js)?;
        let device = dxgi::Device::new(f.enum_adapter(0).map_err(js)?, r);
        let original = dxgi::SwapChainDesc {
            width: 8,
            height: 8,
            buffer_count: 1,
            format: PixelFormat::Abgr8888,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Headless,
        };
        let mut chain = f
            .create_swap_chain(&device, r, original)
            .await
            .map_err(js)?;
        let old = chain.get_buffer(0).map_err(js)?.storage_id();
        let request = dxgi::ResizeBuffers {
            buffer_count: 1,
            width: 16,
            height: 8,
            format: None,
        };
        let generation = chain.generation();
        mark("resize")?.await?;
        if chain.resize_buffers(r, request).await != Err(dxgi::Error::OUT_OF_MEMORY) {
            return Err(js("wrong resize failure"));
        }
        {
            let mut resize = pin!(chain.resize_buffers(r, request));
            if resize
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
            {
                return Err(js("resize failed to await validation"));
            }
        }
        mark("canceled")?.await?;
        if chain.desc() != original
            || chain.generation() != generation
            || chain.get_buffer(0).map_err(js)?.storage_id() != old
        {
            return Err(js("failed or canceled resize published a new generation"));
        }
        chain.resize_buffers(r, request).await.map_err(js)?;
        if chain.generation() != generation + 1 {
            return Err(js("replacement generation mismatch"));
        }
        let images = [
            Image::new(8, 8, PixelFormat::Argb8888).map_err(js)?,
            Image::new(8, 8, PixelFormat::Argb8888).map_err(js)?,
        ];
        mark("begin")?.await?;
        for (image, color) in images.iter().zip([[1., 0., 0., 1.], [0., 1., 0., 1.]]) {
            r.clear(Clear {
                target: image,
                depth: None,
                rects: &[],
                color: Some(color),
                z: None,
                stencil: None,
            })
            .map_err(js)?;
            if r.try_synchronize_image(image) != Err(RenderError::WouldBlock) {
                return Err(js("image did not park"));
            }
        }
        r.wait().await.map_err(js)?;
        mark("destroy")?.await?;
        if device.removal_reason().is_ok() {
            return Err(js("GPUDevice.destroy did not retire DXGI device"));
        }
        for image in &images {
            if !matches!(
                r.synchronize_image(image).await,
                Err(RenderError::DeviceLost)
            ) {
                return Err(js("parked read succeeded after loss"));
            }
        }
        if chain.get_buffer(0).is_ok() {
            return Err(js("retired device gave out a back buffer"));
        }
        mark("both maps retired")?.await?;
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_resize_versions(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        float: bool,
        samples: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            dxgi::{AdapterDesc, Factory, Output, ResizeBuffers, SwapChainDesc, SwapEffect},
            graphics::TypedFormat,
        };
        let now = || {
            clock
                .call0(&JsValue::NULL)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let r = &mut self.renderer;
        let f = Factory::new(vec![AdapterDesc::new(51)]).map_err(js)?;
        let d = ringdx::dxgi::Device::new(f.enum_adapter(0).map_err(js)?, r);
        let window = 1757;
        let extent = [canvas.width(), canvas.height()];
        r.register_present_window(window, canvas).map_err(js)?;
        let result = async {
            let format = if float {
                PixelFormat::Typed(TypedFormat::Rgba16Float)
            } else {
                PixelFormat::Abgr8888
            };
            let desc = SwapChainDesc {
                width: 64,
                height: 32,
                buffer_count: 2,
                format,
                effect: SwapEffect::FlipSequential,
                output: Output::Window {
                    handle: window,
                    extent,
                },
            };
            let mut chain = f.create_swap_chain(&d, r, desc).await.map_err(js)?;
            let reads = r.statistics().readbacks;
            let mut rows = Vec::new();
            for pair in 0..=samples {
                for index in 0..2 {
                    let newer = (index + pair) % 2 == 1;
                    let request = ResizeBuffers {
                        buffer_count: 0,
                        width: if pair % 2 == 0 { 80 } else { 96 },
                        height: 48,
                        format: None,
                    };
                    let begin = now()?;
                    if newer {
                        chain
                            .resize_buffers2(r, request, 0, None, None, u32::from(float))
                            .await
                            .map_err(js)?;
                    } else {
                        chain.resize_buffers(r, request).await.map_err(js)?;
                    }
                    let ready = now()?;
                    chain.present(r, 1, 0).await.map_err(js)?;
                    let accepted = now()?;
                    wait_for_flip_canvas(r, window).await?;
                    let retired = now()?;
                    if chain.desc().color_space() != u32::from(float)
                        || r.statistics().readbacks != reads
                    {
                        return Err(js("resize changed color or read back"));
                    }
                    if pair != 0 {
                        rows.extend([
                            f64::from(u32::from(newer)),
                            ready - begin,
                            accepted - ready,
                            retired - ready,
                        ]);
                    }
                }
            }
            Ok(rows)
        }
        .await;
        r.unregister_present_window(window).map_err(js)?;
        result
    }

    pub async fn measure_keyed_handoff(
        &mut self,
        samples: u32,
        clock: &js_sys::Function,
        observe: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d11::{Device, SharedTextures, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
        };
        let now = || {
            clock
                .call0(&JsValue::NULL)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let r = &mut self.renderer;
        let f = Factory::new(vec![AdapterDesc::new(53)]).map_err(js)?;
        let producer = Device::new(f.enum_adapter(0).map_err(js)?, r);
        let consumer = Device::new(f.enum_adapter(0).map_err(js)?, r);
        let shared = SharedTextures::default();
        let desc = Texture2DDesc {
            width: 128,
            height: 128,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let mut image = producer.create_texture_2d(desc, None).map_err(js)?;
        shared.export_keyed(&mut image).map_err(js)?;
        let alias = shared
            .open(&consumer, image.shared_token().unwrap())
            .map_err(js)?
            .unwrap();
        let dest = consumer.create_texture_2d(desc, None).map_err(js)?;
        let view = producer.create_render_target_view(&image).map_err(js)?;
        let first = image.keyed_mutex().unwrap();
        let second = alias.keyed_mutex().unwrap();
        let baseline = r.statistics();
        let mut rows = Vec::new();
        for i in 0..=samples {
            // Exercise the uncontended fast path outside the timed handoff.
            observe.call1(&JsValue::NULL, &JsValue::TRUE)?;
            first.try_acquire(0).map_err(js)?;
            observe.call1(&JsValue::NULL, &JsValue::FALSE)?;
            producer
                .immediate_context()
                .clear_render_target_view(r, &view, [f32::from((i % 2) as u8), 1., 0., 1.])
                .map_err(js)?;
            let begin = now()?;
            first.release(r, 71).map_err(js)?;
            second.try_acquire(71).map_err(js)?;
            let acquired = now()?;
            consumer
                .immediate_context()
                .copy_texture_2d(r, &dest, &alias)
                .map_err(js)?;
            second.release(r, 0).map_err(js)?;
            let submitted = now()?;
            r.wait().await.map_err(js)?;
            if i != 0 {
                rows.extend([acquired - begin, submitted - begin, now()? - begin]);
            }
        }
        let after = r.statistics();
        if after.readbacks != baseline.readbacks
            || after.texture_bytes_uploaded != baseline.texture_bytes_uploaded
        {
            return Err(js("unexpected CPU transfer during producer handoff"));
        }
        Ok(rows)
    }
}
