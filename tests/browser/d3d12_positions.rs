// Two complementary patterns write the same pixels without a clear between
// draws. Each slot must keep its value as its programmed location moves.
async fn verify_sample_positions(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    if !ringdx::graphics::Renderer::supports_color_sample_positions(renderer) {
        return Ok(());
    }
    for samples in [1, 2, 4, 8, 16] {
        if device
            .multisample_quality_levels(28, samples, 0)
            .map_err(js)?
            == 0
        {
            return Err(js(format!("D3D12 packed RGBA8 missing {samples}x support")));
        }
    }
    let before = renderer.statistics().readbacks;
    let data = draw_sample_positions(renderer, device)
        .await
        .map_err(stage("sample positions"))?;
    for y in 0..4 {
        for x in 0..4 {
            let parity = (x & 1) + 2 * (y & 1);
            let red = [64u8, 128, 191, 255][parity];
            check_sample_pixel(&data, 256 * y + 4 * x, [red, 255 - red, 0, 255])?;
        }
    }
    check_sample_pixel(&data, 1024, [64, 0, 0, 255])?;
    check_sample_pixel(&data, 1536, [128, 0, 0, 255])?;
    check_sample_pixel(&data, 2048, [191, 0, 0, 255])?;
    for (offset, red) in [(2560, 128), (3072, 16)] {
        check_sample_pixel(&data, offset, [red, 0, 255 - red, 255])?;
        check_sample_pixel(&data, offset + 1024, [255, 0, 0, 255])?;
    }
    // All four standard offsets average to zero. Sample three is (+2, +6)/16.
    check_sample_pixel(&data, 4608, [128, 128, 128, 255])?;
    check_sample_pixel(&data, 5632, [159, 223, 128, 255])?;
    if renderer.statistics().readbacks != before + 1 {
        return Err(js(
            "D3D12 programmable sample draws performed extra readbacks",
        ));
    }
    Ok(())
}

fn check_sample_pixel(data: &[u8], at: usize, expected: [u8; 4]) -> Result<(), JsValue> {
    let actual = &data[at..at + 4];
    if actual.iter().zip(expected).any(|(&a, b)| a.abs_diff(b) > 1) {
        return Err(js(format!(
            "D3D12 sample positions at byte {at} returned {actual:?}, expected {expected:?}"
        )));
    }
    Ok(())
}

async fn draw_sample_positions(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect,
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let format = PixelFormat::Abgr8888;
    let bytes = 5636;
    let result = device.create_buffer(HeapType::Readback, bytes, S::COPY_DEST)?;
    let vertices = device.create_buffer(HeapType::Upload, 27 * 16, S::GENERIC_READ)?;
    for col in 0..4 {
        // Left half of every pixel column, in a 4x4 render target.
        let l = -1.0 + col as f32 * 0.5;
        let r = l + 0.25;
        vertices.write(
            col * 6 * 16,
            bytemuck::cast_slice(&[
                [l, -1., 0.5, 1.],
                [l, 1., 0.5, 1.],
                [r, -1., 0.5, 1.],
                [r, -1., 0.5, 1.],
                [l, 1., 0.5, 1.],
                [r, 1., 0.5, 1.],
            ]),
        )?;
    }
    vertices.write(
        24 * 16,
        bytemuck::cast_slice(&[
            [-1f32, -1., 0.5, 1.],
            [-1., 3., 0.5, 1.],
            [3., -1., 0.5, 1.],
        ]),
    )?;
    let pipeline = |pixel: Vec<u8>| {
        device.create_graphics_pipeline(
            &modern_shader_bytes::position_only_vertex_shader(),
            &pixel,
            Assembly::Triangles,
            &[VertexAttribute {
                location: 0,
                offset: 0,
                format: VertexFormat::Float4,
            }],
        )
    };
    let red = pipeline(modern_shader_bytes::color_target_pixel_shader([
        1., 0., 0., 1.,
    ]))?;
    let green = pipeline(modern_shader_bytes::color_target_pixel_shader([
        0., 1., 0., 1.,
    ]))?;
    let centroid = pipeline(modern_shader_bytes::centroid_position_pixel_shader())?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_vertex_buffer(&vertices, 0, 16);
    let copy = |offset, size| BufferImageCopy {
        offset,
        pitch: 256,
        region: Rect {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        },
        to_image: false,
    };
    let color = device.create_texture_2d([4, 4], format, 4, 1, S::RENDER_TARGET)?;
    list.clear_render_target(&color, [0., 0., 1., 1.]);
    list.set_render_target(&color);
    let pattern: [[i8; 2]; 16] =
        std::array::from_fn(|i| [if i % 4 <= i / 4 { -4 } else { 4 }, (i % 4) as i8 * 2 - 3]);
    list.set_sample_positions(4, 4, &pattern);
    list.set_graphics_pipeline(&red);
    list.draw_instanced(0..24, 0..1);
    list.set_sample_positions(4, 4, &pattern.map(|[x, y]| [-x, y]));
    list.set_graphics_pipeline(&green);
    list.draw_instanced(0..24, 0..1);
    list.transition_texture(
        &color,
        S::RENDER_TARGET,
        S::RESOLVE_SOURCE,
        Transition::Full,
    );
    let resolved = device.create_render_target(4, 4, format, S::RESOLVE_DEST)?;
    list.resolve_subresource(&resolved, &color);
    list.transition_texture(&resolved, S::RESOLVE_DEST, S::COPY_SOURCE, Transition::Full);
    list.copy_buffer_texture(&result, &resolved, copy(0, 4));

    // Full coverage uses the first programmed position for centroid. Reset
    // restores the center, even in the same command list and pipeline.
    list.set_graphics_pipeline(&centroid);
    for (offset, samples) in [(1024, 1), (1536, 1), (2048, 8)] {
        match offset {
            1024 => list.set_sample_positions(1, 1, &[[-4, 0]]),
            1536 => list.set_sample_positions(0, 0, &[]),
            _ => list.set_sample_positions(
                8,
                1,
                &std::array::from_fn::<_, 8, _>(|i| [4, i as i8 - 4]),
            ),
        }
        let color = device.create_texture_2d([1, 1], format, samples, 1, S::RENDER_TARGET)?;
        list.clear_render_target(&color, [0.; 4]);
        list.set_render_target(&color);
        list.draw_instanced(24..27, 0..1);
        let surface = if samples > 1 {
            list.transition_texture(
                &color,
                S::RENDER_TARGET,
                S::RESOLVE_SOURCE,
                Transition::Full,
            );
            let resolved = device.create_render_target(1, 1, format, S::RESOLVE_DEST)?;
            list.resolve_subresource(&resolved, &color);
            list.transition_texture(&resolved, S::RESOLVE_DEST, S::COPY_SOURCE, Transition::Full);
            resolved
        } else {
            list.transition_texture(&color, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
            color
        };
        list.copy_buffer_texture(&result, &surface, copy(offset, 1));
    }
    // Write only the last physical sample. The resolve checks the divisor
    // and depth/coverage mask width, the shader reads the same slot directly.
    // At 4x use DXIL instead, querying the standard position, count, and
    // coverage at sample frequency. Verify both the average and a raw slot.
    let raster = pipeline(include_bytes!("../support/dxil/raster.ps.dxil").to_vec())?;
    for (samples, offset) in [(2, 2560), (16, 3072), (4, 4608)] {
        let ms = device.create_texture_2d([4, 4], format, samples, 1, S::RENDER_TARGET)?;
        list.clear_render_target(&ms, [0., 0., 1., 1.]);
        list.set_render_target(&ms);
        if samples == 4 {
            list.set_sample_positions(0, 0, &[]);
            list.set_graphics_pipeline(&raster);
            list.draw_instanced(24..27, 0..1);
        } else {
            let mut locations: [[i8; 2]; 16] = std::array::from_fn(|i| [4, i as i8 - 8]);
            locations[samples as usize - 1] = [-4, 1];
            list.set_sample_positions(samples, 1, &locations[..samples as usize]);
            list.set_graphics_pipeline(&red);
            list.draw_instanced(0..24, 0..1);
        }
        let resolved = device.create_render_target(4, 4, format, S::RESOLVE_DEST)?;
        list.transition_texture(&ms, S::RENDER_TARGET, S::RESOLVE_SOURCE, Transition::Full);
        list.resolve_subresource(&resolved, &ms);
        list.transition_texture(&resolved, S::RESOLVE_DEST, S::COPY_SOURCE, Transition::Full);
        list.copy_buffer_texture(&result, &resolved, copy(offset, 1));
        list.transition_texture(
            &ms,
            S::RESOLVE_SOURCE,
            S::PIXEL_SHADER_RESOURCE,
            Transition::Full,
        );
        let load = pipeline(modern_shader_bytes::multisample_texture_load_shader(
            if samples == 16 { 0 } else { samples },
            samples - 1,
        ))?
        .create_table()?;
        load.pixel().write_texture_srv(4, Some(&ms))?;
        let target = device.create_render_target(1, 1, format, S::RENDER_TARGET)?;
        list.set_sample_positions(0, 0, &[]);
        list.set_render_target(&target);
        list.set_graphics_table(&load);
        list.draw_instanced(24..27, 0..1);
        list.transition_texture(&target, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
        list.copy_buffer_texture(&result, &target, copy(offset + 1024, 1));
    }
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, bytes).await
}

// Replay the same render target across custom, reset and ordinary draws.
// Keeping the rows disjoint makes a lost sample during a path change visible.
async fn measure_sample_position_costs(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect, SignedRect,
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let format = PixelFormat::Abgr8888;
    let vertices = device
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .map_err(js)?;
    vertices
        .write(
            0,
            bytemuck::cast_slice(&[
                [-1f32, -1., 0.5, 1.],
                [-1., 3., 0.5, 1.],
                [3., -1., 0.5, 1.],
            ]),
        )
        .map_err(js)?;
    let pipeline = |pixel: Vec<u8>| {
        device
            .create_graphics_pipeline(
                &modern_shader_bytes::position_only_vertex_shader(),
                &pixel,
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                }],
            )
            .map_err(js)
    };
    let centroid = pipeline(modern_shader_bytes::centroid_position_pixel_shader())?;
    let green = pipeline(modern_shader_bytes::color_target_pixel_shader([
        0., 1., 0., 1.,
    ]))?;
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .map_err(js)?;
    let locations: [[i8; 2]; 16] = std::array::from_fn(|i| [-4, i as i8 - 8]);
    for samples in [1, 2, 4, 8, 16] {
        let allocator = device
            .create_command_allocator(QueueType::Direct)
            .map_err(js)?;
        let mut list = device.create_command_list(0, &allocator).map_err(js)?;
        let color = device
            .create_texture_2d([4, 4], format, samples, 1, S::RENDER_TARGET)
            .map_err(js)?;
        let result = device
            .create_buffer(HeapType::Readback, 1024, S::COPY_DEST)
            .map_err(js)?;
        list.clear_render_target(&color, [0., 0., 1., 1.]);
        list.set_render_target(&color);
        list.set_vertex_buffer(&vertices, 0, 16);
        list.set_graphics_pipeline(&centroid);
        list.set_sample_positions(samples, 1, &locations[..samples as usize]);
        list.set_scissor_rects(&[SignedRect::new(0, 0, 4, 1)]);
        list.draw_instanced(0..3, 0..1);
        list.set_sample_positions(0, 0, &[]);
        list.set_scissor_rects(&[SignedRect::new(0, 1, 4, 2)]);
        list.draw_instanced(0..3, 0..1);
        list.set_graphics_pipeline(&green);
        list.set_scissor_rects(&[SignedRect::new(0, 2, 4, 3)]);
        list.draw_instanced(0..3, 0..1);
        let surface = if samples == 1 {
            list.transition_texture(&color, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
            color
        } else {
            let resolved = device
                .create_render_target(4, 4, format, S::RESOLVE_DEST)
                .map_err(js)?;
            list.transition_texture(
                &color,
                S::RENDER_TARGET,
                S::RESOLVE_SOURCE,
                Transition::Full,
            );
            list.resolve_subresource(&resolved, &color);
            list.transition_texture(
                &color,
                S::RESOLVE_SOURCE,
                S::RENDER_TARGET,
                Transition::Full,
            );
            list.transition_texture(&resolved, S::RESOLVE_DEST, S::COPY_SOURCE, Transition::Full);
            resolved
        };
        list.copy_buffer_texture(
            &result,
            &surface,
            BufferImageCopy {
                offset: 0,
                pitch: 256,
                region: Rect {
                    left: 0,
                    top: 0,
                    right: 4,
                    bottom: 4,
                },
                to_image: false,
            },
        );
        let initial = if samples == 1 {
            S::RENDER_TARGET
        } else {
            S::RESOLVE_DEST
        };
        list.transition_texture(&surface, S::COPY_SOURCE, initial, Transition::Full);
        list.close().map_err(js)?;
        renderer.wait().await.map_err(js)?;
        for iteration in 0..=30 {
            let reads = renderer.statistics().readbacks;
            let kind = if iteration == 0 { "first" } else { "replay" };
            super::modern_phase(phase, &format!("12 positions {samples}x {kind}"))?;
            queue.execute_command_lists(&[&list]).map_err(js)?;
            device.submit(renderer).map_err(js)?;
            super::modern_phase(phase, "")?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("unexpected sample position readback"));
            }
            if iteration == 0 || iteration == 30 {
                let data = result.readback(renderer, 0, 1024).await.map_err(js)?;
                check_sample_pixel(&data, 0, [64, 0, 0, 255])?;
                check_sample_pixel(&data, 256, [128, 0, 0, 255])?;
                check_sample_pixel(&data, 512, [0, 255, 0, 255])?;
                check_sample_pixel(&data, 768, [0, 0, 255, 255])?;
            }
        }
    }
    Ok(())
}
