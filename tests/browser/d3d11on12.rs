#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11on12(&mut self, counters: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, HeapType, QueueType, ResourceState as S, Transition},
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, MapMode, TextureResource,
                on12::ResourceFlags,
            },
            dxgi::{AdapterDesc, Factory, Output, SwapChainDesc, SwapEffect},
            graphics::SignedRect,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(1112)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let native = Devices::default()
            .create(11, adapter.clone(), renderer)
            .map_err(js)?;
        let queue = native
            .create_command_queue(QueueType::Direct, 0, 0)
            .map_err(js)?;
        let device =
            Device::bind_on12(&native, renderer, std::slice::from_ref(&queue), 0).map_err(js)?;
        let ctx = device.immediate_context();
        let source = native
            .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
            .map_err(js)?;
        source
            .write(0, bytemuck::bytes_of(&[u32::MAX, 0, 1, 1]))
            .map_err(js)?;
        // All three views share one physical buffer. Neither the GPU-written
        // dispatch arguments nor the atomic destination starts at heap zero.
        let heap = native
            .create_buffer_heap(HeapType::Default, 3 * 65536)
            .map_err(js)?;
        let placed = |base| {
            native
                .create_placed_buffer(&heap, base, 16, S::COMMON)
                .map_err(js)
        };
        let args = placed(65536)?;
        let allocator = native
            .create_command_allocator(QueueType::Direct)
            .map_err(js)?;
        let desc = BufferDesc {
            byte_width: 16,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let result = device
            .create_wrapped_buffer(
                &placed(2 * 65536)?,
                ResourceFlags {
                    bind: BufferBind::UNORDERED_ACCESS.0,
                    misc: 0x40,
                    stride: 4,
                    ..Default::default()
                },
                S::UNORDERED_ACCESS,
                S::COMMON,
            )
            .map_err(js)?;
        ctx.update_buffer_with_renderer(renderer, &result, bytemuck::bytes_of(&[0u32, 7, 8, 9]))
            .map_err(js)?;
        let output = device
            .create_buffer_unordered_access_view(&result, 0..1)
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let consumer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(13))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&consumer)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&output))
            .map_err(js)?;
        let maps = || -> Result<u32, JsValue> {
            Ok(js_sys::Uint32Array::new(&counters.call0(&JsValue::UNDEFINED)?).get_index(0))
        };
        let before = (maps()?, renderer.statistics().readbacks);
        let mut wrapped = None;
        for width in [3, 7] {
            let mut list = native.create_command_list(0, &allocator).map_err(js)?;
            list.copy_buffer_region(&args, 0, &source, 0, 16);
            list.transition_buffer(&args, S::COPY_DEST, S::UNORDERED_ACCESS, Transition::Full);
            let producer = native
                .create_compute_pipeline(&modern_shader_bytes::compute_store_raw_word(width))
                .map_err(js)?;
            let table = producer.create_table().map_err(js)?;
            table.write_uav(0, Some((&args, 4..8))).map_err(js)?;
            list.set_compute_table(&table);
            list.dispatch([1, 1, 1]);
            list.transition_buffer(
                &args,
                S::UNORDERED_ACCESS,
                S::INDIRECT_ARGUMENT,
                Transition::Full,
            );
            list.close().map_err(js)?;
            queue.execute_command_lists(&[&list]).map_err(js)?;
            native.submit(renderer).map_err(js)?;
            if wrapped.is_none() {
                wrapped = Some(
                    device
                        .create_wrapped_buffer(
                            &args,
                            ResourceFlags {
                                misc: 0x10,
                                ..Default::default()
                            },
                            S::INDIRECT_ARGUMENT,
                            S::COMMON,
                        )
                        .map_err(js)?,
                );
            }
            let indirect = wrapped.as_ref().unwrap();
            device
                .acquire_wrapped_resources(&[TextureResource::Buffer(indirect.clone())])
                .map_err(js)?;
            ctx.dispatch_indirect(renderer, indirect, 4).map_err(js)?;
            device
                .release_wrapped_resources(Some(&[TextureResource::Buffer(indirect.clone())]))
                .map_err(js)?;
            ctx.flush(renderer).map_err(js)?;
        }
        let copied = device
            .create_wrapped_buffer(&placed(0)?, Default::default(), S::COPY_DEST, S::COMMON)
            .map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &copied, &result)
            .map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staging, &copied)
            .map_err(js)?;
        device.release_wrapped_resources(None).map_err(js)?;
        ctx.flush(renderer).map_err(js)?;
        if before != (maps()?, renderer.statistics().readbacks) {
            return Err(js("On12 read the GPU-produced argument stream"));
        }
        let map = ctx
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&[10u32 * 13, 7, 8, 9]) {
            return Err(js(
                "On12 did not preserve placed argument and output ranges",
            ));
        }
        map.unmap().map_err(js)?;

        // D3D11 renders all four samples of the existing D3D12 allocation.
        // D3D12 resolves that exact allocation after the release reaches Flush.
        let msaa = native
            .create_texture_2d([4, 4], PixelFormat::Abgr8888, 4, 1, S::COMMON)
            .map_err(js)?;
        let resolved = native
            .create_render_target(4, 4, PixelFormat::Abgr8888, S::RESOLVE_DEST)
            .map_err(js)?;
        let before = (maps()?, renderer.statistics().readbacks);
        let samples = device
            .create_wrapped_texture(
                &msaa,
                Default::default(),
                S::RENDER_TARGET,
                S::RESOLVE_SOURCE,
            )
            .map_err(js)?;
        let rtv = device.create_render_target_view(&samples).map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.])
            .map_err(js)?;
        verify_wrapped_draw(renderer, &native, &device, &samples)?;
        device
            .release_wrapped_resources(Some(&[TextureResource::Texture2D(samples)]))
            .map_err(js)?;
        ctx.flush(renderer).map_err(js)?;
        let mut list = native.create_command_list(0, &allocator).map_err(js)?;
        list.resolve_subresource(&resolved, &msaa);
        list.close().map_err(js)?;
        queue.execute_command_lists(&[&list]).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        if before != (maps()?, renderer.statistics().readbacks)
            || resolved.read_pixels(renderer).await.map_err(js)? != [0, 255, 0, 255].repeat(16)
        {
            return Err(js("D3D11On12 four-sample color was lost during resolve"));
        }

        verify_wrapped_sparse(renderer, &native, &device).await?;

        let color = native
            .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
            .map_err(js)?;
        let wrap = || {
            device
                .create_wrapped_texture(
                    &color,
                    ResourceFlags {
                        misc: 0x100,
                        ..Default::default()
                    },
                    S::RENDER_TARGET,
                    S::COMMON,
                )
                .map_err(js)
        };
        let first = wrap()?;
        let alias = wrap()?;
        let a = first
            .keyed_mutex()
            .ok_or_else(|| js("missing 11On12 keyed mutex"))?;
        let b = alias
            .keyed_mutex()
            .ok_or_else(|| js("missing 11On12 alias mutex"))?;
        let before = (maps()?, renderer.statistics().readbacks);
        a.try_acquire(0).map_err(js)?;
        if b.try_acquire(0).is_ok() || device.unwrap_underlying_resource(&alias, &queue).is_ok() {
            return Err(js("keyed alias bypassed ownership"));
        }
        let view = device.create_render_target_view(&alias).map_err(js)?;
        ctx.clear_render_target_view(renderer, &view, [1., 0., 1., 1.])
            .map_err(js)?;
        let key = 1u64 << 44;
        b.release(renderer, key).map_err(js)?;
        if color.state() != S::COMMON || a.try_acquire(0).is_ok() {
            return Err(js("keyed release did not publish output state"));
        }
        a.try_acquire(key).map_err(js)?;
        a.release(renderer, 2).map_err(js)?;
        if before != (maps()?, renderer.statistics().readbacks)
            || color.read_pixels(renderer).await.map_err(js)? != [255, 0, 255, 255].repeat(16)
        {
            return Err(js("keyed 11On12 handoff lost the native backing"));
        }

        let mut chain = factory
            .create_swap_chain_for_queue(
                &queue,
                renderer,
                SwapChainDesc {
                    width: 4,
                    height: 4,
                    format: PixelFormat::Abgr8888,
                    buffer_count: 2,
                    effect: SwapEffect::FlipSequential,
                    output: Output::Headless,
                },
            )
            .await
            .map_err(js)?;
        let target = native
            .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
            .map_err(js)?;
        let mut list = native.create_command_list(0, &allocator).map_err(js)?;
        list.transition_texture(&target, S::PRESENT, S::RENDER_TARGET, Transition::Full);
        list.clear_render_target(&target, [0., 1., 0., 1.]);
        list.close().map_err(js)?;
        queue.execute_command_lists(&[&list]).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        let usage = || {
            adapter
                .query_video_memory_info(11, 0, 0)
                .map(|i| i.current_usage)
                .map_err(js)
        };
        let before = (
            usage()?,
            renderer.statistics().texture_bytes_uploaded,
            renderer.statistics().readbacks,
        );
        let color = device
            .create_wrapped_texture(&target, Default::default(), S::RENDER_TARGET, S::PRESENT)
            .map_err(js)?;
        let view = device.create_render_target_view(&color).map_err(js)?;
        let unwrapped = device
            .unwrap_underlying_resource(&color, &queue)
            .map_err(js)?;
        if !unwrapped.same_object(&target) || chain.present(renderer, 0, 0).await.is_ok() {
            return Err(js("checkout lost identity or permitted presentation"));
        }
        device.return_underlying_resource(&color, &[]).map_err(js)?;
        ctx.clear_render_target_rects(
            renderer,
            &view,
            [1., 0., 0., 1.],
            &[SignedRect::new(0, 0, 2, 4)],
        )
        .map_err(js)?;
        device.release_wrapped_resources(None).map_err(js)?;
        ctx.flush(renderer).map_err(js)?;
        if before
            != (
                usage()?,
                renderer.statistics().texture_bytes_uploaded,
                renderer.statistics().readbacks,
            )
        {
            return Err(js(
                "On12 duplicated or transferred its swap-chain allocation",
            ));
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        let done = native.create_fence(0, 0).map_err(js)?;
        queue.signal(&done, 1).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        done.wait(1).map_err(js)?.wait().await.map_err(js)?;
        let pixels = target.read_pixels(renderer).await.map_err(js)?;
        let row = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
        ]
        .concat();
        if pixels != row.repeat(4) {
            return Err(js(format!("On12 overlay pixels {pixels:?}")));
        }
        // Both interfaces submit to the same direct queue. Drain the browser
        // before each negative assertion so a slow callback cannot hide a bypass.
        use ringdx::graphics::fence::{FenceBroker, GENERIC_ALL};
        let broker = FenceBroker::default();
        let gate = native.create_fence(0, 1).map_err(js)?;
        let handle = gate
            .create_shared_handle(&broker, GENERIC_ALL)
            .map_err(js)?;
        let gate11 = device
            .open_shared_fence(&broker, handle.token())
            .map_err(js)?;
        drop(handle);
        let done11 = device.create_fence(0, 0).map_err(js)?;
        queue.wait(&gate, 3).map_err(js)?;
        ctx.signal(renderer, &done11, 17).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if done11.completed_value() != 0 {
            return Err(js("11On12 signal passed a native wait"));
        }
        gate.signal(3).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        done11.wait(17).map_err(js)?.wait().await.map_err(js)?;

        ctx.wait(&gate11, 5).map_err(js)?;
        ctx.wait(&gate11, 4).map_err(js)?;
        queue.signal(&done, 23).map_err(js)?;
        native.submit(renderer).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if done.completed_value() != 1 {
            return Err(js("native signal passed an 11On12 wait"));
        }
        gate.signal(5).map_err(js)?;
        ctx.wait_ready().await.map_err(js)?;
        native.submit(renderer).map_err(js)?;
        done.wait(23).map_err(js)?.wait().await.map_err(js)?;
        Ok(())
    }

    pub fn measure_d3d11on12(
        &mut self,
        clock: &js_sys::Function,
        iterations: u32,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, ResourceState as S},
            direct3d11::{Device, TextureResource},
            dxgi::{AdapterDesc, Factory},
        };
        if !matches!(iterations, 1000 | 10_000) {
            return Err(js("invalid On12 iterations"));
        }
        let now = || {
            clock
                .call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(1112)])
            .map_err(js)?
            .enum_adapter(0)
            .map_err(js)?;
        let native = Devices::default()
            .create(11, adapter, renderer)
            .map_err(js)?;
        let device = Device::bind_on12(&native, renderer, &[], 0).map_err(js)?;
        let ctx = device.immediate_context();
        let target = native
            .create_render_target(64, 64, PixelFormat::Abgr8888, S::COMMON)
            .map_err(js)?;
        let texture = device
            .create_wrapped_texture(&target, Default::default(), S::RENDER_TARGET, S::PRESENT)
            .map_err(js)?;
        let view = device.create_render_target_view(&texture).map_err(js)?;
        let resources = [TextureResource::Texture2D(texture)];
        let mut samples = Vec::with_capacity(100);
        let start = now()?;
        for _ in 0..100 {
            let begin = now()?;
            for _ in 0..iterations / 100 {
                device.acquire_wrapped_resources(&resources).map_err(js)?;
                device
                    .release_wrapped_resources(Some(&resources))
                    .map_err(js)?;
            }
            samples.push((now()? - begin) * 100_000. / f64::from(iterations));
        }
        let total = now()? - start;
        samples.sort_by(f64::total_cmp);
        let mut result = vec![total, samples[94]];
        for _ in 0..2 {
            let begin = now()?;
            device.acquire_wrapped_resources(&resources).map_err(js)?;
            ctx.clear_render_target_view(renderer, &view, [1., 0., 0., 1.])
                .map_err(js)?;
            device
                .release_wrapped_resources(Some(&resources))
                .map_err(js)?;
            ctx.flush(renderer).map_err(js)?;
            result.push(now()? - begin);
        }
        Ok(result)
    }
}

async fn verify_wrapped_sparse(
    renderer: &mut Renderer,
    native: &ringdx::direct3d::d3d12::Device,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d::d3d12::{
            HeapType, QueueType, Reserved, ResourceState as S, TextureHeap, TileHeap,
        },
        direct3d11::on12::ResourceFlags,
        graphics::{
            BufferImageCopy, Rect,
            tiled::{TILE_BYTES as PAGE, TileCoordinate, TileRange, TileRangeKind, TileRegion},
        },
    };
    fn stage<E: std::fmt::Debug>(name: &'static str) -> impl FnOnce(E) -> JsValue {
        move |error| js(format!("{name} failed with {error:?}"))
    }
    if device.tiled_resources_tier() == 0 {
        return Ok(());
    }
    let queue = &device
        .direct_queues()
        .map_err(stage(concat!("wrapped sparse line ", line!())))?[0];
    let ctx = device.immediate_context();
    let buffer = native
        .create_reserved_buffer(PAGE * 2, S::COMMON, true)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let texture = native
        .create_reserved_texture_2d([256, 128], PixelFormat::Abgr8888, 1, S::COMMON)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let buffers = native
        .create_buffer_heap(HeapType::Default, PAGE)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let images = TextureHeap::new(native, PAGE.into(), PAGE.into(), 0x84)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let start = TileCoordinate::default();
    for (resource, heap) in [
        (Reserved::Buffer(&buffer), TileHeap::Buffers(&buffers)),
        (Reserved::Texture(&texture), TileHeap::Textures(&images)),
    ] {
        queue
            .update_tile_mappings(
                resource,
                &[(
                    start,
                    TileRegion {
                        tiles: 1,
                        box_size: None,
                    },
                )],
                Some(heap),
                vec![TileRange {
                    count: 1,
                    kind: TileRangeKind::Sequential { first_tile: 0 },
                }],
            )
            .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    }
    native
        .submit(renderer)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let before = renderer.statistics().readbacks;
    let storage = device
        .create_wrapped_buffer(
            &buffer,
            ResourceFlags {
                misc: 0x20,
                ..Default::default()
            },
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
        )
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let color = device
        .create_wrapped_texture(
            &texture,
            Default::default(),
            S::RENDER_TARGET,
            S::COPY_SOURCE,
        )
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let output = device
        .create_buffer_unordered_access_view(&storage, PAGE / 4 - 4..PAGE / 4 + 1)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let rtv = device
        .create_render_target_view(&color)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    // Both operations straddle the boundary between a resident and a null page.
    ctx.clear_unordered_access_view_uint(renderer, &output, [0x12345678; 4])
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    device
        .release_wrapped_resources(None)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    ctx.flush(renderer)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let readback = native
        .create_buffer(HeapType::Readback, 520, S::COPY_DEST)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let allocator = native
        .create_command_allocator(QueueType::Direct)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    let mut list = native
        .create_command_list(0, &allocator)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    list.copy_buffer_region(&readback, 0, &buffer, PAGE - 4, 8);
    list.copy_buffer_texture(
        &readback,
        &texture,
        BufferImageCopy {
            offset: 512,
            pitch: 256,
            region: Rect {
                left: 127,
                top: 0,
                right: 129,
                bottom: 1,
            },
            to_image: false,
        },
    );
    list.close()
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    queue
        .execute_command_lists(&[&list])
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    native
        .submit(renderer)
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    if renderer.statistics().readbacks != before {
        return Err(js("D3D11On12 sparse clears read back before Map"));
    }
    let data = readback
        .readback(renderer, 0, 520)
        .await
        .map_err(stage(concat!("wrapped sparse line ", line!())))?;
    if data[..8] != 0x12345678u64.to_le_bytes() || data[512..] != 0xff0000ffu64.to_le_bytes() {
        return Err(js(format!(
            "D3D11On12 sparse buffer {:?}, color {:?}",
            &data[..8],
            &data[512..]
        )));
    }
    Ok(())
}

// Retain the packet across checkout. The triangle is in the second page,
// so fetching vertices from the physical heap base produces no coverage.
fn verify_wrapped_draw(
    renderer: &mut Renderer,
    native: &ringdx::direct3d::d3d12::Device,
    device: &ringdx::direct3d11::Device,
    target: &ringdx::direct3d11::Texture2D,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d::d3d12::{HeapType, ResourceState as S},
        direct3d11::{
            BufferBind, Error, InputElement, StreamOutputElement, StreamOutputTarget,
            TextureResource, on12::ResourceFlags,
        },
        graphics::{
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
    };
    let ctx = device.immediate_context();
    let heap = native
        .create_buffer_heap(HeapType::Default, 3 * 65536)
        .map_err(js)?;
    let input = native
        .create_placed_buffer(&heap, 65536, 48, S::COMMON)
        .map_err(js)?;
    let vertices = device
        .create_wrapped_buffer(
            &input,
            ResourceFlags {
                bind: BufferBind::VERTEX.0,
                ..Default::default()
            },
            S::VERTEX_AND_CONSTANT_BUFFER,
            S::COMMON,
        )
        .map_err(js)?;
    let triangle = [
        [-1.0f32, 1., 0.5, 1.],
        [3., 1., 0.5, 1.],
        [-1., -3., 0.5, 1.],
    ];
    ctx.update_buffer_with_renderer(renderer, &vertices, bytemuck::bytes_of(&triangle))
        .map_err(js)?;
    let vs = device
        .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
        .map_err(js)?;
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([
            0., 1., 0., 1.,
        ]))
        .map_err(js)?;
    let layout = device
        .create_input_layout(
            &[InputElement {
                semantic: "POSITION",
                semantic_index: 0,
                format: VertexFormat::Float4,
                slot: 0,
                offset: 0,
                per_instance: false,
            }],
            &vs,
        )
        .map_err(js)?;
    let rtv = device.create_render_target_view(target).map_err(js)?;
    ctx.set_render_target(Some(&rtv)).map_err(js)?;
    ctx.set_input_layout(Some(&layout)).map_err(js)?;
    ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
    ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
    ctx.set_vertex_buffer(0, Some(&vertices), 16, 0)
        .map_err(js)?;
    ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
    ctx.set_viewport(Some(Viewport {
        x: 0.,
        y: 0.,
        width: 4.,
        height: 4.,
        near: 0.,
        far: 1.,
    }))
    .map_err(js)?;
    ctx.draw(renderer, 3, 0).map_err(js)?;
    let queue = &device.direct_queues().map_err(js)?[0];
    let _checked = device
        .unwrap_underlying_resource(target, queue)
        .map_err(js)?;
    if ctx.draw(renderer, 3, 0) != Err(Error::INVALID_CALL) {
        return Err(js("Retained D3D11 draw reused a checked-out target"));
    }
    device.return_underlying_resource(target, &[]).map_err(js)?;
    ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
        .map_err(js)?;
    ctx.draw(renderer, 3, 0).map_err(js)?;
    // Capture positions into a third page, then consume both that page
    // and the filled-size cursor through DrawAuto without a CPU read.
    let output = native
        .create_placed_buffer(&heap, 2 * 65536, 48, S::COMMON)
        .map_err(js)?;
    let captured = device
        .create_wrapped_buffer(
            &output,
            ResourceFlags {
                bind: (BufferBind::STREAM_OUTPUT | BufferBind::VERTEX).0,
                ..Default::default()
            },
            S::STREAM_OUT,
            S::COMMON,
        )
        .map_err(js)?;
    let capture = device
        .create_geometry_shader_with_stream_output(
            &modern_shader_bytes::position_only_vertex_shader(),
            &[StreamOutputElement {
                semantic: Some("SV_Position"),
                semantic_index: 0,
                first_component: 0,
                components: 4,
                output_slot: 0,
            }],
            &[16],
            false,
        )
        .map_err(js)?;
    ctx.set_geometry_shader(Some(&capture)).map_err(js)?;
    ctx.set_stream_output_targets(&[Some(StreamOutputTarget {
        buffer: &captured,
        offset: 0,
    })])
    .map_err(js)?;
    ctx.draw(renderer, 3, 0)
        .map_err(|error| js(format!("Wrapped stream capture failed with {error:?}")))?;
    device
        .release_wrapped_resources(Some(&[TextureResource::Buffer(vertices)]))
        .map_err(js)?;
    if ctx.draw(renderer, 3, 0) != Err(Error::INVALID_CALL) {
        return Err(js("Retained D3D11 draw reused a released vertex buffer"));
    }
    ctx.set_stream_output_targets(&[]).map_err(js)?;
    ctx.set_geometry_shader(None).map_err(js)?;
    ctx.set_vertex_buffer(0, Some(&captured), 16, 0)
        .map_err(js)?;
    ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
        .map_err(js)?;
    ctx.draw_auto(renderer)
        .map_err(|error| js(format!("Wrapped DrawAuto failed with {error:?}")))?;
    device
        .release_wrapped_resources(Some(&[TextureResource::Buffer(captured)]))
        .map_err(js)?;
    if ctx.draw_auto(renderer) != Err(Error::INVALID_CALL) {
        return Err(js("DrawAuto consumed a released stream cursor"));
    }
    ctx.clear_state().map_err(js)
}
