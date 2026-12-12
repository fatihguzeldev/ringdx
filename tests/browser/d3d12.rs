use super::{js, modern_shader_bytes};
use ringdx::{
    direct3d::d3d12::{
        self, Devices, HeapType, IndirectOperation, QueueType, ResourceState as S, Transition,
    },
    dxgi::{AdapterDesc, Factory},
    webgpu::Renderer,
};
use wasm_bindgen::JsValue;

pub async fn run(renderer: &mut Renderer) -> Result<(), JsValue> {
    let adapter = Factory::new(vec![AdapterDesc::new(17)])
        .map_err(js)?
        .enum_adapter(0)
        .map_err(js)?;
    let device = Devices::default()
        .create(1, adapter, renderer)
        .map_err(js)?;
    let before = renderer.statistics().readbacks;
    let data = compute(renderer, &device).await.map_err(js)?;
    let words: Vec<_> = data
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    if words != [7, 8, 9, 10, 0, 0, 0, 0] || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 counted dispatch produced {words:?}, readbacks {}",
            renderer.statistics().readbacks - before
        )));
    }
    let before = renderer.statistics().readbacks;
    let pixels = raster(renderer, &device).await.map_err(js)?;
    if pixels.len() != 8 * 8 * 4
        || !pixels.chunks_exact(4).all(|p| p == [0, 255, 0, 255])
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!(
            "D3D12 indirect raster returned {pixels:?}, readbacks {}",
            renderer.statistics().readbacks - before
        )));
    }
    Ok(())
}

async fn compute(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    let source = device.create_buffer(HeapType::Upload, 36, S::GENERIC_READ)?;
    // Count and the first dispatch's X dimension start at zero and are GPU-authored.
    let initial = [0u32, 0, 1, 1, 0, 2, 1, 1, 0];
    source.write(0, bytemuck::cast_slice(&initial))?;
    let arguments = device.create_buffer(HeapType::Default, 36, S::COMMON)?;
    let destination = device.create_buffer(HeapType::Default, 32, S::COMMON)?;
    let readback = device.create_buffer(HeapType::Readback, 32, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Compute)?;
    let mut producer = device.create_command_list(0, &allocator)?;
    producer.copy_buffer_region(&arguments, 0, &source, 0, 36);
    producer.transition_buffer(
        &arguments,
        S::COPY_DEST,
        S::UNORDERED_ACCESS,
        Transition::Full,
    );
    let store = device.create_compute_pipeline(&modern_shader_bytes::compute_store_raw_word(1))?;
    for offset in [0, 4] {
        let table = store.create_table()?;
        table.write_uav(0, Some((&arguments, offset..offset + 4)))?;
        producer.set_compute_table(&table);
        producer.dispatch([1, 1, 1]);
    }
    producer.transition_buffer(
        &arguments,
        S::UNORDERED_ACCESS,
        S::INDIRECT_ARGUMENT,
        Transition::Full,
    );
    producer.close()?;

    let queue = device.create_command_queue(QueueType::Compute, 0, 0)?;
    let direct = device.create_command_queue(QueueType::Direct, 0, 0)?;
    let timeline = device.create_fence(0, 0)?;
    let value = (1u64 << 53) + 3;
    direct.wait(&timeline, value)?;
    let graphics = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &graphics)?;
    let table = device
        .create_compute_pipeline(&modern_shader_bytes::compute_fill_shader())?
        .create_table()?;
    let signature = device.create_command_signature(IndirectOperation::Dispatch, 16, 1)?;
    list.set_compute_table(&table);
    list.execute_indirect(&signature, 2, &arguments, 4, Some((&arguments, 0)));
    list.transition_buffer(
        &destination,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&readback, 0, &destination, 0, 32);
    list.close()?;
    table.write_uav(0, Some((&destination, 0..32)))?;
    direct.execute_command_lists(&[&list])?;
    table.write_uav(0, None)?;
    queue.execute_command_lists(&[&producer])?;
    queue.signal(&timeline, value)?;
    graphics.reset()?;
    allocator.reset()?;
    device.submit(renderer)?;
    while device.has_pending_work() {
        device.queue_progress().await?;
        device.submit(renderer)?;
    }
    readback.readback(renderer, 0, 32).await
}

async fn raster(renderer: &mut Renderer, device: &d3d12::Device) -> d3d12::Result<Vec<u8>> {
    use ringdx::graphics::{
        PixelFormat,
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let target = device.create_render_target(8, 8, PixelFormat::Abgr8888, S::COMMON)?;
    let triangle = device.create_buffer(HeapType::Upload, 48, S::GENERIC_READ)?;
    triangle.write(
        0,
        bytemuck::cast_slice(&[-1f32, -1., 0., 1., -1., 3., 0., 1., 3., -1., 0., 1.]),
    )?;
    let upload = device.create_buffer(HeapType::Upload, 20, S::GENERIC_READ)?;
    upload.write(0, bytemuck::cast_slice(&[0u32, 3, 1, 0, 0]))?;
    let args = device.create_buffer(HeapType::Default, 20, S::COMMON)?;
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
    list.copy_buffer_region(&args, 0, &upload, 0, 20);
    list.transition_buffer(&args, S::COPY_DEST, S::UNORDERED_ACCESS, Transition::Full);
    let store = device
        .create_compute_pipeline(&modern_shader_bytes::compute_store_raw_word(1))?
        .create_table()?;
    store.write_uav(0, Some((&args, 0..4)))?;
    list.set_compute_table(&store);
    list.dispatch([1, 1, 1]);
    list.transition_buffer(
        &args,
        S::UNORDERED_ACCESS,
        S::INDIRECT_ARGUMENT,
        Transition::Full,
    );
    list.transition_texture(&target, S::COMMON, S::RENDER_TARGET, Transition::Full);
    list.clear_render_target(&target, [0., 0., 0., 1.]);
    list.set_render_target(&target);
    list.set_vertex_buffer(&triangle, 0, 16);
    list.set_graphics_pipeline(&pipeline);
    let signature = device.create_command_signature(IndirectOperation::Draw, 16, 0)?;
    list.execute_indirect(&signature, 1, &args, 4, Some((&args, 0)));
    list.transition_texture(&target, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    target.read_pixels(renderer).await
}
