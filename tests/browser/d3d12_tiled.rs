async fn verify_tiles(renderer: &mut Renderer, device: &d3d12::Device) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let words = tile_words(renderer, device).await.map_err(js)?;
    if words
        != [
            0x11111111, 0x22222222, 0, 0x22222222, 0x22222222, 0, 0x22222222, 0x11111111,
            0x22222222, 7, 9, 0x11111111, 11, 13, 0x22222222,
        ]
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!("D3D12 reserved mappings {words:x?}")));
    }
    Ok(())
}

async fn tile_words(renderer: &mut Renderer, device: &d3d12::Device) -> d3d12::Result<[u32; 15]> {
    use d3d12::{Reserved, TileHeap};
    use ringdx::graphics::tiled::{
        TILE_BYTES as PAGE, TileCoordinate, TileRange, TileRangeKind, TileRegion,
    };
    use ringdx::graphics::{BufferImageCopy, PixelFormat, Rect};
    let start = TileCoordinate::default();
    let span = |tiles| TileRegion {
        tiles,
        box_size: None,
    };
    let heap = device.create_buffer_heap(HeapType::Default, 2 * PAGE)?;
    let buffer = device.create_reserved_buffer(3 * PAGE, S::COPY_DEST, false)?;
    let resource = Reserved::Buffer(&buffer);
    let upload = device.create_buffer(HeapType::Upload, 2 * PAGE, S::GENERIC_READ)?;
    upload.write(0, &vec![0x11; PAGE as usize])?;
    upload.write(PAGE, &vec![0x22; PAGE as usize])?;
    upload.write(512, bytemuck::cast_slice(&[7u32, 9]))?;
    upload.write(768, bytemuck::cast_slice(&[11u32, 13]))?;
    let length = 6 * PAGE + 1544;
    let readback = device.create_buffer(HeapType::Readback, length, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut write = device.create_command_list(0, &allocator)?;
    write.copy_tiles(resource, start, span(2), &upload, 0, true);
    write.transition_buffer(&buffer, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    write.copy_tiles(resource, start, span(3), &readback, 0, false);
    write.close()?;
    let mut read = device.create_command_list(0, &allocator)?;
    read.copy_tiles(
        resource,
        start,
        span(3),
        &readback,
        u64::from(3 * PAGE),
        false,
    );
    read.copy_buffer_region(&readback, 6 * PAGE, &buffer, PAGE - 4, 4);
    // A two-texel region straddles the 128-wide RGBA tile boundary.
    let image_heap = d3d12::TextureHeap::new(device, u64::from(2 * PAGE), PAGE.into(), 0x44)?;
    let image =
        device.create_reserved_texture_2d([256, 128], PixelFormat::Abgr8888, 0, S::COPY_DEST)?;
    let dense = device.create_texture_2d([2, 1], PixelFormat::Abgr8888, 1, 0, S::COPY_DEST)?;
    read.copy_tiles(Reserved::Texture(&image), start, span(2), &upload, 0, true);
    let pitch = BufferImageCopy {
        offset: 512,
        pitch: 256,
        region: Rect {
            left: 127,
            top: 2,
            right: 129,
            bottom: 4,
        },
        to_image: true,
    };
    read.copy_buffer_texture(&upload, &image, pitch);
    read.transition_texture(&image, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    // Only eight bytes per row are meaningful. Leave the gap undisturbed.
    read.copy_buffer_region(&readback, 6 * PAGE + 1024, &upload, 1024, 264);
    read.copy_buffer_texture(
        &readback,
        &image,
        BufferImageCopy {
            offset: 6 * PAGE + 1024,
            to_image: false,
            ..pitch
        },
    );
    read.copy_texture_region(
        &dense,
        [0, 0],
        &image,
        Rect {
            left: 127,
            top: 0,
            right: 129,
            bottom: 1,
        },
    );
    read.transition_texture(&dense, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    read.copy_buffer_texture(
        &readback,
        &dense,
        BufferImageCopy {
            offset: 6 * PAGE + 512,
            pitch: 256,
            region: Rect {
                left: 0,
                top: 0,
                right: 2,
                bottom: 1,
            },
            to_image: false,
        },
    );
    let row = BufferImageCopy {
        offset: 0,
        pitch: 256,
        region: Rect {
            left: 0,
            top: 0,
            right: 2,
            bottom: 1,
        },
        to_image: true,
    };
    read.transition_texture(&dense, S::COPY_SOURCE, S::COPY_DEST, Transition::Full);
    read.copy_buffer_texture(&buffer, &dense, row);
    read.transition_texture(&dense, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    read.copy_buffer_texture(
        &readback,
        &dense,
        BufferImageCopy {
            offset: 6 * PAGE + 1536,
            to_image: false,
            ..row
        },
    );
    read.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.update_tile_mappings(
        resource,
        &[(start, span(2))],
        Some(TileHeap::Buffers(&heap)),
        vec![TileRange {
            count: 2,
            kind: TileRangeKind::Sequential { first_tile: 0 },
        }],
    )?;
    queue.execute_command_lists(&[&write])?;
    queue.copy_tile_mappings(
        resource,
        start,
        resource,
        TileCoordinate { x: 1, ..start },
        span(1),
    )?;
    queue.update_tile_mappings(
        Reserved::Texture(&image),
        &[(start, span(2))],
        Some(TileHeap::Textures(&image_heap)),
        vec![TileRange {
            count: 2,
            kind: TileRangeKind::Sequential { first_tile: 0 },
        }],
    )?;
    queue.execute_command_lists(&[&read])?;
    drop((heap, image_heap));
    device.submit(renderer)?;
    let bytes = readback.readback(renderer, 0, length).await?;
    Ok(std::array::from_fn(|i| {
        let at = if i < 7 {
            i * PAGE as usize
        } else {
            6 * PAGE as usize + [512, 516, 1024, 1028, 1032, 1280, 1284, 1536][i - 7]
        };
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }))
}
