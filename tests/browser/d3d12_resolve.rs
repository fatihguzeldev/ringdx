// Compare the same two source pixels in every mode. Adjacent destination
// pixels stay green (1x) or yellow (the translated multisample copy).
async fn verify_region_resolves(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    if !ringdx::graphics::Renderer::supports_color_sample_positions(renderer) {
        return Ok(());
    }
    let before = renderer.statistics().readbacks;
    let data = draw_region_resolves(renderer, device)
        .await
        .map_err(stage("region resolve"))?;
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let yellow = [255, 255, 0, 255];
    let purple = [128, 0, 128, 255];
    for offset in [0, 1024] {
        let rows = [
            [[0, 0, 0, 255], blue, green, green],
            [[255, 0, 255, 255], blue, green, green],
            [purple, blue, green, green],
            [yellow, purple, blue, yellow],
        ];
        for (y, row) in rows.into_iter().enumerate() {
            for (x, expected) in row.into_iter().enumerate() {
                let at = offset + 256 * y + 4 * x;
                check_sample_pixel(&data, at, expected)?;
                // Check the complete multisampled destination after the
                // translated 2x1 copy, including every row above the scissor.
                check_sample_pixel(&data, 2048 + at, if y == 3 { expected } else { yellow })?;
            }
        }
    }
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("D3D12 regional resolves required extra readbacks"));
    }
    Ok(())
}

async fn draw_region_resolves(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect,
        modern::{ResolveMode, TextureAspect::Color, VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let format = PixelFormat::Abgr8888;
    let result = device.create_buffer(HeapType::Readback, 4096, S::COPY_DEST)?;
    let vertices = device.create_buffer(HeapType::Upload, 6 * 16, S::GENERIC_READ)?;
    let (l, r) = (-0.5f32, -0.25);
    vertices.write(
        0,
        bytemuck::cast_slice(&[
            [l, -1., 0.5, 1.],
            [l, 1., 0.5, 1.],
            [r, -1., 0.5, 1.],
            [r, -1., 0.5, 1.],
            [l, 1., 0.5, 1.],
            [r, 1., 0.5, 1.],
        ]),
    )?;
    let red = device.create_graphics_pipeline(
        &modern_shader_bytes::position_only_vertex_shader(),
        &modern_shader_bytes::color_target_pixel_shader([1., 0., 0., 1.]),
        Assembly::Triangles,
        &[VertexAttribute {
            location: 0,
            offset: 0,
            format: VertexFormat::Float4,
        }],
    )?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_graphics_pipeline(&red);
    let rect = |left, top, right, bottom| Rect {
        left,
        top,
        right,
        bottom,
    };
    let region = Some(rect(1, 1, 3, 2));
    let positions = [[-4, -4], [4, -4], [-4, 4], [4, 4]];
    for (samples, offset) in [(2, 0), (4, 1024)] {
        let source = device.create_texture_2d([4, 4], format, samples, 1, S::RENDER_TARGET)?;
        let copy = device.create_texture_2d([4, 4], format, samples, 1, S::RENDER_TARGET)?;
        let dest = device.create_render_target(4, 4, format, S::RENDER_TARGET)?;
        list.clear_render_target(&source, [0., 0., 1., 1.]);
        list.clear_render_target(&copy, [1., 1., 0., 1.]);
        list.clear_render_target(&dest, [0., 1., 0., 1.]);
        list.set_render_target(&source);
        list.set_sample_positions(samples, 1, &positions[..samples as usize]);
        list.draw_instanced(0..6, 0..1);
        list.transition_texture(
            &source,
            S::RENDER_TARGET,
            S::RESOLVE_SOURCE,
            Transition::Full,
        );
        list.transition_texture(&copy, S::RENDER_TARGET, S::RESOLVE_DEST, Transition::Full);
        list.transition_texture(&dest, S::RENDER_TARGET, S::RESOLVE_DEST, Transition::Full);
        for (y, mode) in [ResolveMode::Min, ResolveMode::Max, ResolveMode::Average]
            .into_iter()
            .enumerate()
        {
            list.resolve_subresource_region(&dest, [0, y as u32], &source, region, Color, mode);
        }
        list.resolve_subresource_region(
            &copy,
            [1, 3],
            &source,
            region,
            Color,
            ResolveMode::Decompress,
        );
        list.transition_texture(&copy, S::RESOLVE_DEST, S::RESOLVE_SOURCE, Transition::Full);
        list.resolve_subresource_region(
            &dest,
            [0, 3],
            &copy,
            Some(rect(0, 3, 4, 4)),
            Color,
            ResolveMode::Average,
        );
        list.transition_texture(&dest, S::RESOLVE_DEST, S::COPY_SOURCE, Transition::Full);
        let transfer = |offset| BufferImageCopy {
            offset,
            pitch: 256,
            region: rect(0, 0, 4, 4),
            to_image: false,
        };
        list.copy_buffer_texture(&result, &dest, transfer(offset));
        list.transition_texture(&dest, S::COPY_SOURCE, S::RESOLVE_DEST, Transition::Full);
        list.resolve_subresource_region(&dest, [0, 0], &copy, None, Color, ResolveMode::Average);
        list.transition_texture(&dest, S::RESOLVE_DEST, S::COPY_SOURCE, Transition::Full);
        list.copy_buffer_texture(&result, &dest, transfer(2048 + offset));
    }
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, 4096).await
}
