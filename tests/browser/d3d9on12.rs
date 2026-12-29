#[wasm_bindgen]
impl Probe {
    /// A headless D3D9 present after one D3D12 point-sized quad. Read only
    /// the presented pixels, after all transfer and serial assertions.
    pub async fn verify_d3d9on12(
        &mut self,
        clock: &js_sys::Function,
        phase: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        use ringdx::{
            direct3d::{
                d3d12::{Devices, HeapType, QueueType, ResourceState as S, Transition},
                programmed::{
                    PresentationParameters, ResourceRef,
                    on12::{Override, Session, Underlying},
                },
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                modern::{VertexAttribute, VertexFormat},
                programmable::Assembly,
            },
        };
        let now = || {
            clock
                .call0(&JsValue::UNDEFINED)?
                .as_f64()
                .ok_or_else(|| js("clock"))
        };
        let renderer = &mut self.renderer;
        let adapters = Factory::new(vec![AdapterDesc::new(1)]).map_err(js)?;
        let devices = Devices::default();
        let gpu = devices
            .create(9, adapters.enum_adapter(0).map_err(js)?, renderer)
            .map_err(js)?;
        let queue = gpu
            .create_command_queue(QueueType::Direct, 0, 0)
            .map_err(js)?;
        let options = Override {
            enabled: true,
            device: Some(gpu.clone()),
            queue: Some(queue.clone()),
            node_mask: 1,
        };
        let session = Session {
            adapters: &adapters,
            devices: &devices,
            process: 9,
        };
        let factory = session
            .direct3d_create9_on12_ex(32, Default::default(), renderer, &[options])
            .map_err(js)?;
        let pipeline = gpu
            .create_graphics_pipeline(
                &modern_shader_bytes::position_only_vertex_shader(),
                &modern_shader_bytes::color_target_pixel_shader([0., 0., 1., 1.]),
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                }],
            )
            .map_err(js)?;
        verify_returned_geometry(renderer, &factory, phase).await?;
        let mut samples = Vec::new();
        for size in [64, 2048] {
            let mut device = factory
                .create_device(
                    1,
                    9,
                    PresentationParameters::windowed(size, size, PixelFormat::Argb8888),
                )
                .map_err(js)?;
            let back = device.back_buffer(0).map_err(js)?;
            let resource = ResourceRef::Surface(&back);
            let done = gpu.create_fence(0, 0).map_err(js)?;
            let s = 2. / size as f32;
            let vertices = [
                [-1f32, 1. - s, 0., 1.],
                [-1., 1., 0., 1.],
                [s - 1., 1. - s, 0., 1.],
                [s - 1., 1. - s, 0., 1.],
                [-1., 1., 0., 1.],
                [s - 1., 1., 0., 1.],
            ];
            let quad = gpu
                .create_buffer(HeapType::Upload, 96, S::GENERIC_READ)
                .map_err(js)?;
            quad.write(0, bytemuck::cast_slice(&vertices)).map_err(js)?;
            device
                .clear(renderer, &[], Some([1., 0., 0., 1.]), None, None)
                .map_err(js)?;
            let unwrap = |r: &mut Renderer| {
                let Underlying::Texture(t) = device
                    .unwrap_underlying_resource(r, resource, &queue)
                    .map_err(js)?
                else {
                    return Err(js("texture expected"));
                };
                Ok(t)
            };
            let first = unwrap(renderer)?;
            device
                .return_underlying_resource(renderer, resource, &[])
                .map_err(js)?;
            let mut gets = Vec::new();
            let mut returns = Vec::new();
            let stats = renderer.statistics();
            for _ in 0..100 {
                let start = now()?;
                let view = unwrap(renderer)?;
                let mid = now()?;
                device
                    .return_underlying_resource(renderer, resource, &[(&done, 0)])
                    .map_err(js)?;
                let end = now()?;
                if !first.same_object(&view) {
                    return Err(js("checkout replaced the D3D9 backing"));
                }
                gets.push(1000. * (mid - start));
                returns.push(1000. * (end - mid));
            }
            gets.sort_by(f64::total_cmp);
            returns.sort_by(f64::total_cmp);
            let frame = now()?;
            let texture = unwrap(renderer)?;
            let allocator = gpu
                .create_command_allocator(QueueType::Direct)
                .map_err(js)?;
            let mut list = gpu.create_command_list(0, &allocator).map_err(js)?;
            list.transition_texture(&texture, S::COMMON, S::RENDER_TARGET, Transition::Full);
            list.set_render_target(&texture);
            list.set_vertex_buffer(&quad, 0, 16);
            list.set_graphics_pipeline(&pipeline);
            list.draw_instanced(0..6, 0..1);
            list.transition_texture(&texture, S::RENDER_TARGET, S::COMMON, Transition::Full);
            list.close().map_err(js)?;
            queue.execute_command_lists(&[&list]).map_err(js)?;
            queue.signal(&done, 1).map_err(js)?;
            gpu.submit(renderer).map_err(js)?;
            device
                .return_underlying_resource(renderer, resource, &[(&done, 1)])
                .map_err(js)?;
            let wait = now()?;
            done.wait(1).map_err(js)?.wait().await.map_err(js)?;
            let waited = now()? - wait;
            device.prepare_9on12(renderer).map_err(js)?;
            let presented = device
                .present_with(
                    Default::default(),
                    |_, _, _| Ok(renderer.blit_completion()?),
                )
                .map_err(js)?;
            let elapsed = now()? - frame;
            let after = renderer.statistics();
            if presented.image.id() != back.image().id()
                || stats.readbacks != after.readbacks
                || stats.texture_bytes_uploaded != after.texture_bytes_uploaded
            {
                return Err(js(
                    "D3D9On12 transfer or present allocated another surface, uploaded or read pixels",
                ));
            }
            renderer
                .synchronize_image(&presented.image)
                .await
                .map_err(js)?;
            let good = presented
                .image
                .try_read(|pixels| {
                    pixels.len() == (size * size * 4) as usize
                        && pixels[..4] == [255, 0, 0, 255]
                        && pixels[4..].chunks_exact(4).all(|p| p == [0, 0, 255, 255])
                })
                .map_err(js)?;
            if !good {
                return Err(js(format!(
                    "D3D9On12 {size} did not preserve the red background and blue corner"
                )));
            }
            samples.extend([
                f64::from(size),
                gets[94],
                returns[94],
                waited,
                elapsed,
                (after.texture_bytes_uploaded - stats.texture_bytes_uploaded) as f64,
            ]);
        }
        Ok(samples)
    }
}

async fn verify_returned_geometry(
    renderer: &mut Renderer,
    factory: &d3d::programmed::Factory,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    use d3d::{
        d3d12::{HeapType, QueueType, ResourceState as S, Transition},
        programmed::{
            BufferKind, IndexedRange, LockFlags, Pool, PresentationParameters, Primitive,
            ResourceRef, Usage,
            on12::Underlying,
            patch::{Basis, TriPatchInfo},
        },
    };
    let mut device = factory
        .create_device(
            1,
            9,
            PresentationParameters::windowed(8, 8, PixelFormat::Argb8888),
        )
        .map_err(js)?;
    let queue = device.on12_queue().map_err(js)?.clone();
    let gpu = queue.device();
    let back = device.back_buffer(0).map_err(js)?;
    device.set_fvf(0x44).map_err(js)?;
    device.set_render_state(22, 1).map_err(js)?;
    device.set_render_state(137, 0).map_err(js)?;
    let vb = device
        .create_buffer(BufferKind::Vertex, 76, Usage(0), Pool::Default)
        .map_err(js)?;
    device.set_stream(0, Some(&vb), 4, 24).map_err(js)?;
    for (kind, color, wire) in [
        (BufferKind::Index16, 0xffff0000u32, false),
        (BufferKind::Index32, 0xff00ff00, false),
        (BufferKind::Index16, 0xff00ff00, true),
        (BufferKind::Index32, 0xffff0000, true),
    ] {
        device
            .set_render_state(8, if wire { 2 } else { 3 })
            .map_err(js)?;
        let ib = device
            .create_buffer(kind, 16, Usage(0), Pool::Default)
            .map_err(js)?;
        device.set_indices(Some(&ib), 0).map_err(js)?;
        let mut vertices = vec![0u8; 4];
        let corners = if wire {
            [[1f32, 1.], [6., 1.], [1., 6.]]
        } else {
            [[-2f32, -2.], [20., -2.], [-2., 20.]]
        };
        for xy in corners {
            vertices.extend_from_slice(bytemuck::cast_slice(&[xy[0], xy[1], 0.5, 1.]));
            vertices.extend_from_slice(&color.to_le_bytes());
            vertices.extend_from_slice(&[0; 4]);
        }
        let indices: &[u8] = if kind == BufferKind::Index16 {
            &[99, 0, 1, 0, 2, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        } else {
            &[99, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]
        };
        let mut expected = Vec::new();
        for producer in [false, true] {
            let reads = renderer.statistics().readbacks;
            for (buffer, data) in [(&vb, vertices.as_slice()), (&ib, indices)] {
                if !producer {
                    let mut lock = buffer.lock(0, 0, LockFlags(0)).map_err(js)?;
                    lock.bytes_mut().map_err(js)?.copy_from_slice(data);
                    lock.unlock().map_err(js)?;
                    continue;
                }
                phase.call1(&JsValue::NULL, &"handoff".into())?;
                // Force stale CPU snapshots to differ from the result.
                let mut lock = buffer.lock(0, 0, LockFlags(0)).map_err(js)?;
                lock.bytes_mut().map_err(js)?.fill(0);
                lock.unlock().map_err(js)?;
                let resource = ResourceRef::Buffer(buffer);
                let Underlying::Buffer(dest) = device
                    .unwrap_underlying_resource(renderer, resource, &queue)
                    .map_err(js)?
                else {
                    return Err(js("expected D3D12 buffer"));
                };
                let source = gpu
                    .create_buffer(HeapType::Upload, data.len() as u32, S::GENERIC_READ)
                    .map_err(js)?;
                source.write(0, data).map_err(js)?;
                let allocator = gpu
                    .create_command_allocator(QueueType::Direct)
                    .map_err(js)?;
                let mut list = gpu.create_command_list(0, &allocator).map_err(js)?;
                list.transition_buffer(&dest, S::COMMON, S::COPY_DEST, Transition::Full);
                list.copy_buffer_region(&dest, 0, &source, 0, data.len() as u32);
                list.transition_buffer(&dest, S::COPY_DEST, S::COMMON, Transition::Full);
                list.close().map_err(js)?;
                let done = gpu.create_fence(0, 0).map_err(js)?;
                queue.execute_command_lists(&[&list]).map_err(js)?;
                queue.signal(&done, 1).map_err(js)?;
                gpu.submit(renderer).map_err(js)?;
                device
                    .return_underlying_resource(renderer, resource, &[(&done, 1)])
                    .map_err(js)?;
                done.wait(1).map_err(js)?.wait().await.map_err(js)?;
                device.prepare_9on12(renderer).map_err(js)?;
            }
            phase.call1(
                &JsValue::NULL,
                &JsValue::from_str(if producer { "returned" } else { "cpu" }),
            )?;
            device
                .clear(renderer, &[], Some([0., 0., 1., 1.]), None, None)
                .map_err(js)?;
            device.begin_scene().map_err(js)?;
            device
                .draw_indexed_primitive(
                    renderer,
                    Primitive::TriangleFan,
                    IndexedRange {
                        min_vertex: 1,
                        base_vertex: -1,
                        vertex_count: 3,
                        start_index: 1,
                    },
                    1,
                )
                .map_err(js)?;
            device.end_scene().map_err(js)?;
            renderer.submit_pending().map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("D3D9On12 geometry downloaded during draw"));
            }
            phase.call1(&JsValue::NULL, &"pixels".into())?;
            renderer.synchronize_image(back.image()).await.map_err(js)?;
            phase.call1(&JsValue::NULL, &JsValue::NULL)?;
            let actual = back.image().try_read(|p| p.to_vec()).map_err(js)?;
            let covered = actual
                .chunks_exact(4)
                .filter(|p| *p == color.to_le_bytes())
                .count();
            if covered == 0 || (covered == 64) == wire || producer && actual != expected {
                return Err(js(format!(
                    "D3D9On12 {kind:?} wire {wire} differed from expected pixels, GPU producer {producer}"
                )));
            }
            expected = actual;
        }
        if !wire {
            phase.call1(&JsValue::NULL, &"patch".into())?;
            let reads = renderer.statistics().readbacks;
            device.begin_scene().map_err(js)?;
            device
                .draw_tri_patch(
                    renderer,
                    1,
                    Some([1.; 3]),
                    Some(TriPatchInfo {
                        start: 0,
                        vertices: 3,
                        degree: 1,
                        basis: Basis::Bezier,
                    }),
                )
                .map_err(js)?;
            device.end_scene().map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("D3D9On12 patch downloaded control points"));
            }
        }
        // The following control rewrites this same vertex buffer. Its CPU
        // Lock must first observe the returned bytes for both polygon modes.
        // Readback is permitted only now, on explicit application demand.
        phase.call1(&JsValue::NULL, &"lock".into())?;
        vb.synchronize_9on12(renderer).await.map_err(js)?;
        phase.call1(&JsValue::NULL, &JsValue::NULL)?;
        if vb.snapshot().map_err(js)?.as_ref() != vertices {
            return Err(js("D3D9On12 explicit geometry readback"));
        }
        if wire {
            continue;
        }
        phase.call1(&JsValue::NULL, &"patch".into())?;
        // Retessellation must consume the saved control net after a rewrite.
        let mut lock = vb.lock(0, 0, LockFlags(0)).map_err(js)?;
        lock.bytes_mut().map_err(js)?.fill(0);
        lock.unlock().map_err(js)?;
        device
            .clear(renderer, &[], Some([0., 0., 1., 1.]), None, None)
            .map_err(js)?;
        device.begin_scene().map_err(js)?;
        device
            .draw_tri_patch(renderer, 1, Some([2.; 3]), None)
            .map_err(js)?;
        device.end_scene().map_err(js)?;
        renderer.submit_pending().map_err(js)?;
        phase.call1(&JsValue::NULL, &"pixels".into())?;
        renderer.synchronize_image(back.image()).await.map_err(js)?;
        phase.call1(&JsValue::NULL, &JsValue::NULL)?;
        if !back.image().try_read(|p| p == expected).map_err(js)? {
            return Err(js(
                "D3D9On12 patched control net differed from original triangle",
            ));
        }
        device.delete_patch(1).map_err(js)?;
    }
    Ok(())
}
