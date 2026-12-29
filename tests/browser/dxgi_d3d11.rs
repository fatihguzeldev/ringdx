mod fullscreen_flip {
    include!("../support/fullscreen_flip.rs");
}

#[wasm_bindgen]
impl Probe {
    pub fn verify_dxgi_canvas_range(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            graphics::{Image, TypedFormat},
            webgpu::CanvasRange,
        };
        let window = 1704;
        let mut bytes = Vec::new();
        for r in [-0.5f32, 0.25, 1.0, 2.0] {
            for component in [r, 0.0, 0.0, 1.0] {
                bytes.extend_from_slice(&half::f16::from_f32(component).to_le_bytes());
            }
        }
        let image = Image::from_bytes(
            4,
            1,
            PixelFormat::Typed(TypedFormat::Rgba16Float),
            32,
            bytes,
        )
        .map_err(js)?;
        for requested in [CanvasRange::ExtendedSrgb, CanvasRange::Standard] {
            canvas.set_width(4);
            canvas.set_height(1);
            self.renderer
                .register_present_window_with_range(window, canvas.clone(), requested)
                .map_err(js)?;
            let result = (|| {
                let reads = self.renderer.statistics().readbacks;
                for height in [1, 2] {
                    if height == 2 {
                        canvas.set_height(height);
                        if self.renderer.canvas_range(Some(window)).is_some() {
                            return Err(js("stale canvas negotiation after resizing"));
                        }
                    }
                    self.renderer
                        .with_present_window(window, 0, |r| r.present(&image))
                        .map_err(js)?;
                    let selected = self
                        .renderer
                        .canvas_range(Some(window))
                        .ok_or_else(|| js("missing canvas negotiation"))?;
                    if requested == CanvasRange::Standard && selected != requested
                        || self.renderer.statistics().readbacks != reads
                    {
                        return Err(js("canvas range changed or read back during display"));
                    }
                    capture.call1(
                        &JsValue::NULL,
                        &JsValue::from_bool(selected == CanvasRange::ExtendedSrgb),
                    )?;
                }
                Ok(())
            })();
            self.renderer
                .unregister_present_window(window)
                .map_err(js)?;
            result?;
            if self.renderer.canvas_range(Some(window)).is_some() {
                return Err(js("old window retained its canvas range"));
            }
        }
        Ok(())
    }

    pub async fn verify_dxgi_waitable_range(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        mut data: Vec<u8>,
        pitch: u32,
        flags: u32,
    ) -> Result<Vec<u8>, JsValue> {
        use ringdx::webgpu::CanvasRange;
        let frame = if data.is_empty() {
            None
        } else {
            let format = decoded_video_format([32, 32], pitch, flags, &mut data)?;
            let packed = format == PixelFormat::Argb8888;
            Some(fullscreen_flip::VideoFrame {
                bytes: data,
                pitch,
                format: if packed { 87 } else { 103 },
                color_space: if packed {
                    0
                } else {
                    6 + (flags & 2) + ((flags & 4) >> 2)
                },
            })
        };
        let window = 1755;
        canvas.set_width(4);
        canvas.set_height(1);
        let r = &mut self.renderer;
        r.register_present_window_with_range(window, canvas.clone(), CanvasRange::ExtendedSrgb)
            .map_err(js)?;
        let reads = r.statistics().readbacks;
        let mut ranges = Vec::new();
        let result = fullscreen_flip::run(
            r,
            window,
            frame,
            |height| canvas.set_height(height),
            |r| {
                ranges.push(match r.canvas_range(Some(window)) {
                    Some(CanvasRange::ExtendedSrgb) => 1,
                    Some(CanvasRange::Standard) => 0,
                    None => 2,
                })
            },
        )
        .await
        .map_err(js);
        r.unregister_present_window(window).map_err(js)?;
        result?;
        if r.canvas_range(Some(window)).is_some() || r.statistics().readbacks != reads {
            return Err(js(
                "waitable flip retained a canvas or read back to the CPU",
            ));
        }
        Ok(ranges)
    }

    pub async fn verify_dxgi_flip_present1(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 1703;
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = verify_flip_present1(&mut self.renderer, window, capture, maps).await;
        let retired = self.renderer.unregister_present_window(window).map_err(js);
        result.and(retired)
    }

    pub async fn verify_dxgi_output_copy(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::graphics::{Clear, Image, Rect, Renderer as _};

        let source = Image::new(2, 3, PixelFormat::Abgr8888).map_err(js)?;
        let target = Image::new(6, 4, PixelFormat::Argb8888).map_err(js)?;
        let colors = [
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0, 1.0],
        ];
        let readbacks = self.renderer.statistics().readbacks;
        let before_maps = maps.call0(&JsValue::UNDEFINED)?;
        for (index, color) in colors.into_iter().enumerate() {
            let (x, y) = ((index % 2) as u32, (index / 2) as u32);
            self.renderer
                .clear(Clear {
                    target: &source,
                    depth: None,
                    rects: &[Rect {
                        left: x,
                        top: y,
                        right: x + 1,
                        bottom: y + 1,
                    }],
                    color: Some(color),
                    z: None,
                    stencil: None,
                })
                .map_err(js)?;
        }
        self.renderer
            .copy_display_image(&source, &target, 2)
            .map_err(js)?;
        self.renderer.wait().await.map_err(js)?;
        if self.renderer.statistics().readbacks != readbacks
            || maps.call0(&JsValue::UNDEFINED)? != before_maps
        {
            return Err(js("DXGI output copy performed a hidden readback"));
        }
        self.renderer.synchronize_image(&target).await.map_err(js)?;
        let rows = [
            [[0, 255, 255, 255], [255, 0, 0, 255], [0, 0, 255, 255]],
            [[255, 255, 0, 255], [255, 255, 255, 255], [0, 255, 0, 255]],
        ];
        target
            .try_read(|bytes| {
                for y in 0..4 {
                    for x in 0..6 {
                        let start = (y * 6 + x) * 4;
                        if bytes[start..start + 4] != rows[y / 2][x / 2] {
                            return Err(js(format!(
                                "DXGI rotated BGRA pixel {x},{y}: {:?}",
                                &bytes[start..start + 4]
                            )));
                        }
                    }
                }
                Ok(())
            })
            .map_err(js)?
    }

    pub async fn verify_dxgi_reclaim_typed_image(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                CpuAccess, Device, MapMode, OfferPriority, OfferResource, SharedTextures,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device
            .create_texture_unordered_access_view(&texture, 0)
            .map_err(js)?;
        context
            .clear_texture_unordered_access_view_uint(renderer, &view, [42; 4])
            .map_err(js)?;
        let resources = [OfferResource::Texture2D(texture.clone())];
        let registry = SharedTextures::default();
        let initial_reads = renderer.statistics().readbacks;
        registry
            .offer_resources(&device, renderer, &resources, OfferPriority::Low)
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if registry
            .discard_offered_resources(renderer, 16)
            .map_err(js)?
            != 16
        {
            return Err(js(
                "DXGI pressure did not evict retired typed image storage",
            ));
        }
        if registry
            .reclaim_resources(&device, renderer, &resources)
            .await
            .map_err(js)?
            != [true]
        {
            return Err(js("DXGI did not report the evicted typed image discarded"));
        }
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &texture)
            .map_err(js)?;
        if renderer.statistics().readbacks != initial_reads {
            return Err(js("DXGI typed image offering performed a hidden readback"));
        }
        let mapping = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if mapping
            .bytes()
            .is_none_or(|bytes| bytes.iter().any(|&byte| byte != 0))
        {
            return Err(js("DXGI reclaim exposed old typed image contents"));
        }
        mapping.unmap().map_err(js)
    }

    pub async fn verify_dxgi_d3d11(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
        fail_next_allocation: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 73;
        self.renderer
            .register_present_window(window, canvas.clone())
            .map_err(js)?;
        let result = verify_dxgi_back_buffer(
            &mut self.renderer,
            window,
            &canvas,
            capture,
            fail_next_allocation,
        )
        .await;
        let result = match result {
            Ok(()) => verify_dxgi_fullscreen_without_host(
                &mut self.renderer,
                window,
                [canvas.width(), canvas.height()],
                capture,
            )
            .await
            .and_then(|()| verify_dxgi_display_transform(&mut self.renderer, window, capture)),
            Err(error) => Err(error),
        };
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        result.and(cleanup)
    }
}

fn verify_dxgi_display_transform(
    renderer: &mut Renderer,
    window: u64,
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::graphics::{Image, Renderer as _};
    let source = Image::from_bytes(
        2,
        2,
        PixelFormat::Abgr8888,
        8,
        vec![
            64, 0, 0, 255, 128, 0, 0, 255, 192, 0, 0, 255, 255, 0, 0, 255,
        ],
    )
    .map_err(js)?;
    let gamma = std::rc::Rc::new(std::array::from_fn(|channel| {
        std::array::from_fn(|point| {
            if channel == 0 {
                65535 - point as u16 * 257
            } else {
                point as u16 * 257
            }
        })
    }));
    let reads = renderer.statistics().readbacks;
    renderer
        .with_present_window(window, 0, |renderer| {
            renderer.present_display_image(&source, 2, Some(&gamma))
        })
        .map_err(js)?;
    if renderer.statistics().readbacks != reads {
        return Err(js(
            "combined rotation and gamma performed an internal readback",
        ));
    }
    capture.call1(&JsValue::NULL, &JsValue::from_f64(7.0))?;
    Ok(())
}

async fn verify_dxgi_back_buffer(
    renderer: &mut Renderer,
    window: u64,
    canvas: &web_sys::HtmlCanvasElement,
    capture: &js_sys::Function,
    fail_next_allocation: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{direct3d11, dxgi};
    let extent = [canvas.width(), canvas.height()];
    let snapshot =
        dxgi::AdapterSnapshot::for_renderer(dxgi::AdapterDesc::new(7), Vec::new(), renderer);
    let registry = dxgi::AdapterRegistry::new(vec![snapshot]).map_err(js)?;
    let factory = registry.create_factory();
    let adapter = factory.enum_adapter1(0).map_err(js)?;
    let core = ringdx::dxcore::Factory::new(&factory)
        .adapter_by_luid(7)
        .map_err(js)?;
    let d3d11 = direct3d11::qualify_feature_level(renderer, None).is_ok();
    let d3d12 = ringdx::direct3d::d3d12::Device::qualified_feature_level(renderer).is_some();
    if core.is_attribute_supported(&ringdx::dxcore::D3D11_GRAPHICS) != d3d11
        || core.is_attribute_supported(&ringdx::dxcore::D3D12_GRAPHICS) != d3d12
        || core.is_attribute_supported(&ringdx::dxcore::D3D12_CORE_COMPUTE) != d3d12
        || core.is_attribute_supported(&ringdx::dxcore::GPU) != (d3d11 || d3d12)
    {
        return Err(js("DXCore attributes diverged from device admission"));
    }
    let expected_flags = match ringdx::graphics::Renderer::is_fallback_adapter(renderer) {
        Some(true) => 2,
        _ => 0,
    };
    if adapter.desc1().flags() != expected_flags || !factory.is_current() {
        return Err(JsValue::from_str(
            "DXGI snapshot did not report the granted browser adapter",
        ));
    }
    let device = direct3d11::Device::new(adapter, renderer);
    let context = device.immediate_context();
    let before = renderer.statistics();
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width: extent[0],
                height: extent[1],
                format: PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Sequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent,
                },
            },
        )
        .await
        .map_err(js)?;
    let original_desc = chain.desc();
    let original_generation = chain.generation();
    let buffer = chain.get_buffer(0).map_err(js)?;
    let original_id = buffer.storage_id();
    let texture = device.texture_from_back_buffer(buffer).map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    drop(texture);
    let resize = dxgi::ResizeBuffers {
        width: 6,
        height: 3,
        format: None,
        buffer_count: 2,
    };

    context
        .clear_render_target_view(renderer, &view, [1.0, 0.25, 0.0, 1.0])
        .map_err(js)?;
    if !matches!(
        chain.resize_buffers(renderer, resize).await,
        Err(dxgi::Error::INVALID_CALL)
    ) || chain.desc() != original_desc
        || chain.generation() != original_generation
    {
        return Err(js("resize replaced a back buffer retained by a D3D11 view"));
    }
    let batches = renderer.statistics().batches;
    if chain
        .present(renderer, 0, dxgi::PRESENT_TEST)
        .await
        .map_err(js)?
        != dxgi::PresentStatus::Tested
        || chain.present_count() != 0
        || renderer.statistics().batches != batches
    {
        return Err(js(
            "DXGI test present changed frame state or flushed pending drawing",
        ));
    }
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(0.0))?;

    let mut deferred = device.create_deferred_context().map_err(js)?;
    deferred
        .clear_render_target_view(&view, [0.0, 0.5, 1.0, 1.0])
        .map_err(js)?;
    let commands = deferred.finish_command_list().map_err(js)?;
    drop(deferred);
    drop(view);
    if !matches!(
        chain.resize_buffers(renderer, resize).await,
        Err(dxgi::Error::INVALID_CALL)
    ) || chain.generation() != original_generation
    {
        return Err(js("resize ignored an unexecuted D3D11 command list"));
    }
    drop(commands);

    fail_next_allocation.call0(&JsValue::NULL)?;
    if !matches!(
        chain.resize_buffers(renderer, resize).await,
        Err(dxgi::Error::UNSUPPORTED)
    ) || chain.desc() != original_desc
        || chain.generation() != original_generation
        || chain.get_buffer(0).map_err(js)?.storage_id() != original_id
    {
        return Err(js("failed WebGPU preparation changed the back buffer set"));
    }
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(0.0))?;

    chain.resize_buffers(renderer, resize).await.map_err(js)?;
    let buffer = chain.get_buffer(0).map_err(js)?;
    let resized_id = buffer.storage_id();
    if chain.generation() == original_generation
        || resized_id == original_id
        || buffer.extent() != [resize.width, resize.height]
    {
        return Err(js("resize did not publish replacement storage"));
    }
    canvas.set_width(resize.width);
    canvas.set_height(resize.height);
    let texture = device.texture_from_back_buffer(buffer).map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0.0, 0.5, 1.0, 1.0])
        .map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(1.0))?;
    let rotated = chain.get_buffer(0).map_err(js)?;
    let rotated_id = rotated.storage_id();
    let rotated = device.texture_from_back_buffer(rotated).map_err(js)?;
    if rotated_id == resized_id
        || !matches!(view.resource(), direct3d11::TextureResource::Texture2D(resource) if resource.same_object(&rotated))
    {
        return Err(js(
            "present changed the view identity or did not rotate its backing",
        ));
    }

    context
        .clear_render_target_view(renderer, &view, [0.25, 1.0, 0.0, 1.0])
        .map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call1(&JsValue::NULL, &JsValue::from_f64(2.0))?;

    let after = renderer.statistics();
    if after.readbacks != before.readbacks
        || after.texture_bytes_uploaded != before.texture_bytes_uploaded
    {
        return Err(js(
            "DXGI preparation or presentation staged back buffer bytes on the CPU",
        ));
    }
    Ok(())
}

async fn verify_dxgi_fullscreen_without_host(
    renderer: &mut Renderer,
    window: u64,
    extent: [u32; 2],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::abi::{
            ContextMethod, DeviceMethod, Export, Frame, Interface, Process, ReturnValue,
            SwapChainMethod,
        },
        direct3d11::creation::{DRIVER_HARDWARE, SDK_VERSION},
        dxgi::{self, AdapterDesc, Factory},
        graphics::PointerWidth,
    };
    const FEATURE_LEVEL: u32 = 0xb100;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
        let mut process = Process::new(factory);
        let mut host = FeatureLevelGuest {
            width,
            memory: [0; 2048],
            interfaces: Vec::new(),
            window: Some((window, extent)),
        };
        let descriptor = 128;
        let words = [extent[0], extent[1], 60, 1, 28, 0, 0, 1, 0, 0x30, 2];
        for (index, word) in words.into_iter().enumerate() {
            let offset = descriptor + index * 4;
            host.memory[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        let (window_offset, pointer_size) = match width {
            PointerWidth::Bits32 => (44, 4),
            PointerWidth::Bits64 => (48, 8),
        };
        let handle = descriptor + window_offset;
        let tail = handle + pointer_size;
        host.memory[handle..tail].copy_from_slice(&window.to_le_bytes()[..pointer_size]);
        // Request exclusive fullscreen at creation.
        host.memory[tail + 4..tail + 8].copy_from_slice(&1u32.to_le_bytes());
        host.words(232, &[FEATURE_LEVEL]);
        let words = [
            0,
            DRIVER_HARDWARE,
            0,
            0,
            232,
            1,
            SDK_VERSION,
            descriptor as u32,
            16,
            104,
            200,
            112,
        ];
        let frame = match width {
            PointerWidth::Bits32 => {
                host.memory[52..100].copy_from_slice(bytemuck::bytes_of(&words));
                Frame::X86 { stack_pointer: 48 }
            }
            PointerWidth::Bits64 => {
                for (index, value) in words[4..].iter().enumerate() {
                    let start = 40 + index * 8;
                    host.memory[start..start + 8].copy_from_slice(&u64::from(*value).to_le_bytes());
                }
                Frame::X64 {
                    stack_pointer: 0,
                    integer: [0, DRIVER_HARDWARE.into(), 0, 0],
                    xmm_low_word: [0; 4],
                }
            }
        };
        let creation = process
            .invoke_export(
                &mut host,
                renderer,
                Export::D3D11CreateDeviceAndSwapChain,
                frame,
            )
            .await
            .map_err(js)?;
        if creation.value != ReturnValue::HResult(0x087a0001) {
            return Err(js(format!(
                "exclusive DXGI creation did not fall back to windowed: {creation:?}"
            )));
        }
        let swap = host.pointer(16).map_err(js)?;
        process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::GetContainingOutput as u32,
                &[24],
            )
            .await
            .map_err(js)?;
        let target = host.pointer(24).map_err(js)?;
        if host.reference(target).map_err(js)?.interface() != Interface::DxgiOutput {
            return Err(js("DXGI window has no monitor identity"));
        }
        let status = process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::SetFullscreenState as u32,
                &[1, target],
            )
            .await;
        if status != Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into()) {
            return Err(js(format!(
                "a browser canvas claimed exclusive fullscreen: {status:?}"
            )));
        }
        process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::GetFullscreenState as u32,
                &[32, 240],
            )
            .await
            .map_err(js)?;
        if host.memory[32..36] != [0; 4] || host.pointer(240).map_err(js)? != 0 {
            return Err(js("failed fullscreen claim changed guest output state"));
        }
        let present = process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::Present as u32,
                &[0, dxgi::PRESENT_TEST.into()],
            )
            .await
            .map_err(js)?;
        if present != 0 {
            return Err(js(format!(
                "windowed test present returned {present:#x} after failed fullscreen"
            )));
        }
        for object in [
            swap,
            target,
            host.pointer(104).map_err(js)?,
            host.pointer(112).map_err(js)?,
        ] {
            process
                .invoke(&mut host, renderer, object, 2, &[])
                .await
                .map_err(js)?;
        }
        host.memory[tail..tail + 4].copy_from_slice(&1u32.to_le_bytes());
        let creation = process
            .invoke_export(
                &mut host,
                renderer,
                Export::D3D11CreateDeviceAndSwapChain,
                frame,
            )
            .await
            .map_err(js)?;
        let cleanup = if width == PointerWidth::Bits32 { 48 } else { 0 };
        if creation.value != ReturnValue::HResult(0)
            || creation.x86_stack_argument_bytes != cleanup
            || host.memory[200..204] != FEATURE_LEVEL.to_le_bytes()
        {
            return Err(js(format!(
                "combined windowed FL11_1 creation differed for {width:?}: {creation:?}"
            )));
        }
        let swap = host.pointer(16).map_err(js)?;
        let device = host.pointer(104).map_err(js)?;
        let context = host.pointer(112).map_err(js)?;
        let level = process
            .invoke(
                &mut host,
                renderer,
                device,
                DeviceMethod::GetFeatureLevel as u32,
                &[],
            )
            .await
            .map_err(js)?;
        host.memory[208..224].copy_from_slice(&Interface::Device.iid());
        process
            .invoke(
                &mut host,
                renderer,
                swap,
                SwapChainMethod::GetDevice as u32,
                &[208, 224],
            )
            .await
            .map_err(js)?;
        let swap_device = host.pointer(224).map_err(js)?;
        process
            .invoke(
                &mut host,
                renderer,
                context,
                ContextMethod::GetDevice as u32,
                &[224],
            )
            .await
            .map_err(js)?;
        if swap_device != device
            || host.pointer(224).map_err(js)? != device
            || level != u64::from(FEATURE_LEVEL)
        {
            return Err(js(format!(
                "combined FL11_1 creation changed device identity for {width:?}"
            )));
        }
        verify_swap_chain_shader_input(renderer, &mut process, &mut host, swap, extent, capture)
            .await?;

        let reads = renderer.statistics().readbacks;
        // D3D11CreateDeviceAndSwapChain consumes a native DXGI_SAMPLE_DESC.
        // Exercise the native four-sample shadow and the packed eight-sample resolve.
        for (samples, frame_id) in [(4u32, 5.0), (8u32, 6.0)] {
            host.memory[descriptor + 28..descriptor + 32].copy_from_slice(&samples.to_le_bytes());
            host.memory[descriptor + 40..descriptor + 44].copy_from_slice(&1u32.to_le_bytes());
            host.memory[tail + 4..tail + 8].fill(0);
            let created = process
                .invoke_export(
                    &mut host,
                    renderer,
                    Export::D3D11CreateDeviceAndSwapChain,
                    frame,
                )
                .await
                .map_err(js)?;
            if created.value != ReturnValue::HResult(0) {
                return Err(js(format!(
                    "{samples}x discard swap chain failed: {created:?}"
                )));
            }
            let swap = host.pointer(16).map_err(js)?;
            let device = host.pointer(104).map_err(js)?;
            let context = host.pointer(112).map_err(js)?;
            process
                .invoke(
                    &mut host,
                    renderer,
                    swap,
                    SwapChainMethod::GetDesc as u32,
                    &[1480],
                )
                .await
                .map_err(js)?;
            if host.memory[1508..1512] != samples.to_le_bytes() {
                return Err(js("swap chain projected an incorrect sample count"));
            }
            host.memory[208..224].copy_from_slice(&Interface::Texture2D.iid());
            process
                .invoke(
                    &mut host,
                    renderer,
                    swap,
                    SwapChainMethod::GetBuffer as u32,
                    &[0, 208, 120],
                )
                .await
                .map_err(js)?;
            let target = host.pointer(120).map_err(js)?;
            process
                .invoke(&mut host, renderer, target, 10, &[1480])
                .await
                .map_err(js)?;
            if host.memory[1500..1504] != samples.to_le_bytes() {
                return Err(js("back buffer lost the swap chain's sample count"));
            }
            process
                .invoke(
                    &mut host,
                    renderer,
                    device,
                    DeviceMethod::CreateRenderTargetView as u32,
                    &[target, 0, 120],
                )
                .await
                .map_err(js)?;
            let target = host.pointer(120).map_err(js)?;
            let color = if samples == 4 {
                [0.25f32, 1., 0., 1.]
            } else {
                [1., 0., 0.25, 1.]
            };
            host.memory[1360..1376].copy_from_slice(bytemuck::bytes_of(&color));
            process
                .invoke(
                    &mut host,
                    renderer,
                    context,
                    ContextMethod::ClearRenderTargetView as u32,
                    &[target, 1360],
                )
                .await
                .map_err(js)?;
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
            if renderer.statistics().readbacks != reads {
                return Err(js("multisample presentation read back samples to resolve"));
            }
            capture.call1(&JsValue::NULL, &JsValue::from_f64(frame_id))?;
        }
    }
    Ok(())
}

async fn verify_swap_chain_shader_input(
    renderer: &mut Renderer,
    process: &mut ringdx::direct3d11::abi::Process,
    host: &mut FeatureLevelGuest,
    swap: u64,
    extent: [u32; 2],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{ContextMethod, DeviceMethod, Interface, SwapChainMethod};

    macro_rules! call {
        ($object:expr, $method:expr, $args:expr) => {
            process
                .invoke(host, renderer, $object, $method as u32, $args)
                .await
                .map_err(js)?
        };
    }
    fn store_pointer(host: &mut FeatureLevelGuest, offset: usize, value: u64) {
        let size = host.pointer_bytes();
        host.memory[offset..offset + size].copy_from_slice(&value.to_le_bytes()[..size]);
    }

    let device = host.pointer(104).map_err(js)?;
    let context = host.pointer(112).map_err(js)?;
    let out = 120;
    host.memory[208..224].copy_from_slice(&Interface::Texture2D.iid());
    call!(swap, SwapChainMethod::GetBuffer, &[0, 208, out]);
    let target = host.pointer(out).map_err(js)?;
    call!(
        device,
        DeviceMethod::CreateRenderTargetView,
        &[target, 0, out]
    );
    let target = host.pointer(out).map_err(js)?;
    call!(swap, SwapChainMethod::GetBuffer, &[1, 208, out]);
    let source = host.pointer(out).map_err(js)?;
    call!(source, 10, &[1440]);
    if host.memory[1472..1476] != 8u32.to_le_bytes() {
        return Err(js(
            "sequential read-only swap buffer did not report SHADER_RESOURCE bind",
        ));
    }
    call!(
        device,
        DeviceMethod::CreateShaderResourceView,
        &[source, 0, out]
    );
    let source_view = host.pointer(out).map_err(js)?;
    call!(source_view, 7, &[out]);
    if host.pointer(out).map_err(js)? != source {
        return Err(js("swap-buffer SRV GetResource changed COM identity"));
    }

    let vertex = modern_shader_bytes::position_only_vertex_shader();
    host.memory[256..256 + vertex.len()].copy_from_slice(&vertex);
    call!(
        device,
        DeviceMethod::CreateVertexShader,
        &[256, vertex.len() as u64, 0, out]
    );
    let vs = host.pointer(out).map_err(js)?;
    let pixel = modern_shader_bytes::load_pixel_shader(3, [0, 0, 0, 0]);
    host.memory[544..544 + pixel.len()].copy_from_slice(&pixel);
    call!(
        device,
        DeviceMethod::CreatePixelShader,
        &[544, pixel.len() as u64, 0, out]
    );
    let ps = host.pointer(out).map_err(js)?;
    host.memory[1000..1009].copy_from_slice(b"POSITION\0");
    store_pointer(host, 1024, 1000);
    let words = 1024 + host.pointer_bytes();
    host.memory[words..words + 24].copy_from_slice(bytemuck::bytes_of(&[0u32, 2, 0, 0, 0, 0]));
    call!(
        device,
        DeviceMethod::CreateInputLayout,
        &[1024, 1, 256, vertex.len() as u64, out]
    );
    let layout = host.pointer(out).map_err(js)?;

    let triangle = [
        [-1f32, -1., 0.5, 1.],
        [3., -1., 0.5, 1.],
        [-1., 3., 0.5, 1.],
    ];
    host.memory[1104..1152].copy_from_slice(bytemuck::bytes_of(&triangle));
    store_pointer(host, 1160, 1104);
    host.memory[1184..1208].copy_from_slice(bytemuck::bytes_of(&[48u32, 1, 1, 0, 0, 0]));
    call!(device, DeviceMethod::CreateBuffer, &[1184, 1160, out]);
    let buffer = host.pointer(out).map_err(js)?;
    host.memory[1248..1272].copy_from_slice(bytemuck::bytes_of(&[
        0f32,
        0.,
        extent[0] as f32,
        extent[1] as f32,
        0.,
        1.,
    ]));
    host.memory[1280..1320].copy_from_slice(bytemuck::bytes_of(&[3u32, 1, 0, 0, 0, 0, 1, 0, 0, 0]));
    call!(device, DeviceMethod::CreateRasterizerState, &[1280, out]);
    let raster = host.pointer(out).map_err(js)?;

    store_pointer(host, 1328, target);
    store_pointer(host, 1336, source_view);
    store_pointer(host, 1344, buffer);
    host.memory[1352..1356].copy_from_slice(&16u32.to_le_bytes());
    host.memory[1360..1376].copy_from_slice(bytemuck::bytes_of(&[0.25f32, 0.5, 1., 1.]));
    call!(
        context,
        ContextMethod::ClearRenderTargetView,
        &[target, 1360]
    );
    call!(swap, SwapChainMethod::Present, &[0, 0]);
    call!(context, ContextMethod::IASetInputLayout, &[layout]);
    call!(
        context,
        ContextMethod::IASetVertexBuffers,
        &[0, 1, 1344, 1352, 1356]
    );
    call!(context, ContextMethod::IASetPrimitiveTopology, &[4]);
    call!(context, ContextMethod::VSSetShader, &[vs, 0, 0]);
    call!(context, ContextMethod::PSSetShader, &[ps, 0, 0]);
    call!(context, ContextMethod::RSSetState, &[raster]);
    call!(context, ContextMethod::RSSetViewports, &[1, 1248]);
    call!(context, ContextMethod::OMSetRenderTargets, &[1, 1328, 0]);
    call!(context, ContextMethod::PSSetShaderResources, &[4, 1, 1336]);
    for frame in [3., 4.] {
        call!(context, ContextMethod::Draw, &[3, 0]);
        call!(swap, SwapChainMethod::Present, &[0, 0]);
        capture.call1(&JsValue::NULL, &JsValue::from_f64(frame))?;
    }
    Ok(())
}

async fn verify_flip_present1(
    renderer: &mut Renderer,
    window: u64,
    capture: &js_sys::Function,
    maps: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{direct3d11, dxgi, graphics::Rect};
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(7)]).map_err(js)?;
    let device = direct3d11::Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let context = device.immediate_context();
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width: 4,
                height: 2,
                format: PixelFormat::Abgr8888,
                buffer_count: 3,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent: [4, 2],
                },
            },
        )
        .await
        .map_err(js)?;
    let buffer = chain.get_buffer(0).map_err(js)?;
    let texture = device
        .texture_from_back_buffer(buffer.clone())
        .map_err(js)?;
    let source = |colors: [u8; 8]| {
        let pixels: [[u8; 4]; 8] = colors.map(|red| [red, 0, 0, 255]);
        device
            .create_texture_2d(
                direct3d11::Texture2DDesc {
                    width: 4,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: direct3d11::TextureBind::SHADER_RESOURCE,
                    usage: direct3d11::TextureUsage::Immutable,
                },
                Some(&[direct3d11::TextureData {
                    bytes: pixels.as_flattened(),
                    row_pitch: 16,
                }]),
            )
            .map_err(js)
    };
    let initial = source([10, 20, 30, 40, 50, 60, 70, 80])?;
    let update = source([0, 0, 217, 0, 193, 0, 0, 0])?;
    let before = maps.call0(&JsValue::UNDEFINED)?;
    let readbacks = renderer.statistics().readbacks;
    let storage = buffer.storage_id();
    context
        .copy_texture_region(renderer, (&texture, 0, [0; 2]), (&initial, 0, None))
        .map_err(js)?;
    chain.present(renderer, 1, 0).await.map_err(js)?;
    if storage == buffer.storage_id() {
        return Err(js("DXGI flip did not rotate the stable buffer view"));
    }
    wait_for_flip_canvas(renderer, window).await?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(0.))?;
    context
        .copy_texture_region(renderer, (&texture, 0, [0; 2]), (&update, 0, None))
        .map_err(js)?;
    let params = dxgi::PresentParameters {
        dirty: &[
            Rect {
                left: 2,
                top: 0,
                right: 3,
                bottom: 1,
            },
            Rect {
                left: 0,
                top: 1,
                right: 1,
                bottom: 2,
            },
        ],
        scroll: Some(dxgi::PresentScroll {
            destination: Rect {
                left: 1,
                top: 0,
                right: 4,
                bottom: 2,
            },
            offset: [1, 0],
        }),
    };
    chain
        .present1(renderer, 1, dxgi::PRESENT_TEST, params)
        .await
        .map_err(js)?;
    if chain.present_count() != 1 {
        return Err(js("DXGI_PRESENT_TEST accepted a frame"));
    }
    chain.present1(renderer, 1, 0, params).await.map_err(js)?;
    wait_for_flip_canvas(renderer, window).await?;
    capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(1.))?;

    let tiny = source([0, 0, 0, 0, 0, 0, 241, 151])?;
    for (frame, left, scroll, expected_bytes) in [
        (2., 3, None, 4),
        (
            3.,
            2,
            Some(dxgi::PresentScroll {
                destination: Rect {
                    left: 1,
                    top: 1,
                    right: 3,
                    bottom: 2,
                },
                offset: [1, 0],
            }),
            20,
        ),
    ] {
        context
            .copy_texture_region(renderer, (&texture, 0, [0; 2]), (&tiny, 0, None))
            .map_err(js)?;
        let bytes = renderer.statistics().flip_history_copy_bytes;
        chain
            .present1(
                renderer,
                1,
                0,
                dxgi::PresentParameters {
                    dirty: &[Rect {
                        left,
                        top: 1,
                        right: left + 1,
                        bottom: 2,
                    }],
                    scroll,
                },
            )
            .await
            .map_err(js)?;
        let copied = renderer.statistics().flip_history_copy_bytes - bytes;
        if copied != expected_bytes {
            return Err(js(format!(
                "DXGI flip copied {copied} history bytes, expected {expected_bytes}"
            )));
        }
        wait_for_flip_canvas(renderer, window).await?;
        capture.call1(&JsValue::UNDEFINED, &JsValue::from_f64(frame))?;
    }
    if renderer.statistics().readbacks != readbacks || maps.call0(&JsValue::UNDEFINED)? != before {
        return Err(js("DXGI incremental flip performed a hidden readback"));
    }
    Ok(())
}

async fn wait_for_flip_canvas(renderer: &mut Renderer, window: u64) -> Result<(), JsValue> {
    use ringdx::graphics::Renderer as _;
    let tick = renderer
        .with_present_window(window, 0, |renderer| renderer.next_display_refresh(2))
        .map_err(js)?
        .ok_or_else(|| js("DXGI flip fixture lost its virtual compositor clock"))?;
    tick.wait().await;
    renderer.wait().await.map_err(js)
}
