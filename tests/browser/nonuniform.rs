async fn nonuniform(renderer: &mut Renderer, device: &d3d12::Device) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let words = nonuniform_dispatch(renderer, device).await.map_err(js)?;
    if words != [42, 77, 0, 0, 41, 42, 43, 44, 0, 85]
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!(
            "D3D12 nonuniform CBV and UAV arrays produced {words:?}"
        )));
    }
    let before = renderer.statistics().readbacks;
    let words = tier_one_bindings(renderer, device).await.map_err(js)?;
    if renderer.statistics().readbacks != before + 1 || words.len() != 128 {
        return Err(js(
            "D3D12 simultaneous descriptor files require one final readback",
        ));
    }
    for (slot, value) in words.into_iter().enumerate() {
        let red = match slot % 8 {
            1 => 43,
            2 => 0,
            3 => 256,
            _ if slot % 2 == 0 || slot == 127 => slot + 1,
            _ => slot + 127,
        };
        let expected = (red + 256 * (slot % 14 + 1)) as u32;
        if value != expected {
            return Err(js(format!(
                "D3D12 simultaneous descriptors t{slot} returned {value}, expected {expected}"
            )));
        }
    }
    let result = mapped_buffer_load(renderer, device).await.map_err(js)?;
    if result.as_ref() != [43, 0, 1, 17] {
        return Err(js(format!("D3D12 typed SRV mapping returned {result:?}")));
    }
    Ok(())
}

async fn mapped_buffer_load(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    use ringdx::graphics::{TypedFormat::Rgba8Uint, modern::ComponentMapping};
    let table = device
        .create_compute_pipeline(&modern_shader_bytes::compute_typed_buffer_shader())?
        .create_table()?;
    let input = device.create_buffer(HeapType::Upload, 8, S::GENERIC_READ)?;
    input.write(4, &[17, 29, 43, 61])?;
    let output = device.create_buffer(HeapType::Default, 8, S::UNORDERED_ACCESS)?;
    let result = device.create_buffer(HeapType::Readback, 4, S::COPY_DEST)?;
    // The shader reads and stores element one, with the source SRV selecting B, 0, 1, R.
    let mapping = ComponentMapping::new(0x1000 | 2 | (4 << 3) | (5 << 6)).unwrap();
    table.write_typed_srv_with_mapping(4, Rgba8Uint, Some((&input, 0..8)), mapping)?;
    table.write_typed_uav(0, Rgba8Uint, Some((&output, 0..8)))?;
    let allocator = device.create_command_allocator(QueueType::Compute)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.transition_buffer(
        &output,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 0, &output, 4, 4);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Compute, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, 4).await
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
    // Raw and structured aliases cover partially overlapping words. The
    // fourth UAV is outside that union, with an untouched word in the gap.
    let aliases = device
        .create_compute_pipeline(include_bytes!("../support/dxil/alias_views.cs.dxil"))?
        .create_table()?;
    let shared = device.create_buffer(HeapType::Default, 32, S::UNORDERED_ACCESS)?;
    for (slot, range) in [8..20, 4..16, 12..24, 28..32].into_iter().enumerate() {
        aliases.write_uav(slot as u32, Some((&shared, range)))?;
    }
    let result = device.create_buffer(HeapType::Readback, 40, S::COPY_DEST)?;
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
    list.set_compute_table(&aliases);
    list.dispatch([1; 3]);
    list.transition_buffer(
        &shared,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 8, &shared, 0, 32);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Compute, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let bytes = result.readback(renderer, 0, 40).await?;
    Ok(bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect())
}

async fn tier_one_bindings(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<Vec<u32>> {
    use ringdx::graphics::{
        AddressMode, BufferImageCopy, PixelFormat, Rect,
        modern::{ComponentMapping, Filter, SamplerDesc},
    };
    let table = device
        .create_compute_pipeline(&modern_shader_bytes::compute_tier_one_registers(true))?
        .create_table()?;
    let pixels = device.create_buffer(HeapType::Upload, 128 * 512, S::GENERIC_READ)?;
    let constants = device.create_buffer(HeapType::Upload, 14 * 256, S::GENERIC_READ)?;
    let result = device.create_buffer(HeapType::Readback, 512, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    for slot in 0..128u32 {
        let image = device.create_texture_2d([2, 1], PixelFormat::Abgr8888, 1, 0, S::COPY_DEST)?;
        let offset = slot * 512;
        pixels.write(
            offset,
            &[slot as u8 + 1, 0, 21, 255, slot as u8 + 127, 0, 43, 255],
        )?;
        list.copy_buffer_texture(
            &pixels,
            &image,
            BufferImageCopy {
                offset,
                pitch: 256,
                to_image: true,
                region: Rect {
                    left: 0,
                    top: 0,
                    right: 2,
                    bottom: 1,
                },
            },
        );
        list.transition_texture(
            &image,
            S::COPY_DEST,
            S::NON_PIXEL_SHADER_RESOURCE,
            Transition::Full,
        );
        let red = match slot % 8 {
            1 => 2,
            2 => 4,
            3 => 5,
            _ => 0,
        };
        let mapping = ComponentMapping::new(0x1688 | red).unwrap();
        table.write_texture_srv_with_mapping(slot, Some(&image), mapping)?;
    }
    for slot in 0..17 {
        let sampler = SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Point,
            u: if slot % 2 == 0 {
                AddressMode::Wrap
            } else {
                AddressMode::Clamp
            },
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: (slot + 1) as f32,
        };
        table.write_sampler(slot, Some(sampler.into()))?;
    }
    for slot in 0..14u32 {
        let offset = slot * 256;
        constants.write(offset, &(offset + 256).to_le_bytes())?;
        table.write_cbv(slot, Some((&constants, offset..offset + 256)))?;
    }
    let mut outputs = Vec::new();
    for slot in 0..8 {
        let output = device.create_buffer(HeapType::Default, 64, S::UNORDERED_ACCESS)?;
        table.write_uav(slot, Some((&output, 0..64)))?;
        outputs.push(output);
    }
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    for (slot, output) in outputs.iter().enumerate() {
        list.transition_buffer(
            output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(&result, slot as u32 * 64, output, 0, 64);
    }
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let bytes = result.readback(renderer, 0, 512).await?;
    Ok(bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect())
}
