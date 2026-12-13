use super::*;
use crate::{
    direct3d::d3d12::{Reserved, TextureHeap, TileHeap, texture::layout::Layout},
    graphics::tiled::{
        TILE_BYTES as PAGE, TileCoordinate, TileRange, TileRangeKind as Kind, TileRegion,
    },
};

fn at(x: u32) -> TileCoordinate {
    TileCoordinate {
        x,
        ..Default::default()
    }
}

fn span(tiles: u32) -> TileRegion {
    TileRegion {
        tiles,
        box_size: None,
    }
}

fn page_ids(buffer: &crate::direct3d::d3d12::Buffer) -> Vec<Option<u64>> {
    let tiles = buffer.memory().tiled_resource().unwrap();
    (0..tiles.layout().total_tiles())
        .map(|i| {
            tiles
                .accesses(i)
                .into_iter()
                .next()
                .unwrap()
                .memory
                .map(|m| m.id())
        })
        .collect()
}

fn usage(device: &Device) -> u64 {
    device
        .dxgi_device()
        .adapter()
        .query_video_memory_info(device.process(), 0, 0)
        .unwrap()
        .current_usage
}

#[test]
fn sparse_input_views_gather_the_bound_range_even_when_it_reaches_the_end() {
    let (mut gpu, device, allocator) = setup();
    let target = device
        .create_render_target(8, 8, PixelFormat::Abgr8888, S::RENDER_TARGET)
        .unwrap();
    let vertices = device
        .create_reserved_buffer(PAGE, S::COMMON, false)
        .unwrap();
    let indices = device
        .create_reserved_buffer(PAGE, S::COMMON, false)
        .unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_graphics_pipeline(&graphics_pipeline(&device));
    list.set_render_target(&target);
    list.set_vertex_buffer(&vertices, PAGE - 48, 16);
    list.set_index_buffer(&indices, PAGE - 6, IndexWidth::U16);
    list.draw_indexed_instanced(0..3, 0..1, 0);
    list.close().unwrap();
    Group::accept(&device, QueueType::Direct, 1, &[&list])
        .unwrap()
        .execute(&mut gpu)
        .unwrap();
    assert_eq!(gpu.draws, [(true, 0, 0, 0)]);
    assert_eq!(gpu.copies.len(), 2);
    for (buffer, size) in [(&vertices, 48), (&indices, 6)] {
        assert!(gpu.copies.iter().any(|&(src, from, dst, to, n)| {
            src == buffer.memory().id() && src != dst && (from, to, n) == (PAGE - size, 0, size)
        }));
    }
}

#[test]
fn queued_mappings_pin_heaps_only_through_the_last_page_and_copy_overlaps_atomically() {
    let (mut gpu, device, _) = setup();
    let queue = device.create_command_queue(QueueType::Copy, 0, 0).unwrap();
    let buffer = device
        .create_reserved_buffer(4 * PAGE, S::COMMON, false)
        .unwrap();
    let reserved = Reserved::Buffer(&buffer);
    assert_eq!(usage(&device), 0);
    let first = device
        .create_buffer_heap(HeapType::Default, 2 * PAGE)
        .unwrap();
    let second = device.create_buffer_heap(HeapType::Default, PAGE).unwrap();
    let map = |heap: Option<TileHeap<'_>>, x, n, kind| {
        queue.update_tile_mappings(
            reserved,
            &[(at(x), span(n))],
            heap,
            vec![TileRange { count: n, kind }],
        )
    };
    let fence = device.create_fence(0, 0).unwrap();
    queue.wait(&fence, 1).unwrap();
    assert_eq!(
        map(
            Some(TileHeap::Buffers(&first)),
            0,
            3,
            Kind::Sequential { first_tile: 0 }
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    map(
        Some(TileHeap::Buffers(&first)),
        0,
        2,
        Kind::Sequential { first_tile: 0 },
    )
    .unwrap();
    map(
        Some(TileHeap::Buffers(&second)),
        2,
        2,
        Kind::Reuse { tile: 0 },
    )
    .unwrap();
    assert!(
        device
            .create_placed_buffer(&first, 0, 4, S::COMMON)
            .is_err()
    );
    device.submit(&mut gpu).unwrap();
    assert_eq!(page_ids(&buffer), vec![None; 4]);
    fence.signal(1).unwrap();
    device.submit(&mut gpu).unwrap();
    let ids = page_ids(&buffer);
    assert!(ids.iter().all(Option::is_some));
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert_eq!(ids[2], ids[3]);
    queue
        .copy_tile_mappings(reserved, at(1), reserved, at(0), span(3))
        .unwrap();
    drop(second);
    device.submit(&mut gpu).unwrap();
    assert_eq!(page_ids(&buffer), [ids[0], ids[0], ids[1], ids[2]]);
    assert_eq!(usage(&device), u64::from(3 * PAGE));
    queue
        .update_tile_mappings(
            reserved,
            &[(at(0), span(4))],
            None,
            vec![
                TileRange {
                    count: 3,
                    kind: Kind::Skip,
                },
                TileRange {
                    count: 1,
                    kind: Kind::Null,
                },
            ],
        )
        .unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(usage(&device), u64::from(2 * PAGE));
    assert_eq!(page_ids(&buffer), [ids[0], ids[0], ids[1], None]);
    map(None, 0, 3, Kind::Null).unwrap();
    device.submit(&mut gpu).unwrap();
    device
        .create_placed_buffer(&first, 0, 4, S::COMMON)
        .unwrap();
    drop(first);
    assert_eq!(usage(&device), 0);
}

#[test]
fn reserved_depth_follows_physical_pages_across_remaps_and_submission_rollback() {
    use crate::direct3d::d3d12::state::GroupStates;
    use crate::graphics::modern::SamplePositions;
    let (mut gpu, device, _) = setup();
    let create = || {
        device
            .create_reserved_texture_2d([128, 128], PixelFormat::Z24S8, 2, S::DEPTH_WRITE)
            .unwrap()
    };
    let a = create();
    let b = create();
    let heap = TextureHeap::new(&device, 2 * u64::from(PAGE), PAGE.into(), 0x84).unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let map = |target: &crate::direct3d::d3d12::Texture, tile| {
        queue
            .update_tile_mappings(
                Reserved::Texture(target),
                &[(at(0), span(1))],
                Some(TileHeap::Textures(&heap)),
                vec![TileRange {
                    count: 1,
                    kind: Kind::Reuse { tile },
                }],
            )
            .unwrap();
    };
    let custom = SamplePositions::new(1, 1, &[[-3, 4]]).unwrap();
    // A write to null tiles cannot tag future mappings.
    let mut states = GroupStates::default();
    states.set_depth(&a.color, Some(&custom), false).unwrap();
    states.publish(QueueType::Direct);
    map(&a, 0);
    map(&b, 0);
    device.submit(&mut gpu).unwrap();
    let mut states = GroupStates::default();
    states.check_depth(&a.color, None).unwrap();
    states.set_depth(&a.color, Some(&custom), false).unwrap();
    assert_eq!(
        states.check_depth(&b.color, None),
        Err(Error::INVALID_ARGUMENT)
    );
    states.publish(QueueType::Direct);
    let mut abandoned = GroupStates::default();
    abandoned.set_depth(&b.color, None, false).unwrap();
    drop(abandoned);
    map(&a, 1);
    device.submit(&mut gpu).unwrap();
    let states = GroupStates::default();
    states.check_depth(&a.color, None).unwrap();
    assert_eq!(
        states.check_depth(&b.color, None),
        Err(Error::INVALID_ARGUMENT)
    );
    states.check_depth(&b.color, Some(&custom)).unwrap();
    map(&a, 0);
    device.submit(&mut gpu).unwrap();
    assert_eq!(
        GroupStates::default().check_depth(&a.color, None),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn reserved_depth_edge_tiles_preserve_packed_aliases_in_row_padding() {
    use crate::direct3d::d3d12::state::GroupStates;
    use crate::graphics::modern::{SamplePositions, Sampling};
    let (mut gpu, device, _) = setup();
    let edge = device
        .create_reserved_texture_2d([129, 129], PixelFormat::Z24S8, 2, S::DEPTH_WRITE)
        .unwrap();
    let tail = device
        .create_reserved_texture(
            Layout {
                dimension: 3,
                width: 2,
                height: 2,
                layers: 1,
                mips: 2,
                format: 45,
            },
            Sampling::SINGLE,
            2,
            S::DEPTH_WRITE,
        )
        .unwrap();
    let heap = TextureHeap::new(&device, 4 * u64::from(PAGE), PAGE.into(), 0x84).unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    // The second page of the edge image uses only bytes 0..4 in each row.
    // Mip 1 of the packed alias uses bytes 16..20 on that same page.
    for (image, count, first_tile) in [(&edge, 4, 0), (&tail, 1, 1)] {
        queue
            .update_tile_mappings(
                Reserved::Texture(image),
                &[(at(0), span(count))],
                Some(TileHeap::Textures(&heap)),
                vec![TileRange {
                    count,
                    kind: Kind::Sequential { first_tile },
                }],
            )
            .unwrap();
    }
    device.submit(&mut gpu).unwrap();
    let mip = tail.subresource(1).unwrap();
    let pattern = SamplePositions::new(1, 1, &[[-3, 4]]).unwrap();
    let mut states = GroupStates::default();
    states.set_depth(&mip.color, Some(&pattern), false).unwrap();
    states.set_depth(&edge.color, None, false).unwrap();
    states.publish(QueueType::Direct);
    let states = GroupStates::default();
    states.check_depth(&mip.color, Some(&pattern)).unwrap();
    assert_eq!(
        states.check_depth(&mip.color, None),
        Err(Error::INVALID_ARGUMENT)
    );
    states.check_depth(&edge.color, None).unwrap();

    let mut spans = Vec::new();
    edge.color
        .image
        .tiled_resource()
        .unwrap()
        .visit_reserved_pages(|_, bytes| {
            spans.push(bytes);
            Ok::<_, Error>(())
        })
        .unwrap();
    assert_eq!(spans.len(), 1 + 128 + 1 + 1);
    assert_eq!(spans[0], 0..PAGE);
    assert_eq!(spans[128], 127 * 512..127 * 512 + 4);
    assert_eq!(spans[129], 0..512);
    assert_eq!(spans[130], 0..4);
}

#[test]
fn texture_arrays_share_one_virtual_space_and_reject_incompatible_heaps() {
    let (mut gpu, device, _) = setup();
    let texture = device
        .create_reserved_texture(
            Layout {
                dimension: 3,
                width: 256,
                height: 128,
                layers: 2,
                mips: 2,
                format: 28,
            },
            crate::graphics::modern::Sampling::SINGLE,
            0,
            S::COMMON,
        )
        .unwrap();
    let reserved = Reserved::Texture(&texture);
    let layout = reserved.layout().unwrap();
    assert_eq!(layout.total_tiles(), 6);
    assert_eq!(layout.packed_mips().first_tile, 2);
    assert_eq!(layout.subresource_tiling(2).unwrap().first_tile, 3);
    assert_eq!(usage(&device), 0);
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let coordinates = TileCoordinate {
        subresource: 2,
        ..at(0)
    };
    let map = |heap: &TextureHeap| {
        queue.update_tile_mappings(
            reserved,
            &[(coordinates, span(3))],
            Some(TileHeap::Textures(heap)),
            vec![TileRange {
                count: 3,
                kind: Kind::Reuse { tile: 0 },
            }],
        )
    };
    let wrong = TextureHeap::new(&device, PAGE.into(), PAGE.into(), 0x84).unwrap();
    assert_eq!(map(&wrong), Err(Error::INVALID_ARGUMENT));
    drop(wrong);
    let heap = TextureHeap::new(&device, PAGE.into(), PAGE.into(), 0x44).unwrap();
    map(&heap).unwrap();
    drop(heap);
    device.submit(&mut gpu).unwrap();
    assert_eq!(usage(&device), u64::from(PAGE));
    let image = texture.subresource(3).unwrap();
    let memory = &image.color.image.tiled_resource().unwrap().memory;
    assert!(
        memory
            .accesses(5)
            .into_iter()
            .next()
            .unwrap()
            .memory
            .is_some()
    );
    drop(texture);
    drop(image);
    assert_eq!(usage(&device), 0);
}

#[test]
fn mixed_heap_mapping_copy_checks_the_physical_class_before_publishing_any_page() {
    let (mut gpu, device, _) = setup();
    let queue = device.create_command_queue(QueueType::Copy, 0, 0).unwrap();
    let source = device
        .create_reserved_buffer(2 * PAGE, S::COMMON, false)
        .unwrap();
    let texture = device
        .create_reserved_texture_2d([256, 128], PixelFormat::Abgr8888, 0, S::COMMON)
        .unwrap();
    let src = Reserved::Buffer(&source);
    let dst = Reserved::Texture(&texture);
    let shared = device.create_buffer_heap(HeapType::Default, PAGE).unwrap();
    let buffers = device
        .create_buffer_heap_with_flags(HeapType::Default, PAGE, 0xc0)
        .unwrap();
    let map = |resource, x, heap| {
        queue.update_tile_mappings(
            resource,
            &[(at(x), span(1))],
            Some(TileHeap::Buffers(heap)),
            vec![TileRange {
                count: 1,
                kind: Kind::Reuse { tile: 0 },
            }],
        )
    };
    assert_eq!(map(dst, 0, &buffers), Err(Error::INVALID_ARGUMENT));
    map(src, 0, &shared).unwrap();
    map(src, 1, &buffers).unwrap();
    queue
        .copy_tile_mappings(dst, at(0), src, at(0), span(2))
        .unwrap();
    assert_eq!(device.submit(&mut gpu), Err(Error::INVALID_CALL));
    let page = |index| {
        texture
            .color
            .image
            .tiled_resource()
            .unwrap()
            .memory
            .accesses(index)
            .into_iter()
            .next()
            .unwrap()
            .memory
            .map(|m| m.id())
    };
    assert_eq!([page(0), page(1)], [None, None]);
    queue
        .copy_tile_mappings(dst, at(0), src, at(0), span(1))
        .unwrap();
    device.submit(&mut gpu).unwrap();
    assert!(page(0).is_some());
    assert_eq!(page(0), page_ids(&source)[0]);
    assert_eq!(page(1), None);
}

#[test]
fn copy_tiles_uses_mappings_at_execution_and_validates_before_the_first_transfer() {
    let (mut gpu, device, alloc) = setup();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let buffer = device
        .create_reserved_buffer(PAGE * 2, S::COPY_DEST, false)
        .unwrap();
    let reserved = Reserved::Buffer(&buffer);
    let upload = device
        .create_buffer(HeapType::Upload, PAGE * 2, S::GENERIC_READ)
        .unwrap();
    let readback = device
        .create_buffer(HeapType::Readback, PAGE * 2, S::COPY_DEST)
        .unwrap();
    let heap = device.create_buffer_heap(HeapType::Default, PAGE).unwrap();
    let mut list = device.create_command_list(0, &alloc).unwrap();
    list.copy_tiles(reserved, at(0), span(2), &upload, 0, true);
    list.transition_buffer(&buffer, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    list.copy_tiles(reserved, at(0), span(2), &readback, 0, false);
    list.close().unwrap();
    queue
        .update_tile_mappings(
            reserved,
            &[(at(1), span(1))],
            Some(TileHeap::Buffers(&heap)),
            vec![TileRange {
                count: 1,
                kind: Kind::Sequential { first_tile: 0 },
            }],
        )
        .unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    device.submit(&mut gpu).unwrap();
    let physical = page_ids(&buffer)[1].unwrap();
    assert_eq!(gpu.copies.len(), 3);
    assert_eq!(
        gpu.copies[0],
        (upload.memory().id(), PAGE, physical, 0, PAGE)
    );
    assert_ne!(gpu.copies[1].0, physical);
    assert_eq!(
        gpu.copies[2],
        (physical, 0, readback.memory().id(), PAGE, PAGE)
    );
    let mut invalid = device.create_command_list(0, &alloc).unwrap();
    invalid.copy_tiles(reserved, at(0), span(1), &upload, 1, true);
    assert_eq!(invalid.close(), Err(Error::INVALID_ARGUMENT));
    let mut invalid = device.create_command_list(0, &alloc).unwrap();
    invalid.copy_tiles(reserved, at(0), span(1), &upload, 0, true);
    invalid.copy_tiles(reserved, at(0), span(1), &upload, 0, false);
    invalid.close().unwrap();
    queue.execute_command_lists(&[&invalid]).unwrap();
    assert_eq!(device.submit(&mut gpu), Err(Error::INVALID_ARGUMENT));
    assert_eq!(gpu.copies.len(), 3);
}

#[test]
fn cached_mapping_lease_rechecks_eviction_and_preserves_page_identity() {
    let (mut gpu, device, allocator) = setup();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let buffer = device
        .create_reserved_buffer(PAGE, S::COMMON, false)
        .unwrap();
    let heap = device.create_buffer_heap(HeapType::Default, PAGE).unwrap();
    let upload = device
        .create_buffer(HeapType::Upload, PAGE, S::GENERIC_READ)
        .unwrap();
    queue
        .update_tile_mappings(
            Reserved::Buffer(&buffer),
            &[(at(0), span(1))],
            Some(TileHeap::Buffers(&heap)),
            vec![TileRange {
                count: 1,
                kind: Kind::Sequential { first_tile: 0 },
            }],
        )
        .unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.copy_tiles(Reserved::Buffer(&buffer), at(0), span(1), &upload, 0, true);
    list.close().unwrap();
    let change = |acquire| {
        let mut batch = crate::graphics::ResidencyBatch::default();
        batch.add(heap.residency().unwrap()).unwrap();
        batch.apply(acquire).unwrap();
    };
    let submit = |gpu: &mut Gpu| {
        queue.execute_command_lists(&[&list]).unwrap();
        device.submit(gpu)
    };
    submit(&mut gpu).unwrap();
    change(false);
    assert_eq!(submit(&mut gpu), Err(Error::INVALID_CALL));
    change(true);
    submit(&mut gpu).unwrap();
    assert_eq!(gpu.copies.len(), 2);
    assert_eq!(gpu.copies[0], gpu.copies[1]);
}
