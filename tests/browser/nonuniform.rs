async fn nonuniform(renderer: &mut Renderer, device: &d3d12::Device) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let words = nonuniform_dispatch(renderer, device).await.map_err(js)?;
    if words != [42, 77] || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 nonuniform CBV and UAV arrays produced {words:?}"
        )));
    }
    Ok(())
}

async fn nonuniform_dispatch(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<Vec<u32>> {
    let table = device
        .create_compute_pipeline(&modern_shader_bytes::compute_nonuniform_uavs())?
        .create_table()?;
    let inputs = [
        device.create_buffer(HeapType::Upload, 256, S::GENERIC_READ)?,
        device.create_buffer(HeapType::Upload, 256, S::GENERIC_READ)?,
    ];
    let outputs = [
        device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?,
        device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?,
    ];
    for (slot, value) in [42u32, 77].into_iter().enumerate() {
        inputs[slot].write(0, &value.to_le_bytes())?;
        table.write_cbv(slot as u32, Some((&inputs[slot], 0..256)))?;
        table.write_uav(slot as u32, Some((&outputs[slot], 0..4)))?;
    }
    let result = device.create_buffer(HeapType::Readback, 8, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Compute)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    for (slot, output) in outputs.iter().enumerate() {
        list.transition_buffer(
            output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(&result, slot as u32 * 4, output, 0, 4);
    }
    list.close()?;
    let queue = device.create_command_queue(QueueType::Compute, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let bytes = result.readback(renderer, 0, 8).await?;
    Ok(bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect())
}
