// The scissored draw must import the previous clear and export only the RTV
// range. One CPU read at the end observes both outside guard pixels too.
async fn verify_buffer_target(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let bytes = render_buffer_target(renderer, device).await.map_err(js)?;
    let blue = [0, 0, 255, 255];
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let expected = [blue, red, green, green, red, blue];
    if bytes.as_ref() != expected.as_flattened() || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 buffer target returned {bytes:?}, readbacks {}",
            renderer.statistics().readbacks - before
        )));
    }
    Ok(())
}

async fn render_buffer_target(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    use ringdx::graphics::{
        SignedRect, TypedFormat,
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let buffer = device.create_buffer_with_flags(HeapType::Default, 24, S::COMMON, 1)?;
    let all = device.create_buffer_render_target_view(&buffer, TypedFormat::Rgba8Unorm, 0..6)?;
    let inner = device.create_buffer_render_target_view(&buffer, TypedFormat::Rgba8Unorm, 1..5)?;
    let result = device.create_buffer(HeapType::Readback, 24, S::COPY_DEST)?;
    let vertices = device.create_buffer(HeapType::Upload, 48, S::GENERIC_READ)?;
    vertices.write(
        0,
        bytemuck::cast_slice(&[
            [-1f32, -1., 0.5, 1.],
            [-1., 3., 0.5, 1.],
            [3., -1., 0.5, 1.],
        ]),
    )?;
    let pipeline = device.create_graphics_pipeline(
        &modern_shader_bytes::position_only_vertex_shader(),
        &modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.]),
        Assembly::Triangles,
        &[VertexAttribute {
            location: 0,
            offset: 0,
            format: VertexFormat::Float4,
        }],
    )?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.clear_buffer_render_target(&all, [0., 0., 1., 1.]);
    list.clear_buffer_render_target(&inner, [1., 0., 0., 1.]);
    list.set_buffer_render_targets(&[inner]);
    list.set_scissor_rects(&[SignedRect {
        left: 1,
        top: 0,
        right: 3,
        bottom: 1,
    }]);
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_graphics_pipeline(&pipeline);
    list.draw_instanced(0..3, 0..1);
    list.transition_buffer(&buffer, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
    list.copy_buffer_region(&result, 0, &buffer, 0, 24);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, 24).await
}
