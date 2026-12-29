// Three instances cover the same pixel. Each fragment loads its predecessor's
// result and replaces it with 2*x+1 in both a raw and a typed ordered view.
// A second draw applies 2*x+3 twice: chaining gives 7 -> 17 -> 37.
// Reversing the order of the two draws would instead give 79.
async fn verify_ordered(renderer: &mut Renderer, device: &d3d12::Device) -> Result<(), JsValue> {
    if !device.raster_capabilities().rasterizer_ordered_views {
        report_d3d12("SKIP D3D12 ordered UAVs: rasterizer ordered views unavailable");
        return Ok(());
    }
    let before = renderer.statistics().readbacks;
    let words = ordered_words(renderer, device).await.map_err(js)?;
    if words != [37, 37, 40, 117, 154] || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 ordered buffer and texture {words:?}, readbacks {}",
            renderer.statistics().readbacks - before
        )));
    }
    Ok(())
}

async fn ordered_words(renderer: &mut Renderer, device: &d3d12::Device) -> d3d12::Result<[u32; 5]> {
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect, TypedFormat,
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let vertices = device.create_buffer(HeapType::Upload, 48, S::GENERIC_READ)?;
    vertices.write(
        0,
        bytemuck::cast_slice(&[[-1f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]]),
    )?;
    let storage = device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?;
    let texture = device.create_texture_2d(
        [1, 1],
        PixelFormat::Typed(TypedFormat::R32Uint),
        1,
        4,
        S::UNORDERED_ACCESS,
    )?;
    let result = device.create_buffer(HeapType::Readback, 1028, S::COPY_DEST)?;
    let pipeline = |increment| {
        device
            .create_graphics_pipeline(
                &modern_shader_bytes::position_only_vertex_shader(),
                &modern_shader_bytes::rasterizer_ordered_uav_add(increment),
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                }],
            )?
            .create_table()
    };
    let first = pipeline(1)?;
    let second = pipeline(3)?;
    for table in [&first, &second] {
        table.pixel().write_uav(1, Some((&storage, 0..4)))?;
        table.pixel().write_texture_uav(2, Some(&texture))?;
    }
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_graphics_table(&first);
    list.draw_instanced(0..3, 0..3);
    list.uav_barrier(None);
    list.set_graphics_table(&second);
    list.draw_instanced(0..3, 0..2);
    list.transition_buffer(
        &storage,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.transition_texture(
        &texture,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 0, &storage, 0, 4);
    let pixel = BufferImageCopy {
        offset: 512,
        pitch: 256,
        region: Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        },
        to_image: false,
    };
    list.copy_buffer_texture(&result, &texture, pixel);

    // Consume the same bytes through a separately compiled DXIL shader.
    // Starting at 37, the three ordered increments give 38 + 39 + 40 = 117.
    // The structured buffer starts at zero and the image starts at 37.
    let structured = device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?;
    let color = device.create_render_target(1, 1, PixelFormat::Abgr8888, S::RENDER_TARGET)?;
    let table = device
        .create_graphics_pipeline(
            &modern_shader_bytes::position_only_vertex_shader(),
            include_bytes!("../support/dxil/ordered.ps.dxil"),
            Assembly::Triangles,
            &[VertexAttribute {
                location: 0,
                offset: 0,
                format: VertexFormat::Float4,
            }],
        )?
        .create_table()?;
    // This linked table addresses the compact slots for guest u1, u2, u3.
    table.pixel().write_uav(0, Some((&storage, 0..4)))?;
    table.pixel().write_uav(1, Some((&structured, 0..4)))?;
    table.pixel().write_texture_uav(2, Some(&texture))?;
    list.transition_buffer(
        &storage,
        S::COPY_SOURCE,
        S::UNORDERED_ACCESS,
        Transition::Full,
    );
    list.transition_texture(
        &texture,
        S::COPY_SOURCE,
        S::UNORDERED_ACCESS,
        Transition::Full,
    );
    list.set_render_target(&color);
    list.set_graphics_table(&table);
    list.draw_instanced(0..3, 0..3);
    for (buffer, offset) in [(&storage, 4), (&structured, 8)] {
        list.transition_buffer(
            buffer,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(&result, offset, buffer, 0, 4);
    }
    list.transition_texture(
        &texture,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_texture(
        &result,
        &texture,
        BufferImageCopy {
            offset: 1024,
            ..pixel
        },
    );
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let data = result.readback(renderer, 0, 1028).await?;
    Ok([0, 512, 4, 8, 1024].map(|at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap())))
}
