async fn verify_reserved_volume(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let words = volume_words(renderer, device).await.map_err(js)?;
    if words
        != [
            0x40404040, 0x80808080,
            0, // Standard tile copies, including the unmapped last tile.
            0xff606060, 0x00404040, // Filtered z boundaries with and without a missing tap.
            0xff00ff00, 0xffff0000, // The two packed mip levels share one physical page.
            0xff606060, 0, // Mapping the missing slice and unmapping the mip tail.
        ]
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!("D3D12 sparse volume {words:x?}")));
    }
    Ok(())
}

async fn volume_words(renderer: &mut Renderer, device: &d3d12::Device) -> d3d12::Result<[u32; 9]> {
    use d3d12::{Reserved, TextureHeap, TileHeap};
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect,
        tiled::{TILE_BYTES as PAGE, TileCoordinate, TileRange, TileRangeKind, TileRegion},
    };
    let volume = device.create_reserved_texture_3d(
        [32, 32, 48],
        3,
        PixelFormat::Abgr8888,
        0,
        S::COPY_DEST,
    )?;
    let resource = Reserved::Texture(&volume);
    let layout = resource.layout()?;
    let tail = layout.packed_mips();
    if layout.tile_shape() != [32, 32, 16]
        || tail.standard_mips != 1
        || tail.packed_mips != 2
        || tail.tiles_per_slice != 1
        || tail.first_tile != 3
        || layout.total_tiles() != 4
    {
        return Err(d3d12::Error::FAIL);
    }
    let heap = TextureHeap::new(device, u64::from(2 * PAGE), PAGE.into(), 0x44)?;
    let packed_heap = TextureHeap::new(device, PAGE.into(), PAGE.into(), 0x44)?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let start = TileCoordinate::default();
    let packed = TileCoordinate {
        subresource: 1,
        ..start
    };
    let one = TileRegion {
        tiles: 1,
        box_size: None,
    };
    let slices = |n| TileRegion {
        tiles: n,
        box_size: Some([1, 1, n]),
    };
    for (at, region, pool) in [(start, slices(2), &heap), (packed, one, &packed_heap)] {
        queue.update_tile_mappings(
            resource,
            &[(at, region)],
            Some(TileHeap::Textures(pool)),
            vec![TileRange {
                count: region.tiles,
                kind: TileRangeKind::Sequential { first_tile: 0 },
            }],
        )?;
    }
    let upload = device.create_buffer(HeapType::Upload, 3 * PAGE, S::GENERIC_READ)?;
    upload.write(0, &vec![0x40; PAGE as usize])?;
    upload.write(PAGE, &vec![0x80; PAGE as usize])?;
    upload.write(2 * PAGE, &[0, 255, 0, 255])?;
    upload.write(2 * PAGE + 512, &[0, 0, 255, 255])?;
    let samples = 3 * PAGE;
    let length = samples + 5 * 512 + 4;
    let result = device.create_buffer(HeapType::Readback, length, S::COPY_DEST)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.copy_tiles(resource, start, slices(3), &upload, 0, true);
    // CopyTiles is restricted to standard tiles. Address each packed mip by
    // a texture footprint and let the shared layout resolve its byte offset.
    for mip in 1..=2 {
        list.copy_buffer_texture(
            &upload,
            &volume.subresource(mip)?,
            BufferImageCopy {
                offset: 2 * PAGE + (mip - 1) * 512,
                pitch: 256,
                region: Rect {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1,
                },
                to_image: true,
            },
        );
    }
    list.transition_texture(&volume, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    list.copy_tiles(resource, start, slices(3), &result, 0, false);
    list.transition_texture(
        &volume,
        S::COPY_SOURCE,
        S::PIXEL_SHADER_RESOURCE,
        Transition::Full,
    );
    let shaders = [(16. / 48., 0.), (32. / 48., 0.), (0., 1.), (0., 2.)]
        .map(|(z, lod)| modern_shader_bytes::sparse_feedback_pixel_shader_at(5, [0., 0., z], lod));
    let sample = |index: usize, address: u32| {
        (
            shaders[index].as_slice(),
            samples + address * 512,
            4,
            2,
            ringdx::graphics::modern::SamplerReduction::Weighted,
        )
    };
    draw_tile_samples(
        device,
        &mut list,
        &volume,
        &result,
        [sample(0, 0), sample(1, 1), sample(2, 2), sample(3, 3)],
    )?;
    list.close()?;
    queue.execute_command_lists(&[&list])?;
    queue.copy_tile_mappings(
        resource,
        TileCoordinate { z: 2, ..start },
        resource,
        start,
        one,
    )?;
    queue.update_tile_mappings(
        resource,
        &[(packed, one)],
        None,
        vec![TileRange {
            count: 1,
            kind: TileRangeKind::Null,
        }],
    )?;
    let mut remapped = device.create_command_list(0, &allocator)?;
    draw_tile_samples(
        device,
        &mut remapped,
        &volume,
        &result,
        [sample(1, 4), sample(2, 5)],
    )?;
    remapped.close()?;
    queue.execute_command_lists(&[&remapped])?;
    drop((heap, packed_heap));
    device.submit(renderer)?;
    let bytes = result.readback(renderer, 0, length).await?;
    Ok(std::array::from_fn(|i| {
        let at = if i < 3 {
            i * PAGE as usize
        } else {
            samples as usize + (i - 3) * 512
        };
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }))
}
