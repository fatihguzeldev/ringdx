async fn verify_tiles(renderer: &mut Renderer, device: &d3d12::Device) -> Result<(), JsValue> {
    if device.qualification().tiled_resources_tier < 2 {
        report_d3d12("SKIP D3D12 tiled Tier 2: tiled texture projection unavailable");
        return Ok(());
    }
    let before = renderer.statistics().readbacks;
    let words = tile_words(renderer, device).await.map_err(js)?;
    if words[..7]
        != [
            0x11111111, 0x22222222, 0, 0x22222222, 0x22222222, 0, 0x22222222,
        ]
        || words[7..17]
            != [
                0x11111111, 0x22222222, 7, 9, 0x11111111, 11, 13, 0x22222222, 7, 0,
            ]
        || words[17..20] != [0xff444444, 0x00222222, 0x00222222]
        || words[20..26] != [0, 12, 0, 99, 12, u32::MAX]
        || words[26..28] != [1, 42]
        || words[28..30] != [0.375f32.to_bits(), 0.375f32.to_bits()]
        || words[30..32] != [0, 0x00444444]
        || words[32].abs_diff((191f32 / 255.).to_bits()) > 1
        || words[33..].iter().any(|&word| word != 0)
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!("D3D12 reserved mappings {words:x?}")));
    }
    Ok(())
}

async fn tile_words(renderer: &mut Renderer, device: &d3d12::Device) -> d3d12::Result<[u32; 48]> {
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
    upload.write(63 * 512, &[0x44; 1024])?;
    let atomics = 6 * PAGE + 3588;
    let length = 8 * PAGE;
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
        device.create_reserved_texture_2d([256, 128], PixelFormat::Abgr8888, 4, S::COPY_DEST)?;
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
    queue.update_tile_mappings(
        Reserved::Texture(&image),
        &[(TileCoordinate { x: 1, ..start }, span(1))],
        None,
        vec![TileRange {
            count: 1,
            kind: TileRangeKind::Null,
        }],
    )?;
    let mut null = device.create_command_list(0, &allocator)?;
    null.transition_texture(&image, S::COPY_SOURCE, S::COPY_DEST, Transition::Full);
    null.copy_buffer_texture(&upload, &image, pitch);
    null.transition_texture(&image, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    null.copy_buffer_texture(
        &readback,
        &image,
        BufferImageCopy {
            offset: 6 * PAGE + 2048,
            to_image: false,
            ..pitch
        },
    );
    check_tile_sampling(device, &mut null, &image, &readback, 6 * PAGE + 2560)?;
    // A typed store and load on the same two texels exercise both sides
    // of the 64 KiB page boundary. Every dispatch also probes x = -1.
    null.transition_texture(
        &image,
        S::PIXEL_SHADER_RESOURCE,
        S::UNORDERED_ACCESS,
        Transition::Full,
    );
    for (i, x) in [127, 128].into_iter().enumerate() {
        let output = device.create_buffer(HeapType::Default, 32, S::UNORDERED_ACCESS)?;
        let shader = modern_shader_bytes::compute_typed_uav_at(0x5555, 15, true, 3, [x, 0, 0]);
        let table = device.create_compute_pipeline(&shader)?.create_table()?;
        table.write_texture_uav(3, Some(&image))?;
        table.write_uav(0, Some((&output, 0..32)))?;
        null.set_compute_table(&table);
        null.dispatch([1; 3]);
        null.uav_barrier(None);
        null.transition_buffer(
            &output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        null.copy_buffer_region(&readback, 6 * PAGE + 5120 + i as u32 * 32, &output, 0, 32);
    }
    null.close()?;
    queue.execute_command_lists(&[&null])?;
    check_tile_atomics(&queue, &allocator, &readback, atomics)?;
    // Rebind the depth tile after the clear. The alias must see the
    // physical depth contents and the same custom sample pattern.
    let depth_heap = d3d12::TextureHeap::new(device, PAGE.into(), PAGE.into(), 0x84)?;
    let depth =
        |state| device.create_reserved_texture_2d([128, 128], PixelFormat::Z32Float, 2, state);
    let first = depth(S::DEPTH_WRITE)?;
    let alias = depth(S::DEPTH_WRITE)?;
    queue.update_tile_mappings(
        Reserved::Texture(&first),
        &[(start, span(1))],
        Some(TileHeap::Textures(&depth_heap)),
        vec![TileRange {
            count: 1,
            kind: TileRangeKind::Sequential { first_tile: 0 },
        }],
    )?;
    let mut clear = device.create_command_list(0, &allocator)?;
    clear.set_sample_positions(1, 1, &[[2, -3]]);
    clear.clear_depth_stencil(&first, Some(0.375), None);
    clear.close()?;
    queue.execute_command_lists(&[&clear])?;
    queue.copy_tile_mappings(
        Reserved::Texture(&alias),
        start,
        Reserved::Texture(&first),
        start,
        span(1),
    )?;
    let mut read_depth = device.create_command_list(0, &allocator)?;
    read_depth.set_sample_positions(1, 1, &[[2, -3]]);
    read_depth.transition_texture(&alias, S::DEPTH_WRITE, S::COPY_SOURCE, Transition::Full);
    read_depth.copy_tiles(
        Reserved::Texture(&alias),
        start,
        span(1),
        &readback,
        u64::from(7 * PAGE),
        false,
    );
    read_depth.close()?;
    queue.execute_command_lists(&[&read_depth])?;
    drop((heap, image_heap, depth_heap));
    device.submit(renderer)?;
    let bytes = readback.readback(renderer, 0, length).await?;
    Ok(std::array::from_fn(|i| {
        let at = if i < 7 {
            i * PAGE as usize
        } else if i >= 32 {
            (6 * PAGE + 5120) as usize + 4 * (i - 32)
        } else if i >= 30 {
            (6 * PAGE + 4096) as usize + 512 * (i - 30)
        } else if i >= 28 {
            (7 * PAGE) as usize + (i - 28) * (PAGE - 4) as usize
        } else if i >= 20 {
            atomics as usize + 4 * (i - 20)
        } else {
            6 * PAGE as usize
                + [
                    512, 516, 1024, 1028, 1032, 1280, 1284, 1536, 2048, 2052, 2560, 3072, 3584,
                ][i - 7]
        };
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }))
}

// The first and third virtual pages and a second UAV alias one physical word.
// Keep every descriptor bound while the middle page changes from null to mapped.
fn check_tile_atomics(
    queue: &d3d12::CommandQueue,
    allocator: &d3d12::CommandAllocator,
    readback: &d3d12::Buffer,
    offset: u32,
) -> d3d12::Result<()> {
    use d3d12::{Reserved, TileHeap};
    use ringdx::graphics::tiled::{
        TILE_BYTES as PAGE, TileCoordinate, TileRange, TileRangeKind, TileRegion,
    };
    let device = queue.device();
    let heap = device.create_buffer_heap(HeapType::Default, 2 * PAGE)?;
    let storage = device.create_reserved_buffer(3 * PAGE, S::UNORDERED_ACCESS, true)?;
    let alias = device.create_reserved_buffer(PAGE, S::UNORDERED_ACCESS, true)?;
    let output = device.create_buffer(HeapType::Default, 12, S::UNORDERED_ACCESS)?;
    let table = device
        .create_compute_pipeline(&modern_shader_bytes::tiled_uav_alias_shader(false))?
        .create_table()?;
    for (slot, buffer) in [&storage, &alias, &output].into_iter().enumerate() {
        table.write_uav(slot as u32, Some((buffer, 0..buffer.size())))?;
    }
    let at = |x| TileCoordinate {
        x,
        ..Default::default()
    };
    let one = TileRegion {
        tiles: 1,
        box_size: None,
    };
    let resource = Reserved::Buffer(&storage);
    queue.update_tile_mappings(
        resource,
        &[(at(0), one), (at(2), one)],
        Some(TileHeap::Buffers(&heap)),
        vec![TileRange {
            count: 2,
            kind: TileRangeKind::Reuse { tile: 0 },
        }],
    )?;
    queue.copy_tile_mappings(Reserved::Buffer(&alias), at(0), resource, at(0), one)?;
    for phase in 0..2 {
        if phase == 1 {
            queue.update_tile_mappings(
                resource,
                &[(at(1), one)],
                Some(TileHeap::Buffers(&heap)),
                vec![TileRange {
                    count: 1,
                    kind: TileRangeKind::Sequential { first_tile: 1 },
                }],
            )?;
        }
        let mut list = device.create_command_list(0, allocator)?;
        list.set_compute_table(&table);
        list.dispatch([1; 3]);
        list.uav_barrier(None);
        list.transition_buffer(
            &output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(readback, offset + 12 * phase, &output, 0, 12);
        list.close()?;
        queue.execute_command_lists(&[&list])?;
    }
    // A structured counter lives on the third page. Its update must be
    // observable through the separate first-page alias at the same byte.
    let counter = device
        .create_compute_pipeline(&modern_shader_bytes::compute_counter_shader(true, false))?
        .create_table()?;
    counter.write_uav_with_counter(0, (&output, 0..12), (&storage, 2 * PAGE + 4096))?;
    let mut list = device.create_command_list(0, allocator)?;
    list.set_compute_table(&counter);
    list.dispatch([1; 3]);
    list.uav_barrier(None);
    list.transition_buffer(
        &output,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(readback, offset + 24, &alias, 4096, 4);
    list.copy_buffer_region(readback, offset + 28, &output, 0, 4);
    list.close()?;
    queue.execute_command_lists(&[&list])
}

// A tap on the last resident texel must be fully mapped, while a sample
// halfway across the page edge must include the null tap with weight 1/2.
fn check_tile_sampling(
    device: &d3d12::Device,
    list: &mut d3d12::CommandList,
    image: &d3d12::Texture,
    result: &d3d12::Buffer,
    offset: u32,
) -> d3d12::Result<()> {
    list.transition_texture(
        image,
        S::COPY_SOURCE,
        S::PIXEL_SHADER_RESOURCE,
        Transition::Full,
    );
    use ringdx::graphics::modern::SamplerReduction::{Maximum, Minimum, Weighted};
    let mapped = modern_shader_bytes::sparse_feedback_pixel_shader(127.5 / 256., 0.);
    let edge = modern_shader_bytes::sparse_feedback_pixel_shader(0.5, 0.);
    // Legacy DXBC keeps fixed t4/s2 slots. The standalone DXIL linker
    // packs the only used range of each register file into slot zero.
    draw_tile_samples(
        device,
        list,
        image,
        result,
        [
            (mapped.as_slice(), offset, 4, 2, Weighted),
            (edge.as_slice(), offset + 512, 4, 2, Weighted),
            (edge.as_slice(), offset + 1536, 4, 2, Minimum),
            (edge.as_slice(), offset + 2048, 4, 2, Maximum),
            (
                include_bytes!("../support/dxil/sparse.ps.dxil").as_slice(),
                offset + 1024,
                0,
                0,
                Weighted,
            ),
        ],
    )
}

fn draw_tile_samples<'a>(
    device: &d3d12::Device,
    list: &mut d3d12::CommandList,
    image: &d3d12::Texture,
    result: &d3d12::Buffer,
    samples: impl IntoIterator<
        Item = (
            &'a [u8],
            u32,
            u32,
            u32,
            ringdx::graphics::modern::SamplerReduction,
        ),
    >,
) -> d3d12::Result<()> {
    use ringdx::graphics::{
        AddressMode, BufferImageCopy, PixelFormat, Rect,
        modern::{Filter, SamplerDesc, VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let vertices = device.create_buffer(HeapType::Upload, 48, S::GENERIC_READ)?;
    vertices.write(
        0,
        bytemuck::cast_slice(&[[-1f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]]),
    )?;
    list.set_vertex_buffer(&vertices, 0, 16);
    for (shader, addr, srv, smp, reduction) in samples {
        let target = device.create_render_target(1, 1, PixelFormat::Abgr8888, S::RENDER_TARGET)?;
        let table = device
            .create_graphics_pipeline(
                &modern_shader_bytes::position_only_vertex_shader(),
                shader,
                Assembly::Triangles,
                &[VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                }],
            )?
            .create_table()?;
        let sampler = SamplerDesc {
            min: Filter::Linear,
            mag: Filter::Linear,
            mip: Filter::Point,
            u: AddressMode::Clamp,
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: f32::MAX,
        };
        table.pixel().write_texture_srv(srv, Some(image))?;
        table.pixel().write_sampler(
            smp,
            Some(ringdx::graphics::modern::SamplerBinding::from(sampler).with_reduction(reduction)),
        )?;
        list.set_render_target(&target);
        list.set_graphics_table(&table);
        list.draw_instanced(0..3, 0..1);
        list.transition_texture(&target, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
        list.copy_buffer_texture(
            result,
            &target,
            BufferImageCopy {
                offset: addr,
                pitch: 256,
                region: Rect {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1,
                },
                to_image: false,
            },
        );
    }
    Ok(())
}
