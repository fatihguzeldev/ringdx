// A compute producer writes both the count and the complete, tightly packed
// view + draw records. Reuse the same consuming list across different writes.
async fn verify_indirect_inputs(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d::d3d12::IndirectInput::{Index, Vertex},
        graphics::{
            PixelFormat,
            modern::{VertexAttribute, VertexFormat},
            programmable::Assembly,
        },
    };
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (x, color) in [(-1f32, [1f32, 0., 0., 1.]), (0., [0., 1., 0., 1.])] {
        let data = [
            [x, -1.],
            [x, 1.],
            [x + 1., -1.],
            [x + 1., -1.],
            [x, 1.],
            [x + 1., 1.],
        ]
        .map(|[x, y]| [[x, y, 0., 1.], color]);
        let buffer = device
            .create_buffer(HeapType::Upload, 196, S::GENERIC_READ)
            .map_err(js)?;
        buffer.write(4, bytemuck::cast_slice(&data)).map_err(js)?;
        vertices.push(buffer);
        let index = device
            .create_buffer(HeapType::Upload, 28, S::GENERIC_READ)
            .map_err(js)?;
        if indices.is_empty() {
            index
                .write(0, bytemuck::cast_slice(&[99u16, 1, 2, 3, 4, 5, 6]))
                .map_err(js)?;
        } else {
            index
                .write(0, bytemuck::cast_slice(&[99u32, 1, 2, 3, 4, 5, 6]))
                .map_err(js)?;
        }
        indices.push(index);
    }
    let pipeline = device
        .create_graphics_pipeline(
            &modern_shader_bytes::vertex_shader(),
            &modern_shader_bytes::pixel_shader(),
            Assembly::Triangles,
            &[0, 1].map(|location| VertexAttribute {
                location,
                offset: location * 16,
                format: VertexFormat::Float4,
            }),
        )
        .map_err(js)?;
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .map_err(js)?;
    for indexed in [false, true] {
        let output = device
            .create_render_target(8, 4, PixelFormat::Abgr8888, S::RENDER_TARGET)
            .map_err(js)?;
        let (inputs, op, stride): (&[_], _, _) = if indexed {
            (&[Vertex(0), Index], IndirectOperation::DrawIndexed, 52)
        } else {
            (&[Vertex(0)], IndirectOperation::Draw, 32)
        };
        let sig = device
            .create_input_signature(inputs, op, stride, 0)
            .map_err(js)?;
        let args = device
            .create_buffer(HeapType::Default, 4 + stride * 2, S::UNORDERED_ACCESS)
            .map_err(js)?;
        let alloc = device
            .create_command_allocator(QueueType::Direct)
            .map_err(js)?;
        let mut draw = device.create_command_list(0, &alloc).map_err(js)?;
        draw.clear_render_target(&output, [0., 0., 0., 1.]);
        draw.set_render_target(&output);
        draw.set_graphics_pipeline(&pipeline);
        draw.execute_indirect(&sig, 2, &args, 4, Some((&args, 0)));
        draw.transition_buffer(
            &args,
            S::INDIRECT_ARGUMENT,
            S::UNORDERED_ACCESS,
            Transition::Full,
        );
        draw.transition_texture(&output, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
        draw.close().map_err(js)?;
        for (pass, (count, order)) in [(0u32, [0, 1]), (1, [0, 1]), (1, [1, 0]), (7, [0, 1])]
            .into_iter()
            .enumerate()
        {
            let mut words = vec![count];
            for i in order {
                let address = vertices[i].gpu_virtual_address() + 4;
                words.extend([address as u32, (address >> 32) as u32, 192, 32]);
                if indexed {
                    let address = indices[i].gpu_virtual_address();
                    words.extend([
                        address as u32,
                        (address >> 32) as u32,
                        28,
                        if i == 0 { 57 } else { 42 },
                        6,
                        1,
                        1,
                        u32::MAX,
                        9,
                    ]);
                } else {
                    words.extend([6, 1, 0, 9]);
                }
            }
            let store = device
                .create_compute_pipeline(&modern_shader_bytes::compute_write_arguments(&words))
                .map_err(js)?
                .create_table()
                .map_err(js)?;
            store
                .write_uav(0, Some((&args, 0..args.size())))
                .map_err(js)?;
            let writer = device
                .create_command_allocator(QueueType::Direct)
                .map_err(js)?;
            let mut list = device.create_command_list(0, &writer).map_err(js)?;
            if pass != 0 {
                list.transition_texture(
                    &output,
                    S::COPY_SOURCE,
                    S::RENDER_TARGET,
                    Transition::Full,
                );
            }
            list.set_compute_table(&store);
            list.dispatch([1, 1, 1]);
            list.transition_buffer(
                &args,
                S::UNORDERED_ACCESS,
                S::INDIRECT_ARGUMENT,
                Transition::Full,
            );
            list.close().map_err(js)?;
            phase.call1(&JsValue::NULL, &"indirect".into())?;
            let before = renderer.statistics().readbacks;
            queue
                .execute_command_lists(&[&list, &draw])
                .map_err(stage("input submission"))?;
            device.submit(renderer).map_err(stage("input execution"))?;
            phase.call1(&JsValue::NULL, &"pixels".into())?;
            let pixels = output
                .read_pixels(renderer)
                .await
                .map_err(stage("input output"))?;
            phase.call1(&JsValue::NULL, &JsValue::NULL)?;
            if renderer.statistics().readbacks != before + 1 {
                return Err(js("hidden indirect input read"));
            }
            for (i, pixel) in pixels.chunks_exact(4).enumerate() {
                let side = (i % 8) / 4;
                let mut expected = [0, 0, 0, 255];
                if order[..count.min(2) as usize].contains(&side) {
                    expected[side] = 128; // pixel_shader multiplies RGB by 0.5.
                }
                if pixel != expected {
                    return Err(js(format!(
                        "indirect indexed={indexed} pass={pass} pixel={i} got {pixel:?}, expected {expected:?}"
                    )));
                }
            }
        }
    }
    Ok(())
}

// A live readback lease must observe each fence without remapping. The third
// submission uses the same command list after Unmap and must not publish.
async fn verify_persistent_copy(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .map_err(js)?;
    let fence = device.create_fence(0, 0).map_err(js)?;
    let source = device
        .create_buffer(HeapType::Upload, 16, S::GENERIC_READ)
        .map_err(js)?;
    let result = device
        .create_buffer(HeapType::Readback, 16, S::COPY_DEST)
        .map_err(js)?;
    let bytes = std::rc::Rc::new(Readback::default());
    let mapping = result
        .map(renderer, None, bytes.clone())
        .await
        .map_err(js)?;
    let allocator = device
        .create_command_allocator(QueueType::Direct)
        .map_err(js)?;
    let mut list = device.create_command_list(0, &allocator).map_err(js)?;
    list.copy_buffer_region(&result, 0, &source, 0, 16);
    list.close().map_err(js)?;
    for (value, color) in [(1, 0xffff0000u32), (2, 0xff0000ff), (3, 0xff00ff00)] {
        if value == 3 {
            mapping.unmap(None).map_err(js)?;
        }
        source
            .write(0, bytemuck::bytes_of(&[color; 4]))
            .map_err(js)?;
        let name = if value == 3 { "unmapped" } else { "persistent" };
        phase.call1(&JsValue::NULL, &name.into())?;
        queue.execute_command_lists(&[&list]).map_err(js)?;
        queue.signal(&fence, value).map_err(js)?;
        device.submit(renderer).map_err(js)?;
        while device.has_pending_work() {
            device.queue_progress().await.map_err(js)?;
            device.submit(renderer).map_err(js)?;
        }
        fence.wait(value).map_err(js)?.wait().await.map_err(js)?;
        phase.call1(&JsValue::NULL, &JsValue::NULL)?;
        let expected = if value == 3 { 0xff0000ff } else { color };
        if fence.completed_value() != value
            || &bytes.0.borrow()[..16] != bytemuck::bytes_of(&[expected; 4])
        {
            return Err(js(format!(
                "persistent map at fence {value}: {:?}",
                bytes.0.borrow()
            )));
        }
    }
    Ok(())
}
