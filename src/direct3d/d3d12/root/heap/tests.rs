use super::*;
use crate::{
    direct3d::d3d12::{Device, Devices, QueueType, ResourceState},
    dxgi,
    graphics::{
        Clear, Draw, RenderError, Renderer, ResidencyBatch,
        modern::{BufferMemory, Dispatch},
    },
};

#[derive(Default)]
struct Gpu(usize, Vec<Vec<BufferMemory>>);
impl Renderer for Gpu {
    fn sampled_atlas_extent(&self) -> u32 {
        64
    }

    fn modern_texture_support(
        &self,
        format: PixelFormat,
    ) -> crate::graphics::modern::TextureSupport {
        let volume = matches!(
            format,
            PixelFormat::Abgr8888 | PixelFormat::Typed(TypedFormat::Rgb10A2Unorm)
        );
        crate::graphics::modern::TextureSupport {
            texture_1d: format == PixelFormat::Abgr8888,
            texture_3d: volume,
            texture_2d: format.rgba8_target()
                || format.attachment_depth()
                || matches!(format, PixelFormat::Compressed(_) | PixelFormat::Typed(_)),
            depth_stencil: format.attachment_depth(),
            mip: volume,
            sample_count_four: format == PixelFormat::Abgr8888,
            ..Default::default()
        }
    }

    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn dispatch_modern(&mut self, packet: &Dispatch<'_>) -> std::result::Result<(), RenderError> {
        self.1.push(
            packet
                .shader_resources
                .iter()
                .flatten()
                .map(|srv| srv.buffer.clone())
                .collect(),
        );
        self.0 += 1;
        Ok(())
    }
    fn copy_tile_buffers(
        &mut self,
        copies: &[crate::graphics::tiled::TileBufferCopy],
        _: Option<&crate::graphics::modern::Predicate>,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!(copies.len(), 2);
        assert!(
            copies
                .iter()
                .all(|copy| copy.destination.tiled_resource().is_none())
        );
        self.0 += 1;
        Ok(())
    }
}

fn device(gpu: &impl Renderer) -> Device {
    let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    Devices::default().create(1, adapter, gpu).unwrap()
}

#[test]
fn placed_compute_reads_refresh_before_each_dispatch() {
    let mut gpu = Gpu::default();
    let device = device(&gpu);
    let heap = device
        .create_buffer_heap(HeapType::Default, 131072)
        .unwrap();
    let src = device
        .create_placed_buffer(&heap, 65536, 256, ResourceState::COMMON)
        .unwrap();
    let dst = device
        .create_placed_buffer(&heap, 0, 64, ResourceState::COMMON)
        .unwrap();
    let table = device
        .create_compute_pipeline(&crate::test_dxbc::compute_buffer_srv_file(2))
        .unwrap()
        .create_table()
        .unwrap();
    table.write_srv(0, Some((&src, 4..8))).unwrap();
    table.write_srv(1, Some((&src, 128..136))).unwrap();
    table.write_uav(0, Some((&dst, 0..64))).unwrap();
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.dispatch([1; 3]);
    list.close().unwrap();
    device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap()
        .execute_command_lists(&[&list])
        .unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(gpu.0, 4); // One pair of GPU copies per dispatch.
    for reads in &gpu.1 {
        assert_eq!([reads[0].size(), reads[1].size()], [4, 8]);
        assert!(reads.iter().all(|r| r.id() != dst.memory().id()));
    }
}

#[test]
fn placed_vertex_reads_use_the_pixels_writable_heap_without_masking_overlap() {
    use crate::{graphics::programmable::Assembly, test_dxbc as dxbc};
    let device = device(&Gpu::default());
    let heap = device
        .create_buffer_heap(HeapType::Default, 131072)
        .unwrap();
    let src = device
        .create_placed_buffer(&heap, 65536, 64, ResourceState::COMMON)
        .unwrap();
    let dst = device
        .create_placed_buffer(&heap, 0, 64, ResourceState::COMMON)
        .unwrap();
    let table = device
        .create_graphics_pipeline(
            &dxbc::raw_buffer_position_vertex_shader(),
            &dxbc::pixel_buffer_srv_file(0, true),
            Assembly::Triangles,
            &[],
        )
        .unwrap()
        .create_table()
        .unwrap();
    table.vertex().write_srv(4, Some((&src, 16..32))).unwrap();
    for writable in [&dst, &src] {
        table.pixel().write_uav(1, Some((writable, 0..64))).unwrap();
        let stages = table.snapshot(&mut Default::default()).unwrap();
        let vs = stages[0].as_ref().unwrap();
        let ps = stages[1].as_ref().unwrap();
        let check = vs.validate_with_uavs(
            &mut Default::default(),
            ResourceState::NON_PIXEL_SHADER_RESOURCE,
            ps,
        );
        if writable.same_object(&src) {
            assert_eq!(check, Err(Error::UNSUPPORTED));
        } else {
            check.unwrap();
            let read = vs.reads[4].as_ref().unwrap();
            assert_eq!((read.offset, read.size, read.buffer.size()), (0, 16, 16));
            assert_ne!(read.buffer.id(), dst.memory().id());
        }
    }
}

#[test]
fn graphics_arrays_link_per_stage_and_check_shared_uavs_before_gather() {
    use super::super::{Pipeline, Signature, Stage, State};
    use crate::{
        direct3d::d3d12::state::GroupStates, graphics::programmable::Assembly,
        shaders::dxbc::RegisterLink,
    };
    let device = device(&Gpu::default());
    let (vs, ps) = crate::test_dxbc::graphics_large_srv_arrays();
    let signature = |flags, visibility| {
        let words = [
            1u32,
            1,
            24,
            0,
            0,
            flags,
            0,
            visibility,
            36,
            1,
            44,
            0,
            u32::MAX,
            17,
            5,
            2,
        ];
        Rc::new(Signature::decode(words.map(u32::to_le_bytes).as_flattened()).unwrap())
    };
    let link = |root: Rc<Signature>| {
        let mut link = RegisterLink::default();
        let (vs, vertex) = root.shader(&mut link, Stage::Vertex, &vs)?;
        let (ps, pixel) = root.shader(&mut link, Stage::Pixel, &ps)?;
        let pipeline = device.create_graphics_pipeline(&vs, &ps, Assembly::Triangles, &[])?;
        let mut regs: [crate::shaders::dxbc::Registers; 5] = Default::default();
        regs[0] = vertex;
        regs[1] = pixel;
        Pipeline::graphics(root, pipeline, regs)
    };
    let root = signature(0, 0);
    let pso = link(root.clone()).unwrap();
    assert_eq!(pso.inputs.len(), 2);
    assert!(link(signature(32, 0)).is_err());
    assert!(link(signature(0, 5)).is_err());
    let super::super::Program::Graphics(graphics) = &pso.program else {
        unreachable!()
    };
    let module = naga::front::wgsl::parse_str(graphics.pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let table = graphics.create_table().unwrap();
    let heap = Heap::new(false, 1024, None).unwrap();
    let mut state = State::default();
    state.graphics.signature(Some(root.clone()));
    state
        .set_heaps(QueueType::Direct, [Some(heap.clone()), None])
        .unwrap();
    state.table(true, 0, heap.clone(), false, 1).unwrap();
    for (input, stage) in pso.inputs.iter().zip([table.vertex(), table.pixel()]) {
        state.graphics.apply(input, &root, stage).unwrap();
    }
    let a = device
        .create_buffer(HeapType::Upload, 8, ResourceState::GENERIC_READ)
        .unwrap();
    let placed = device
        .create_buffer_heap(HeapType::Default, 131072)
        .unwrap();
    let b = device
        .create_placed_buffer(&placed, 65536, 8, ResourceState::COMMON)
        .unwrap();
    for (index, buffer) in [(3, &a), (3 + 255, &b)] {
        let descriptor = Descriptor::buffer(
            Some(buffer),
            Some(ComponentMapping::default()),
            0,
            2,
            0,
            39,
            true,
        )
        .unwrap();
        heap.write(index, Rc::new(descriptor)).unwrap();
    }
    let mut shared = SharedArrays::default();
    let views = table.snapshot(&mut shared).unwrap();
    let mut gpu = Gpu::default();
    for stage in views.iter().flatten() {
        assert_eq!(stage.reads[0].as_ref().unwrap().size, 256 * 8);
        assert_eq!(stage.reads[1].as_ref().unwrap().size, 16);
        stage.gather_arrays(&mut gpu).unwrap();
    }
    assert_eq!(gpu.0, 1);
    // Another draw in this submission shares both allocations, yet gathers
    // once again in case an earlier command updated a source.
    let next = table.snapshot(&mut shared).unwrap();
    for stage in next.iter().flatten() {
        stage.gather_arrays(&mut gpu).unwrap();
    }
    assert_eq!(gpu.0, 2);
    for slot in 0..2 {
        let ids = [0, 1].map(|stage| {
            views[stage].as_ref().unwrap().reads[slot]
                .as_ref()
                .unwrap()
                .buffer
                .id()
        });
        assert_eq!(ids[0], ids[1]);
        assert_eq!(
            ids[0],
            next[0].as_ref().unwrap().reads[slot]
                .as_ref()
                .unwrap()
                .buffer
                .id()
        );
    }
    // Two raw words end the first view. A remapped .z must not fetch
    // the first word of the second view, even with a shared payload.
    let remapped = Descriptor::buffer(
        Some(&a),
        Some(ComponentMapping::new(0x1a82).unwrap()),
        0,
        2,
        0,
        39,
        true,
    )
    .unwrap();
    heap.write(3, Rc::new(remapped)).unwrap();
    let mixed = table.snapshot(&mut Default::default()).unwrap();
    for stage in mixed.iter().flatten() {
        let rows = stage.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap();
        assert_eq!(rows.len(), 256 * 12);
        assert_eq!(
            &rows[..12],
            [0u32, 2, 0x0c0a_0000].map(u32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            &rows[255 * 12..],
            [2u32, 2, 0].map(u32::to_le_bytes).as_flattened()
        );
    }
    let writes = device
        .create_compute_pipeline(&crate::test_dxbc::compute_fill_shader())
        .unwrap()
        .create_table()
        .unwrap();
    // Gathered bytes are private during the draw. A writable allocation
    // can share the same heap, but no live counter may alias the source.
    let destination = device
        .create_placed_buffer(&placed, 0, 8, ResourceState::COMMON)
        .unwrap();
    writes.write_uav(0, Some((&destination, 0..8))).unwrap();
    let separate = ShaderTable::snapshot(&writes).unwrap();
    let counted = device
        .create_compute_pipeline(&crate::test_dxbc::compute_counter_shader(false, false))
        .unwrap()
        .create_table()
        .unwrap();
    let independent = device
        .create_buffer(HeapType::Default, 8, ResourceState::COMMON)
        .unwrap();
    counted
        .write_uav_with_counter(0, (&independent, 0..8), (&b, 0))
        .unwrap();
    let overlap = ShaderTable::snapshot(&counted).unwrap();
    writes.write_uav(0, Some((&b, 0..8))).unwrap();
    let uavs = ShaderTable::snapshot(&writes).unwrap();
    for (stage, usage) in [
        ResourceState::NON_PIXEL_SHADER_RESOURCE,
        ResourceState::PIXEL_SHADER_RESOURCE,
    ]
    .into_iter()
    .enumerate()
    {
        let check = |writes| {
            views[stage].as_ref().unwrap().validate_with_uavs(
                &mut GroupStates::default(),
                usage,
                writes,
            )
        };
        assert_eq!(
            [check(&separate), check(&overlap), check(&uavs)],
            [Ok(()), Err(Error::UNSUPPORTED), Err(Error::UNSUPPORTED)]
        );
    }
    // The next snapshot must honor volatile writes, even when the heap,
    // offset and range have not changed.
    let replacement = Descriptor::buffer(
        Some(&a),
        Some(ComponentMapping::default()),
        0,
        2,
        0,
        39,
        true,
    )
    .unwrap();
    heap.write(3 + 255, Rc::new(replacement)).unwrap();
    for stage in table
        .snapshot(&mut Default::default())
        .unwrap()
        .iter()
        .flatten()
    {
        assert_eq!(
            stage.reads[1].as_ref().unwrap().buffer.id(),
            a.memory().id()
        );
    }
}

#[test]
fn indexed_typed_views_promote_only_differing_live_formats_or_mappings() {
    use crate::shaders::dxbc::{BindingRange, RegisterLink};
    let device = device(&Gpu::default());
    let shader =
        crate::test_dxbc::compute_large_srv_array(crate::test_dxbc::ArrayInput::Uint, u32::MAX);
    let (code, registers) = RegisterLink::default()
        .shader(&shader, &|_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(u32::MAX),
        })
        .unwrap();
    let table = device
        .compile_compute(&code, registers.binding_model())
        .unwrap()
        .create_table()
        .unwrap();
    let heap = Heap::new(false, 130, None).unwrap();
    table.link(Link {
        table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
        offset: 0,
        file: File::Srv,
        slot: 0,
        projection: None,
        array: Some(registers.buffer_array(0).unwrap()),
    });
    let a = device
        .create_buffer(HeapType::Default, 64, ResourceState::COMMON)
        .unwrap();
    let b = device
        .create_buffer(HeapType::Default, 64, ResourceState::COMMON)
        .unwrap();
    let mapping = ComponentMapping::new(0x1a81).unwrap();
    let set = |slot, buffer, format, first, count| {
        let descriptor =
            Descriptor::buffer(buffer, Some(mapping), first, count, 0, format as u32, false)
                .unwrap();
        heap.write(slot, Rc::new(descriptor)).unwrap();
    };
    set(129, None, TypedFormat::Rg32Uint, 0, 1);
    let empty = ShaderTable::snapshot(&table).unwrap();
    assert!(empty.reads.get(1).is_none_or(Option::is_none));
    assert_eq!(empty.reads[0].as_ref().unwrap().size, 130 * 8);
    set(128, Some(&a), TypedFormat::Rg8Uint, 1, 1);
    let single = ShaderTable::snapshot(&table).unwrap();
    let payload = single.reads[1].as_ref().unwrap();
    assert_eq!(payload.components, mapping);
    assert_eq!(
        (payload.typed_format, payload.offset, payload.size),
        (Some(TypedFormat::Rg8Uint), 2, 2)
    );
    // Round down the start of one range and up the end of the
    // other. Neither logical view includes its neighboring half-word.
    set(0, Some(&b), TypedFormat::Rg8Uint, 0, 1);
    let halves = ShaderTable::snapshot(&table).unwrap();
    assert_eq!(halves.reads[1].as_ref().unwrap().size, 8);
    let rows = halves.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(&rows[..8], [0u32, 1].map(u32::to_le_bytes).as_flattened());
    assert_eq!(
        &rows[128 * 8..129 * 8],
        [3u32, 1].map(u32::to_le_bytes).as_flattened()
    );

    let short = device
        .create_buffer(HeapType::Default, 6, ResourceState::COMMON)
        .unwrap();
    set(128, Some(&short), TypedFormat::Rg8Uint, 2, 1);
    assert!(matches!(
        ShaderTable::snapshot(&table),
        Err(Error::UNSUPPORTED)
    ));
    set(128, Some(&a), TypedFormat::Rg8Uint, 2, 2);
    let packed = ShaderTable::snapshot(&table).unwrap();
    let payload = packed.reads[1].as_ref().unwrap();
    assert_eq!(payload.components, mapping);
    let metadata = packed.reads[0].as_ref().unwrap();
    assert_eq!(metadata.components, ComponentMapping::default());
    assert_eq!(metadata.size, 130 * 8);
    assert_eq!(
        (payload.typed_format, payload.size),
        (Some(TypedFormat::Rg8Uint), 8)
    );
    let identity = Descriptor::buffer(
        Some(&a),
        Some(ComponentMapping::default()),
        0,
        2,
        0,
        TypedFormat::Rg8Uint as u32,
        false,
    )
    .unwrap();
    heap.write(128, Rc::new(identity)).unwrap();
    let mixed = |second_layout: u32| {
        let views = ShaderTable::snapshot(&table).unwrap();
        let payload = views.reads[1].as_ref().unwrap();
        assert_eq!(payload.components, ComponentMapping::default());
        assert_eq!(payload.typed_format, Some(TypedFormat::R8Uint));
        let metadata = views.reads[0].as_ref().unwrap();
        assert_eq!(metadata.size, 130 * 12);
        assert_eq!(metadata.typed_format, Some(TypedFormat::Rgb32Uint));
        let rows = metadata.buffer.cpu_contents().unwrap();
        assert_eq!(
            &rows[..12],
            [0u32, 1, 0x0c09_4082].map(u32::to_le_bytes).as_flattened()
        );
        assert!(rows[12..128 * 12].iter().all(|&x| x == 0));
        assert_eq!(
            &rows[128 * 12..129 * 12],
            [4u32, 2, second_layout]
                .map(u32::to_le_bytes)
                .as_flattened()
        );
        assert_eq!(&rows[129 * 12..], &[0; 12]);
    };
    mixed(0x4082);
    set(128, Some(&a), TypedFormat::Rg16Uint, 0, 2);
    mixed(0x0c09_4104);
    set(0, Some(&a), TypedFormat::R32Uint, 2, 1);
    let one = ShaderTable::snapshot(&table).unwrap();
    let view = one.reads[1].as_ref().unwrap();
    assert_eq!(view.buffer.id(), a.memory().id());
    assert_eq!((view.offset, view.size), (0, 12));
    let metadata = one.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(
        &metadata[..12],
        [8u32, 1, 0x0c09_2204].map(u32::to_le_bytes).as_flattened()
    );
    set(128, Some(&a), TypedFormat::R32Uint, 1, 1);
    let same = ShaderTable::snapshot(&table).unwrap();
    assert_eq!(same.reads[0].as_ref().unwrap().size, 130 * 8);
    assert_eq!(
        same.reads[1].as_ref().unwrap().typed_format,
        Some(TypedFormat::R32Uint)
    );
    // An indirect UINT range may overlap signed, structured and texture
    // descriptors. Only the matching slot contributes to this projection.
    set(128, Some(&a), TypedFormat::Rg16Sint, 0, 2);
    let structured = Descriptor::buffer(Some(&a), Some(mapping), 0, 2, 4, 0, false).unwrap();
    heap.write(5, Rc::new(structured)).unwrap();
    let texture = device
        .create_texture_2d([1; 2], PixelFormat::Abgr8888, 1, 0, ResourceState::COMMON)
        .unwrap();
    let unrelated = Descriptor::texture(&texture, false).unwrap();
    heap.write(6, Rc::new(unrelated)).unwrap();
    drop(texture);
    let filtered = ShaderTable::snapshot(&table).unwrap();
    let rows = filtered.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(&rows[4..8], &1u32.to_le_bytes());
    assert!(rows[8..].iter().all(|&v| v == 0));
    assert_eq!(
        table.write_typed_srv(1, TypedFormat::Rg16Sint, Some((&a, 0..8))),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn large_views_pack_each_resource_once_and_snapshot_volatile_rows() {
    use crate::direct3d::d3d12::{BufferLease, state::GroupStates};
    use crate::shaders::dxbc::{BindingRange, RegisterLink};
    use std::task::{Context, Poll, Waker};
    struct Upload;
    impl BufferLease for Upload {
        fn read(&self, start: u32, bytes: &mut [u8]) -> Result<()> {
            assert_eq!((start, bytes.len()), (16, 24));
            bytes.fill(0xa5);
            Ok(())
        }
        fn write(&self, _: u32, _: &[u8]) -> Result<()> {
            unreachable!()
        }
    }
    let mut gpu = Gpu::default();
    let device = device(&gpu);
    let shader = crate::test_dxbc::compute_large_srv_array(
        crate::test_dxbc::ArrayInput::Structured,
        1_000_000,
    );
    let (code, regs) = RegisterLink::default()
        .shader(&shader, &|_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(u32::MAX),
        })
        .unwrap();
    let table = device
        .compile_compute(&code, regs.binding_model())
        .unwrap()
        .create_table()
        .unwrap();
    let heap = Heap::new(false, 1_000_000, None).unwrap();
    table.link(Link {
        table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
        offset: 0,
        file: File::Srv,
        slot: 0,
        projection: None,
        array: Some(regs.buffer_array(0).unwrap()),
    });
    let placed = device.create_buffer_heap(HeapType::Upload, 131072).unwrap();
    let a = device
        .create_placed_buffer(&placed, 65536, 64, ResourceState::GENERIC_READ)
        .unwrap();
    let Poll::Ready(Ok(_map)) = std::pin::pin!(a.map(&mut gpu, Some(0..0), Rc::new(Upload)))
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("upload map");
    };
    let b = device
        .create_buffer(HeapType::Default, 64, ResourceState::COMMON)
        .unwrap();
    let descriptor = |buffer, first| {
        Rc::new(
            Descriptor::buffer(
                buffer,
                Some(ComponentMapping::default()),
                first,
                1,
                8,
                0,
                false,
            )
            .unwrap(),
        )
    };
    heap.write(0, descriptor(Some(&a), 2)).unwrap();
    heap.write(127, descriptor(Some(&b), 4)).unwrap();
    heap.write(128, descriptor(Some(&a), 4)).unwrap();
    heap.write(999_998, descriptor(None, 0)).unwrap();
    heap.write(999_999, descriptor(Some(&b), 2)).unwrap();
    let rows = || {
        let views = ShaderTable::snapshot(&table).unwrap();
        let mut states = GroupStates::default();
        views
            .validate(&mut states, ResourceState::NON_PIXEL_SHADER_RESOURCE)
            .unwrap();
        states.uploads.capture().unwrap();
        let data = views.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap();
        (data, views.reads[1].as_ref().unwrap().size)
    };
    let (first, size) = rows();
    let data = a.memory().cpu_contents().unwrap();
    assert_eq!(&data[65536 + 16..65536 + 40], &[0xa5; 24]);
    assert_eq!(size, 48);
    assert_eq!(first.len(), 8_000_000);
    assert_eq!(
        &first[127 * 8..129 * 8],
        [5u32, 1, 2, 1].map(u32::to_le_bytes).as_flattened()
    );
    heap.write(999_999, descriptor(None, 0)).unwrap();
    let (next, size) = rows();
    assert_eq!(size, 32);
    assert_eq!(&next[999_998 * 8..], &[0; 16]);
    assert_eq!(
        &first[999_998 * 8..],
        [0u32, 0, 3, 1].map(u32::to_le_bytes).as_flattened()
    );
    heap.write(127, descriptor(None, 0)).unwrap();
    let (single, size) = rows();
    assert_eq!(size, 24);
    assert_eq!(
        &single[128 * 8..129 * 8],
        [2u32, 1].map(u32::to_le_bytes).as_flattened()
    );

    // Materialization must not hide simultaneous UAV use of a source.
    heap.write(127, descriptor(Some(&b), 4)).unwrap();
    table.write_uav(0, Some((&b, 0..64))).unwrap();
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.close().unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    assert_eq!(device.submit(&mut gpu), Err(Error::UNSUPPORTED));
    assert_eq!(gpu.0, 0);
}

#[test]
fn indexed_buffer_gather_skips_four_gib_of_unreferenced_gaps() {
    use crate::{
        direct3d::d3d12::state::GroupStates,
        graphics::tiled::TILE_BYTES,
        shaders::dxbc::{BindingRange, RegisterLink},
        test_dxbc::{ArrayInput, compute_large_srv_array_status},
    };
    const SIZE: u32 = 256 << 20;
    let device = device(&Gpu::default());
    let heap = Heap::new(false, 129, None).unwrap();
    let buffers: Vec<_> = (0..17)
        .map(|_| {
            device
                .create_reserved_buffer(SIZE, ResourceState::COMMON, false)
                .unwrap()
        })
        .collect();
    for (i, buffer) in buffers.iter().enumerate() {
        // Deliberately reverse the intervals. Repeat and overlap both ends.
        for (j, first) in [SIZE / 4 - 2, 1, 0, SIZE / 4 - 2].into_iter().enumerate() {
            let view = Descriptor::buffer(
                Some(buffer),
                Some(Default::default()),
                first.into(),
                2,
                0,
                39,
                true,
            )
            .unwrap();
            heap.write((4 * i + j) as u32, Rc::new(view)).unwrap();
        }
    }
    for status in [false, true] {
        let shader = if status {
            compute_large_srv_array_status(ArrayInput::Raw, 129)
        } else {
            crate::test_dxbc::compute_large_srv_array(ArrayInput::Raw, 129)
        };
        let (code, regs) = RegisterLink::default()
            .shader(&shader, &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(145),
            })
            .unwrap();
        let table = device
            .compile_compute(&code, regs.binding_model())
            .unwrap()
            .create_table()
            .unwrap();
        heap.bind_array(&table, 0, regs.buffer_array(0).unwrap(), 129)
            .unwrap();
        let bindings = table.snapshot().unwrap();
        bindings
            .validate(
                &mut GroupStates::default(),
                ResourceState::NON_PIXEL_SHADER_RESOURCE,
            )
            .unwrap();
        let metadata = bindings.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap();
        let payload = bindings.reads[1].as_ref().unwrap();
        let span = if status { 2 * TILE_BYTES } else { 20 };
        assert_eq!(payload.size, 17 * span);
        for i in 0..17 {
            let base = i * span / 4;
            let tail = base + span / 4 - 2;
            let offset = i as usize * 32;
            assert_eq!(
                &metadata[offset..offset + 32],
                [tail, 2, base + 1, 2, base, 2, tail, 2]
                    .map(u32::to_le_bytes)
                    .as_flattened()
            );
        }
        assert!(metadata[17 * 32..].iter().all(|&v| v == 0));
    }
}

#[test]
fn indexed_buffer_pages_reach_the_last_addressable_word_without_wrapping() {
    use crate::{
        direct3d::d3d12::state::GroupStates,
        shaders::dxbc::{BindingRange, RegisterLink},
        test_dxbc::{ArrayInput, compute_large_srv_array, compute_large_srv_array_status},
    };
    const SIZE: u32 = 256 << 20;
    let device = device(&Gpu::default());
    let heap = Heap::new(false, 129, None).unwrap();
    let buffers: Vec<_> = (0..64)
        .map(|_| {
            device
                .create_reserved_buffer(SIZE, ResourceState::COMMON, false)
                .unwrap()
        })
        .collect();
    let set = |slot: u32, first: u32, count: u32| {
        let view = Descriptor::buffer(
            Some(&buffers[slot.min(63) as usize]),
            Some(Default::default()),
            first.into(),
            count,
            0,
            39,
            true,
        )
        .unwrap();
        heap.write(slot, Rc::new(view)).unwrap();
    };
    for i in 0..63 {
        set(i, 0, SIZE / 4);
    }
    set(128, SIZE / 4 - 2, 1);
    for shader in [
        compute_large_srv_array(ArrayInput::Raw, 129),
        compute_large_srv_array_status(ArrayInput::Raw, 129),
    ] {
        let (code, regs) = RegisterLink::default()
            .shader(&shader, &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(145),
            })
            .unwrap();
        let table = device
            .compile_compute(&code, regs.binding_model())
            .unwrap()
            .create_table()
            .unwrap();
        let bind = || heap.bind_array(&table, 0, regs.buffer_array(0).unwrap(), 129);
        set(63, 0, SIZE / 4 - 1);
        bind().unwrap();
        let bindings = table.snapshot().unwrap();
        bindings
            .validate(
                &mut GroupStates::default(),
                ResourceState::NON_PIXEL_SHADER_RESOURCE,
            )
            .unwrap();
        let payload = bindings.reads[1].as_ref().unwrap();
        assert_eq!(payload.size, 262_144 * 4);
        assert_eq!(payload.buffer.indexed_words(), Some(u32::MAX));
        assert!(payload.buffer.tiled_resource().is_some());
        let metadata = bindings.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap();
        assert_eq!(
            &metadata[128 * 8..],
            [u32::MAX - 1, 1].map(u32::to_le_bytes).as_flattened()
        );

        // One more word would wrap the exclusive end back to zero.
        set(63, 0, SIZE / 4);
        assert_eq!(bind(), Err(Error::UNSUPPORTED));
    }
}

#[test]
fn indexed_buffer_status_follows_reserved_pages_after_table_capture() {
    use crate::{
        direct3d::d3d12::state::GroupStates,
        graphics::tiled::{
            TILE_BYTES as PAGE, TileCoordinate, TilePool, TileRange, TileRangeKind, TileRegion,
        },
        shaders::dxbc::{BindingRange, RegisterLink},
    };
    let device = device(&Gpu::default());
    let shader = crate::test_dxbc::compute_large_srv_array_status(
        crate::test_dxbc::ArrayInput::Structured,
        129,
    );
    let (code, regs) = RegisterLink::default()
        .shader(&shader, &|_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(145),
        })
        .unwrap();
    let table = device
        .compile_compute(&code, regs.binding_model())
        .unwrap()
        .create_table()
        .unwrap();
    let heap = Heap::new(false, 129, None).unwrap();
    let make = || {
        device
            .create_reserved_buffer(PAGE * 2, ResourceState::COMMON, false)
            .unwrap()
    };
    let mapped = make();
    let missing = make();
    let dense = device
        .create_buffer(HeapType::Default, PAGE + 8, ResourceState::COMMON)
        .unwrap();
    for (slot, buffer, first) in [
        (0, &mapped, PAGE / 8 + 1),
        (1, &dense, PAGE / 8),
        (127, &dense, 0),
        (128, &missing, 0),
    ] {
        let view = Descriptor::buffer(
            Some(buffer),
            Some(ComponentMapping::default()),
            first.into(),
            1,
            8,
            0,
            false,
        )
        .unwrap();
        heap.write(slot, Rc::new(view)).unwrap();
    }
    heap.bind_array(&table, 0, regs.buffer_array(0).unwrap(), 129)
        .unwrap();
    let snapshot = table.snapshot().unwrap();
    let payload = snapshot.reads[1]
        .as_ref()
        .unwrap()
        .buffer
        .tiled_resource()
        .unwrap();
    let source = mapped.memory().tiled_resource().unwrap();
    // The mapping is established after ExecuteCommandLists captured the
    // descriptor rows, as it would be behind a queue wait.
    let tile = source
        .layout()
        .region(
            TileCoordinate {
                x: 1,
                ..Default::default()
            },
            TileRegion {
                tiles: 1,
                box_size: None,
            },
            true,
        )
        .unwrap();
    let pool = TilePool::new(PAGE.into()).unwrap();
    source
        .update(
            Some(&pool),
            vec![tile],
            &[TileRange {
                count: 1,
                kind: TileRangeKind::Sequential { first_tile: 0 },
            }],
            None,
        )
        .unwrap();
    snapshot
        .validate(
            &mut GroupStates::default(),
            ResourceState::NON_PIXEL_SHADER_RESOURCE,
        )
        .unwrap();
    let rows = snapshot.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    let first = |slot: usize| u32::from_le_bytes(rows[slot * 8..][..4].try_into().unwrap()) * 8;
    assert_eq!(
        [first(0), first(1), first(127), first(128)],
        [2 * PAGE + 8, PAGE, 0, 3 * PAGE]
    );
    let page = |i| payload.accesses(i).into_iter().next().unwrap().memory;
    assert!(page(0).is_some());
    assert!(page(1).is_some());
    assert_eq!(
        page(2).unwrap().id(),
        source
            .accesses(1)
            .into_iter()
            .next()
            .unwrap()
            .memory
            .unwrap()
            .id()
    );
    assert!(page(3).is_none());
    let mut gpu = Gpu::default();
    snapshot.gather_arrays(&mut gpu).unwrap();
    assert_eq!(gpu.0, 1, "both dense pages use one physical batch");
}

#[test]
fn descriptor_heap_residency_is_checked_after_the_queue_wait() {
    let mut gpu = Gpu::default();
    let device = device(&gpu);
    let charge = Rc::new(device.dxgi_device().adapter().charge(1, 32).unwrap());
    let heap = Heap::new(false, 1, Some(charge.clone())).unwrap();
    let data = device
        .create_buffer(HeapType::Default, 16, ResourceState::COMMON)
        .unwrap();
    let view = Descriptor::buffer(Some(&data), None, 0, 4, 4, 0, false).unwrap();
    heap.write(0, Rc::new(view)).unwrap();
    let table = device
        .create_compute_pipeline(&crate::test_dxbc::compute_fill_shader())
        .unwrap()
        .create_table()
        .unwrap();
    table.link(Link {
        table: Bound::new(heap, 0, std::iter::empty()).unwrap(),
        offset: 0,
        file: File::Uav,
        slot: 0,
        projection: None,
        array: None,
    });
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.close().unwrap();
    let gate = device.create_fence(0, 0).unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let set_resident = |acquire| {
        let mut batch = ResidencyBatch::default();
        batch.add(&charge).unwrap();
        batch.apply(acquire).unwrap();
    };
    set_resident(false);
    for (value, expected) in [(1, Ok(())), (2, Err(Error::INVALID_CALL))] {
        queue.wait(&gate, value).unwrap();
        queue.execute_command_lists(&[&list]).unwrap();
        device.submit(&mut gpu).unwrap();
        set_resident(value == 1);
        gate.signal(value).unwrap();
        assert_eq!(device.submit(&mut gpu), expected);
        assert_eq!(gpu.0, 1);
    }
}

#[test]
fn null_textures_check_dimension_and_component_at_bind_time() {
    use TextureDimension::{D2, D2Array, D2Ms};
    let device = device(&Gpu::default());
    for (write, shader, slot, format, incompatible) in [
        (
            false,
            crate::test_dxbc::compute_texture_shader(false),
            4,
            28,
            42,
        ),
        (
            true,
            crate::test_dxbc::compute_store_texture_value(0x4444, [1; 4]),
            0,
            42,
            28,
        ),
    ] {
        let table = device
            .create_compute_pipeline(&shader)
            .unwrap()
            .create_table()
            .unwrap();
        for (dim, fmt, expected) in [
            (D2, format, true),
            (D2Array, format, false),
            (D2, incompatible, false),
        ] {
            let view = Descriptor::null_texture(write, dim, fmt).unwrap();
            assert_eq!(view.bind(&table, slot).is_ok(), expected);
        }
    }
    assert!(Descriptor::null_texture(true, D2Ms, 42).is_err());
    assert!(Descriptor::null_texture(false, D2, 0).is_err());
}

#[test]
fn static_descriptor_ranges_exclude_writes_only_while_recorded() {
    let heap = Heap::new(false, 8, None).unwrap();
    let mut region = Region {
        file: File::Cbv,
        visibility: 0,
        index: 0,
        space: 0,
        first: 0,
        count: 3,
        offset: 1,
        flags: 0,
    };
    let view = Rc::new(Descriptor::constant(None).unwrap());
    let pin = Bound::new(heap.clone(), 2, std::iter::once(&region)).unwrap();
    assert!(heap.write(2, view.clone()).is_ok());
    assert!(heap.write(3, view.clone()).is_err());
    assert!(heap.writable(5..7).is_err());
    assert!(heap.writable(6..8).is_ok());
    let mut sources = std::iter::repeat_n((heap.as_ref(), 2), 2);
    assert_eq!(
        heap.copy_range(2..4, &mut sources),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(sources.len(), 2);
    heap.copy_range(6..8, &mut sources).unwrap();
    assert_eq!(sources.len(), 0);
    assert!(Rc::ptr_eq(&heap.read(6).unwrap(), &view));
    assert!(Rc::ptr_eq(&heap.read(7).unwrap(), &view));
    assert_eq!(heap.extent(File::Cbv), 8);
    let second = Bound::new(heap.clone(), 0, std::iter::once(&region)).unwrap();
    let third = Bound::new(heap.clone(), 4, std::iter::once(&region)).unwrap();
    drop(pin);
    assert!(heap.writable(6..8).is_err());
    drop(third);
    assert!(heap.writable(6..8).is_ok());
    assert!(heap.writable(1..2).is_err());
    drop(second);
    assert!(heap.locks.borrow().is_empty());
    region.flags = 1;
    let _pin = Bound::new(heap.clone(), 2, std::iter::once(&region)).unwrap();
    assert!(heap.write(3, view).is_ok());
    assert!(Bound::new(heap, 5, std::iter::once(&region)).is_err());
}

fn texture_output() -> crate::direct3d::d3d12::OutputState {
    use crate::{
        direct3d::d3d12::OutputState,
        graphics::modern::{LineRasterization, Sampling},
    };
    OutputState {
        strip_cut: None,
        formats: vec![PixelFormat::Abgr8888],
        depth: None,
        sampling: Sampling::SINGLE,
        raster: Default::default(),
        outputs: Default::default(),
        alpha_to_coverage: false,
        bias_slope: 0.,
        bias_clamp: 0.,
        depth_clip: true,
        front_ccw: false,
        lines: LineRasterization::Aliased,
    }
}

#[test]
fn indexed_texture_shapes_preserve_sample_indices_faces_and_view_types() {
    use crate::graphics::modern::TextureAspect::{Color, Stencil};
    use crate::{
        direct3d::d3d12::{ShaderSet, texture::layout::Layout},
        graphics::{modern::InputTopology, programmable::Assembly},
        shaders::dxbc::{
            BindingModel::Linked, BindingRange, RegisterLink, enable_extended_sampler_source,
        },
    };
    use TextureDimension::*;
    let device = device(&Gpu::default());
    for (shape, input, array, samples, faces, aspect) in [
        (2, D1, D1Array, 1, 1, Color),
        (3, D2, D2Array, 1, 1, Color),
        (3, D2, D2Array, 1, 1, Stencil),
        (4, D2Ms, D2MsArray, 4, 1, Color),
        (5, D3, D3, 1, 3, Color),
        (6, Cube, CubeArray, 1, 6, Color),
        (7, D1Array, D1Array, 1, 2, Color),
        (8, D2Array, D2Array, 1, 2, Color),
        (9, D2MsArray, D2MsArray, 4, 2, Color),
        (10, CubeArray, CubeArray, 1, 12, Color),
    ] {
        let extra = if input == D2Array { 96 * 100 } else { 0 };
        let heap = Heap::new(false, 129 + extra, None).unwrap();
        let (vs, ps) = crate::test_dxbc::graphics_indexed_textures(shape);
        let ps = if aspect == Stencil {
            crate::test_dxbc::indexed_stencil_pixel_shader()
        } else {
            ps
        };
        let lookup = |_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(u32::MAX),
        };
        let mut link = RegisterLink::layered();
        let (vs, vs_regs) = link.shader(&vs, &lookup).unwrap();
        let (ps, regs) = link.shader(&ps, &lookup).unwrap();
        assert_eq!(regs.texture_array(1), Some((0, u32::MAX, input)));
        let pipeline = device
            .linked_graphics_pipeline(
                ShaderSet {
                    vertex: &vs,
                    pixel: &ps,
                    ..Default::default()
                },
                InputTopology::Regular(Assembly::Triangles),
                &[],
                Rc::new(texture_output()),
                [
                    vs_regs.binding_model(),
                    regs.binding_model(),
                    Linked,
                    Linked,
                    Linked,
                ],
            )
            .unwrap();
        let source = enable_extended_sampler_source(pipeline.pipeline.source().into());
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let graphics = pipeline.create_table().unwrap();
        let table = graphics.pixel();
        table.link(Link {
            table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
            file: File::Srv,
            offset: 0,
            slot: 0,
            projection: Some(Projection::Layers {
                count: u32::MAX,
                dimension: input,
            }),
            array: None,
        });
        if input == D3 {
            check_indexed_volumes(&device, &heap, table);
            continue;
        }
        let (formats, flags, null) = if aspect == Stencil {
            ([44, 19], 2, 42)
        } else {
            ([28; 2], 1, 28)
        };
        let images = formats.map(|format| {
            device
                .create_texture_layout(
                    Layout {
                        dimension: if matches!(input, D1 | D1Array) { 2 } else { 3 },
                        width: 1,
                        height: 1,
                        layers: faces,
                        mips: 1,
                        format,
                    },
                    samples,
                    flags,
                    ResourceState::COMMON,
                )
                .unwrap()
        });
        let first = if input == array { faces / 2 } else { faces };
        for ((slot, count), image) in [(0, first), (128, faces)].into_iter().zip(&images) {
            let range = SampleRange {
                dimension: input,
                aspect,
                layers: count,
                ..image.full_range()
            };
            heap.write(
                slot,
                Rc::new(Descriptor::texture_view(image, false, range).unwrap()),
            )
            .unwrap();
        }
        heap.write(
            1,
            Rc::new(Descriptor::null_texture(false, input, null).unwrap()),
        )
        .unwrap();
        let snapshot = table.snapshot().unwrap();
        let view = snapshot.textures[1].as_ref().unwrap();
        assert_eq!(view.aspect, aspect);
        assert_eq!(view.dimension, array);
        assert_eq!(view.depth_or_array_layers, first + faces);
        if input == array {
            let rows = snapshot.reads[0]
                .as_ref()
                .unwrap()
                .buffer
                .cpu_contents()
                .unwrap();
            assert_eq!(
                &rows[0..16],
                [1u32, 1, 0, 0].map(u32::to_le_bytes).as_flattened()
            );
            assert_eq!(
                &rows[128 * 8..],
                [2u32, 2].map(u32::to_le_bytes).as_flattened()
            );
        }
        for (i, plane) in view.levels.iter().enumerate() {
            let (image, layer) = if (i as u32) < first {
                (&images[0], i as u32)
            } else {
                (&images[1], i as u32 - first)
            };
            assert_eq!(plane.sample_count(), samples);
            assert_eq!(
                plane.id(),
                image.subresource(layer).unwrap().color.image.id()
            );
        }
        if input == D2Array {
            check_overlapping_array_views(&device, &heap, table);
        }
    }
}

fn check_overlapping_array_views(device: &Device, heap: &Heap, table: &ShaderTable) {
    use crate::direct3d::d3d12::texture::layout::Layout;
    let image = device
        .create_texture_layout(
            Layout {
                dimension: 3,
                width: 1,
                height: 1,
                layers: 256,
                mips: 1,
                format: 28,
            },
            1,
            0,
            ResourceState::COMMON,
        )
        .unwrap();
    // 1,060,800 logical layers cover only 255 images. The untouched
    // last slice must stay outside the captured set of resources.
    let last = 129 + 96 * 100 - 1;
    for i in 129..=last {
        let mut range = image.full_range();
        range.layer = 95 - (i - 129) / 100;
        range.layers = 61 + (i - 129) % 100;
        if i == last {
            range.min_lod = 0.5;
            range.components = ComponentMapping::new(0x1681).unwrap();
        }
        heap.write(
            i,
            Rc::new(Descriptor::texture_view(&image, false, range).unwrap()),
        )
        .unwrap();
    }
    let snapshot = table.snapshot().unwrap();
    let view = snapshot.textures[1].as_ref().unwrap();
    assert_eq!(view.depth_or_array_layers, 3 + 255);
    assert_eq!(view.levels[3].id(), image.color.image.id());
    assert_eq!(
        view.levels[257].id(),
        image.subresource(254).unwrap().color.image.id()
    );
    let rows = snapshot.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(&rows[12..24], &[0; 12]);
    assert_eq!(
        &rows[129 * 12..130 * 12],
        [99u32, 61, 0].map(u32::to_le_bytes).as_flattened()
    );
    let at = last as usize * 12;
    heap.write(
        last,
        Rc::new(Descriptor::null_texture(false, TextureDimension::D2Array, 28).unwrap()),
    )
    .unwrap();
    let newer = table.snapshot().unwrap();
    assert_eq!(newer.textures[1].as_ref().unwrap().resource_min_lod, 0.);
    assert_eq!(
        &rows[at..],
        [4u32, 160 | (9 << 20), 0.5f32.to_bits()]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
}

fn check_indexed_volumes(device: &Device, heap: &Heap, table: &ShaderTable) {
    use crate::direct3d::d3d12::texture::layout::Layout;
    use TextureDimension::D3;
    heap.write(1, Rc::new(Descriptor::null_texture(false, D3, 28).unwrap()))
        .unwrap();
    let empty = table.snapshot().unwrap();
    assert!(empty.textures.iter().all(Option::is_none));
    assert!(
        empty.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap()
            .iter()
            .all(|&b| b == 0)
    );
    let images = [(2, 28), (3, 24)].map(|(layers, format)| {
        device
            .create_texture_layout(
                Layout {
                    dimension: 4,
                    width: 1,
                    height: 1,
                    layers,
                    mips: 2,
                    format,
                },
                1,
                0,
                ResourceState::COMMON,
            )
            .unwrap()
    });
    for (slot, image) in [(0, &images[0]), (9, &images[0]), (128, &images[1])] {
        heap.write(
            slot,
            Rc::new(Descriptor::texture_view(image, false, image.full_range()).unwrap()),
        )
        .unwrap();
    }
    let snapshot = table.snapshot().unwrap();
    let view = snapshot.textures[1].as_ref().unwrap();
    assert_eq!(view.dimension, D3);
    assert_eq!(view.depth_or_array_layers, 5);
    assert_eq!(view.layer_mips.as_deref(), Some(&[0, 2, 0, 0, 2][..]));
    let expected: Vec<_> = images
        .iter()
        .flat_map(|texture| texture.planes().iter())
        .map(|p| p.image.id())
        .collect();
    assert_eq!(
        view.levels.iter().map(|p| p.id()).collect::<Vec<_>>(),
        expected
    );
    let bytes = snapshot.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    for (slot, base) in [(0, 1u32), (1, 0), (9, 1), (128, 2)] {
        assert_eq!(bytes[slot * 4..slot * 4 + 4], base.to_le_bytes());
    }

    assert_eq!(bytes.len(), 129 * 4);

    // A previously shared volume now starts at mip 1. Its local depth is
    // one, and a nonzero relative LOD clamp requires a second word.
    let range = SampleRange {
        mip: 1,
        levels: u32::MAX,
        layers: u32::MAX,
        min_lod: 1.5,
        ..images[0].full_range()
    };
    heap.write(
        9,
        Rc::new(Descriptor::texture_view(&images[0], false, range).unwrap()),
    )
    .unwrap();
    let updated = table.snapshot().unwrap();
    let selected = updated.textures[1].as_ref().unwrap();
    assert_eq!(
        selected.layer_mips.as_deref(),
        Some(&[0, 2, 1, 0, 0, 2][..])
    );
    assert_eq!(
        selected.levels[3].id(),
        images[0].slice(1, 0).unwrap().color.image.id()
    );
    let rows = updated.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(rows.len(), 129 * 8);
    assert_eq!(
        &rows[9 * 8..10 * 8],
        [2u32, 0.5f32.to_bits()]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    assert_eq!(
        &rows[128 * 8..],
        [3u32, 0].map(u32::to_le_bytes).as_flattened()
    );

    // The depth of each individual chain, not the combined slice count,
    // must fit the renderer's indexed volume headers.
    for layers in [64, 65] {
        let volume = device
            .create_texture_layout(
                Layout {
                    dimension: 4,
                    width: 1,
                    height: 1,
                    layers,
                    mips: 1,
                    format: 28,
                },
                1,
                0,
                ResourceState::COMMON,
            )
            .unwrap();
        heap.write(
            128,
            Rc::new(Descriptor::texture_view(&volume, false, volume.full_range()).unwrap()),
        )
        .unwrap();
        if layers == 64 {
            assert_eq!(
                table.snapshot().unwrap().textures[1]
                    .as_ref()
                    .unwrap()
                    .depth_or_array_layers,
                67
            );
        } else {
            assert!(matches!(table.snapshot(), Err(Error::UNSUPPORTED)));
        }
    }
}

#[test]
fn indexed_defaults_precede_descriptor_component_mapping() {
    use super::super::{Pipeline, Program};
    use PixelFormat::*;
    let device = device(&Gpu::default());
    let pipeline = Pipeline::new(
        &device,
        sampled_root(1_000_000, 2048),
        include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil"),
    )
    .unwrap();
    let Program::Compute(compute) = &pipeline.program else {
        panic!()
    };
    let table = compute.create_table().unwrap();
    use crate::graphics::CompressedFormat::*;
    let r = [5, 0, 4, 4];
    let rg = [5, 0, 4, 1];
    let rgba = [3, 0, 2, 1];
    use crate::graphics::TypedFormat as F;
    let formats = [
        (R8Unorm, r),
        (Typed(F::Rg16Unorm), rg),
        (Rg8Unorm, rg),
        (Xrgb8888Srgb, [5, 0, 2, 1]),
        (A8Unorm, [3, 4, 4, 4]),
        (Abgr8888, rgba),
        (Compressed(Bc1UnormSrgb), rgba),
        (Compressed(Bc2Unorm), rgba),
        (Compressed(Bc3Unorm), rgba),
        (Compressed(Bc4Unorm), r),
        (Compressed(Bc5Unorm), rg),
        (Compressed(Bc7UnormSrgb), rgba),
    ];
    let signed = [
        (Compressed(Bc4Snorm), r),
        (Typed(F::Rgba16Snorm), rgba),
        (Compressed(Bc5Snorm), rg),
        (Typed(F::R8Snorm), r),
    ];
    let half = [
        (Typed(F::R16Float), r),
        (Typed(F::Rg16Float), rg),
        (Typed(F::Rgba16Float), rgba),
    ];
    let float = [
        (Typed(F::R32Float), r),
        (Typed(F::Rg32Float), rg),
        (Typed(F::Rgb32Float), [5, 0, 2, 1]),
        (Typed(F::Rgba32Float), rgba),
    ];
    for formats in [&formats[..], &signed, &half, &float] {
        let count = formats.len() as u32;
        let heap = Heap::new(false, count, None).unwrap();
        let images: Vec<_> = formats
            .iter()
            .map(|&(format, _)| {
                device
                    .create_texture_2d([1, 1], format, 1, 0, ResourceState::COMMON)
                    .unwrap()
            })
            .collect();
        for (slot, image) in images.iter().enumerate() {
            let mut range = image.full_range();
            // A, R, B, G includes every component in noncanonical order.
            range.components = ComponentMapping::new(0x1283).unwrap();
            heap.write(
                slot as u32,
                Rc::new(Descriptor::texture_view(image, false, range).unwrap()),
            )
            .unwrap();
        }
        heap.bind_texture_array(&table, 0, 0, count, TextureDimension::D2)
            .unwrap();
        let bound = ShaderTable::snapshot(&table).unwrap();
        let data = bound.reads[0]
            .as_ref()
            .unwrap()
            .buffer
            .cpu_contents()
            .unwrap();
        assert_eq!(data.len(), formats.len() * 4);
        for (word, &(_, routes)) in data.chunks_exact(4).zip(formats) {
            let mapping = (u32::from_le_bytes(word.try_into().unwrap()) >> 20) ^ 0x1688;
            assert_eq!([0, 3, 6, 9].map(|shift| (mapping >> shift) & 7), routes);
        }
    }
}

#[test]
fn indexed_texture_snapshots_share_repeated_layers_and_keep_nulls_zero() {
    use crate::shaders::dxbc::{BindingRange, RegisterLink};
    let device = device(&Gpu::default());
    let (code, registers) = RegisterLink::default()
        .shader(
            include_bytes!("../../../../../tests/support/dxil/large_textures.cs.dxil"),
            &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(145),
            },
        )
        .unwrap();
    let pipeline = device
        .compile_compute(&code, registers.binding_model())
        .unwrap();
    let bind = |heap: &Rc<Heap>, base, count| {
        let table = pipeline.create_table().unwrap();
        table.link(Link {
            table: Bound::new(heap.clone(), base, std::iter::empty()).unwrap(),
            offset: 0,
            file: File::Srv,
            slot: 0,
            projection: Some(Projection::Layers {
                count,
                dimension: TextureDimension::D2,
            }),
            array: None,
        });
        table
    };
    let heap = Heap::new(false, 129, None).unwrap();
    let table = bind(&heap, 0, 129);
    heap.write(
        128,
        Rc::new(Descriptor::null_texture(false, TextureDimension::D2, 28).unwrap()),
    )
    .unwrap();
    let empty = ShaderTable::snapshot(&table).unwrap();
    assert!(empty.textures.get(1).is_none_or(Option::is_none));
    let create = |width| {
        device
            .create_texture_2d(
                [width, 1],
                PixelFormat::Abgr8888,
                1,
                0,
                ResourceState::COMMON,
            )
            .unwrap()
    };
    let a = create(1);
    let b = create(1);
    let other = create(2);
    let write = |slot, tex: &Texture| {
        heap.write(slot, Rc::new(Descriptor::texture(tex, false).unwrap()))
            .unwrap()
    };
    write(0, &a);
    write(1, &b);
    // The same storage can be selected through different channel routes.
    let mut mapped = a.full_range();
    mapped.components = ComponentMapping::new(0x1681).unwrap();
    heap.write(
        128,
        Rc::new(Descriptor::texture_view(&a, false, mapped).unwrap()),
    )
    .unwrap();
    let selector = (9u32 << 20) | 1;
    let mut shared = SharedArrays::default();
    let captured = table.snapshot_with_arrays(&mut shared).unwrap();
    let view = captured.textures[1].as_ref().unwrap();
    let also = bind(&heap, 0, u32::MAX)
        .snapshot_with_arrays(&mut shared)
        .unwrap();
    assert_eq!(
        also.reads[0].as_ref().unwrap().buffer.id(),
        captured.reads[0].as_ref().unwrap().buffer.id()
    );
    assert!(Rc::ptr_eq(
        &view.levels,
        &also.textures[1].as_ref().unwrap().levels
    ));
    assert_eq!(view.depth_or_array_layers, 2);
    // The same live span aliases across finite and open declarations only.
    // Distinct starts, lengths and heaps must not alias.
    assert_eq!(shared.views.len(), 1);
    let second = Heap::new(false, 129, None).unwrap();
    second
        .write(128, Rc::new(Descriptor::texture(&b, false).unwrap()))
        .unwrap();
    for (heap, base, count) in [(&heap, 0, 128), (&heap, 1, 128), (&second, 0, 129)] {
        let rows = bind(heap, base, count)
            .snapshot_with_arrays(&mut shared)
            .unwrap();
        assert_eq!(rows.reads[0].as_ref().unwrap().size, count * 4);
    }
    assert_eq!(shared.views.len(), 4);
    let bytes = captured.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(
        &bytes[0..12],
        [1u32, 2, 0].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(&bytes[128 * 4..], selector.to_le_bytes());

    // Promoting a late clamp keeps prior selectors and holes intact, and
    // differently clamped SRVs still share the same physical texture.
    mapped.min_lod = 1.25;
    heap.write(
        128,
        Rc::new(Descriptor::texture_view(&a, false, mapped).unwrap()),
    )
    .unwrap();
    // Same heap, slot count, image, and selector. A volatile change still
    // invalidates the shared table, without modifying the accepted snapshot.
    let clamped = table.snapshot_with_arrays(&mut shared).unwrap();
    assert_ne!(
        clamped.reads[0].as_ref().unwrap().buffer.id(),
        captured.reads[0].as_ref().unwrap().buffer.id()
    );
    let view = clamped.textures[1].as_ref().unwrap();
    assert_eq!(view.depth_or_array_layers, 2);
    assert_eq!(view.resource_min_lod, 1.25);
    let rows = clamped.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(
        &rows[..24],
        [1u32, 0, 2, 0, 0, 0].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(
        &rows[128 * 8..],
        [selector, 1.25f32.to_bits()]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    write(128, &other);
    let mixed = ShaderTable::snapshot(&table).unwrap();
    let levels = &mixed.textures[1].as_ref().unwrap().levels;
    assert_eq!(
        levels.iter().map(|i| i.width()).collect::<Vec<_>>(),
        [1, 1, 2]
    );
    let beyond_atlas = create(65);
    write(128, &beyond_atlas);
    assert!(matches!(
        ShaderTable::snapshot(&table),
        Err(Error::UNSUPPORTED)
    ));
    write(128, &b);
    let later = ShaderTable::snapshot(&table).unwrap();
    let updated = later.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(&updated[128 * 4..], 2u32.to_le_bytes());
    assert_eq!(&bytes[128 * 4..], selector.to_le_bytes());

    // A captured selector fixes the view, not a copy of the source pixels.
    // The original resource is still the writer and owns the transition.
    let mut states = crate::direct3d::d3d12::state::GroupStates::new(QueueType::Direct);
    let read = ResourceState::NON_PIXEL_SHADER_RESOURCE;
    let copy_dest = ResourceState::COPY_DEST;
    states.access(&a.color.tracking, copy_dest).unwrap();
    assert_eq!(
        captured.validate(&mut states, read),
        Err(Error::INVALID_ARGUMENT)
    );
    states
        .transition(
            &a.color.tracking,
            copy_dest,
            read,
            crate::direct3d::d3d12::Transition::Full,
            0,
        )
        .unwrap();
    captured.validate(&mut states, read).unwrap();
    let plane = &captured.textures[1].as_ref().unwrap().levels[0];
    a.color.image.try_write(|p| p[0] = 99).unwrap();
    assert_eq!(plane.try_read(|p| p[0]), Ok(99));
    assert_eq!(plane.revision(), a.color.image.revision());

    // One typeless image can appear in both linear and sRGB views. The
    // interpretation belongs to the selector, while tracking stays shared.
    let rgba = device
        .create_texture_layout(
            crate::direct3d::d3d12::texture::layout::Layout {
                dimension: 3,
                width: 4,
                height: 1,
                layers: 1,
                mips: 3,
                format: 27,
            },
            1,
            0,
            ResourceState::COMMON,
        )
        .unwrap();
    let bgra = device
        .create_texture_2d([1, 1], PixelFormat::Argb8888, 1, 0, ResourceState::COMMON)
        .unwrap();
    let first = SampleRange {
        levels: 1,
        ..rgba.full_range()
    };
    heap.write(
        0,
        Rc::new(Descriptor::texture_view(&rgba, false, first).unwrap()),
    )
    .unwrap();
    write(1, &bgra);
    let srgb = SampleRange {
        format: PixelFormat::Abgr8888Srgb,
        ..first
    };
    heap.write(
        128,
        Rc::new(Descriptor::texture_view(&rgba, false, srgb).unwrap()),
    )
    .unwrap();
    let mixed = ShaderTable::snapshot(&table).unwrap();
    let planes = &mixed.textures[1].as_ref().unwrap().levels;
    assert_eq!(planes.len(), 3);
    assert_eq!(planes[0].id(), planes[2].id());
    assert_eq!(planes[0].format(), PixelFormat::Abgr8888);
    assert_eq!(planes[1].format(), PixelFormat::Argb8888);
    assert_eq!(planes[2].format(), PixelFormat::Abgr8888Srgb);
    let signed = SampleRange {
        format: PixelFormat::Typed(TypedFormat::Rgba8Snorm),
        ..srgb
    };
    heap.write(
        128,
        Rc::new(Descriptor::texture_view(&rgba, false, signed).unwrap()),
    )
    .unwrap();
    let mixed = ShaderTable::snapshot(&table).unwrap();
    let planes = &mixed.textures[1].as_ref().unwrap().levels;
    assert_eq!(planes[0].id(), planes[2].id());
    assert_eq!(planes[2].format(), signed.format);
    let unsigned = SampleRange {
        format: PixelFormat::Typed(TypedFormat::Rgba8Uint),
        ..srgb
    };
    heap.write(
        128,
        Rc::new(Descriptor::texture_view(&rgba, false, unsigned).unwrap()),
    )
    .unwrap();
    let filtered = ShaderTable::snapshot(&table).unwrap();
    assert_eq!(
        filtered.textures[1].as_ref().unwrap().depth_or_array_layers,
        2
    );
    let selectors = filtered.reads[0]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert_eq!(&selectors[128 * 4..], &[0; 4]);
    assert_eq!(
        table.write_sampled_view(1, Some((&rgba, unsigned))),
        Err(Error::UNSUPPORTED)
    );

    // Different lengths over one first mip have distinct selectors.
    // Retain just the visible planes in mip-major order.
    write(128, &rgba);
    let variable = ShaderTable::snapshot(&table).unwrap();
    let view = variable.textures[1].as_ref().unwrap();
    assert_eq!(view.depth_or_array_layers, 3);
    assert_eq!(view.layer_mips.as_deref(), Some(&[1, 1, 3][..]));
    assert_eq!(view.levels.len(), 5);
    for (mip, image) in view.levels[2..].iter().enumerate() {
        assert_eq!(
            image.id(),
            rgba.subresource(mip as u32).unwrap().color.image.id()
        );
    }
    let depths = [53, 44, 39].map(|format| {
        device
            .create_texture_layout(
                crate::direct3d::d3d12::texture::layout::Layout {
                    dimension: 3,
                    width: 1,
                    height: 1,
                    layers: 1,
                    mips: 1,
                    format,
                },
                1,
                2,
                ResourceState::COMMON,
            )
            .unwrap()
    });
    write(0, &depths[0]);
    assert!(matches!(table.snapshot(), Err(Error::UNSUPPORTED)));
    write(1, &depths[1]);
    write(128, &depths[2]);
    let snapshot = table.snapshot().unwrap();
    let view = snapshot.textures[1].as_ref().unwrap();
    assert_eq!(view.aspect, crate::graphics::modern::TextureAspect::Depth);
    assert!(view.levels.iter().map(|image| image.format()).eq([
        PixelFormat::Z16,
        PixelFormat::Z24S8,
        PixelFormat::Z32Float,
    ]));
    // R16_UNORM and R32_FLOAT expose the same scalar sampling interface
    // whether the storage is a color target or a depth attachment.
    for (slot, format) in [(0, TypedFormat::R16Unorm), (128, TypedFormat::R32Float)] {
        let color = device
            .create_texture_2d(
                [1, 1],
                PixelFormat::Typed(format),
                1,
                0,
                ResourceState::COMMON,
            )
            .unwrap();
        write(slot, &color);
        let snapshot = table.snapshot().unwrap();
        let view = snapshot.textures[1].as_ref().unwrap();
        assert_eq!(view.aspect, crate::graphics::modern::TextureAspect::Depth);
        assert_eq!(view.levels.len(), 3);
        assert_eq!(view.levels[1].format(), PixelFormat::Z24S8);
        write(slot, &depths[if slot == 0 { 0 } else { 2 }]);
    }
    write(0, &a);
    assert!(matches!(table.snapshot(), Err(Error::UNSUPPORTED)));
}

#[test]
fn folded_layers_keep_shader_dimensions_and_the_physical_sheet_limit() {
    use crate::graphics::{DeviceLimits, modern::folded_plane};
    use crate::shaders::dxbc::{BindingRange, RegisterLink};
    struct Folded;
    impl Renderer for Folded {
        fn sampled_atlas_extent(&self) -> u32 {
            128
        }
        fn supports_folded_atlas_planes(&self) -> bool {
            true
        }
        fn device_limits(&self) -> DeviceLimits {
            DeviceLimits {
                texture_2d: 16384,
                ..Default::default()
            }
        }
        fn modern_texture_support(
            &self,
            format: PixelFormat,
        ) -> crate::graphics::modern::TextureSupport {
            Gpu::default().modern_texture_support(format)
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    let device = device(&Folded);
    let (code, registers) = RegisterLink::layered()
        .shader(
            include_bytes!("../../../../../tests/support/dxil/large_textures.cs.dxil"),
            &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(u32::MAX),
            },
        )
        .unwrap();
    let table = device
        .compile_compute(&code, registers.binding_model())
        .unwrap()
        .create_table()
        .unwrap();
    let heap = Heap::new(false, 129, None).unwrap();
    table.link(Link {
        table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
        offset: 0,
        file: File::Srv,
        slot: 0,
        projection: Some(Projection::Layers {
            count: 129,
            dimension: TextureDimension::D2,
        }),
        array: None,
    });
    let make = |size| {
        device
            .create_texture_2d(size, PixelFormat::Abgr8888, 1, 0, ResourceState::COMMON)
            .unwrap()
    };
    let write = |slot, texture: &Texture| {
        heap.write(slot, Rc::new(Descriptor::texture(texture, false).unwrap()))
            .unwrap()
    };
    let small = make([1, 1]);
    let wide = make([16384, 1]);
    let tall = make([1, 16384]);
    write(0, &small);
    write(9, &wide);
    write(127, &wide);
    write(128, &tall);
    let captured = ShaderTable::snapshot(&table).unwrap();
    let view = captured.textures[1].as_ref().unwrap();
    assert_eq!(view.depth_or_array_layers, 3);
    assert_eq!(
        view.levels
            .iter()
            .map(|p| (p.width(), p.height()))
            .collect::<Vec<_>>(),
        [(1, 1), (16384, 1), (1, 16384)]
    );
    for limit in [128, 16384] {
        assert_eq!(folded_plane(16384, 1, limit), Some([128, 128]));
        assert_eq!(folded_plane(1, 16384, limit), Some([128, 128]));
        assert_eq!(folded_plane(73, 31, limit), None);
    }
    // Each plane can cross a sheet while the previous capture and its
    // aliases retain their original shape.
    let wider = make([16384, 2]);
    let taller = make([3, 16384]);
    write(127, &taller);
    write(128, &wider);
    let expanded = ShaderTable::snapshot(&table).unwrap();
    let spans = expanded.textures[1].as_ref().unwrap();
    assert_eq!(spans.depth_or_array_layers, 4);
    assert_eq!(spans.levels[1].id(), wide.color.image.id());
    assert_eq!(spans.levels[2].id(), taller.color.image.id());
    assert_eq!(spans.levels[3].id(), wider.color.image.id());
    // A single view larger than all 256 sheets cannot be realized.
    let too_large = make([16384, 257]);
    write(128, &too_large);
    assert!(matches!(
        ShaderTable::snapshot(&table),
        Err(Error::UNSUPPORTED)
    ));
    assert_eq!(view.levels[2].id(), tall.color.image.id());
    let shorter = make([16383, 1]);
    write(128, &shorter);
    assert!(ShaderTable::snapshot(&table).is_ok());
}

#[test]
fn oversized_layers_share_atlas_sheets_and_each_plane_must_fit() {
    use crate::shaders::dxbc::{BindingRange, RegisterLink};
    let device = device(&Gpu::default());
    let (code, registers) = RegisterLink::layered()
        .shader(
            include_bytes!("../../../../../tests/support/dxil/large_textures.cs.dxil"),
            &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(u32::MAX),
            },
        )
        .unwrap();
    let table = device
        .compile_compute(&code, registers.binding_model())
        .unwrap()
        .create_table()
        .unwrap();
    let count = device.limits().texture_array_layers + 1;
    let heap = Heap::new(false, count, None).unwrap();
    table.link(Link {
        table: Bound::new(heap.clone(), 0, std::iter::empty()).unwrap(),
        offset: 0,
        file: File::Srv,
        slot: 0,
        projection: Some(Projection::Layers {
            count,
            dimension: TextureDimension::D2,
        }),
        array: None,
    });
    let create = |(edge, format)| {
        device
            .create_texture_2d([edge; 2], format, 1, 0, ResourceState::COMMON)
            .unwrap()
    };
    // Exactly the native layer count may use over-atlas planes directly.
    // One additional distinct view forces atlas placement and must fail
    // before changing the accepted table. A duplicate needs no new layer.
    let native = count - 1;
    let too_wide = (65, PixelFormat::Abgr8888);
    let originals: Vec<_> = (0..native).map(|_| create(too_wide)).collect();
    for (slot, texture) in originals.iter().enumerate() {
        heap.write(
            slot as u32,
            Rc::new(Descriptor::texture(texture, false).unwrap()),
        )
        .unwrap();
    }
    let mut shared = SharedArrays::default();
    let captured = table.snapshot_with_arrays(&mut shared).unwrap();
    let old = captured.textures[1].as_ref().unwrap();
    assert_eq!(old.depth_or_array_layers, native);
    let alias = Rc::new(Descriptor::texture(&originals[0], false).unwrap());
    heap.write(native, alias.clone()).unwrap();
    let same = table.snapshot_with_arrays(&mut shared).unwrap();
    assert_eq!(
        same.textures[1].as_ref().unwrap().depth_or_array_layers,
        native
    );
    let extra = create(too_wide);
    heap.write(native, Rc::new(Descriptor::texture(&extra, false).unwrap()))
        .unwrap();
    assert!(matches!(
        table.snapshot_with_arrays(&mut shared),
        Err(Error::UNSUPPORTED)
    ));
    assert_eq!(old.levels[0].id(), originals[0].color.image.id());
    heap.write(native, alias).unwrap();
    assert!(table.snapshot_with_arrays(&mut shared).is_ok());

    let small = (1, PixelFormat::Abgr8888);
    let large = (8, PixelFormat::Abgr8888);
    let edge = (64, PixelFormat::Argb8888);
    let block = (
        1,
        PixelFormat::Compressed(crate::graphics::CompressedFormat::Bc1Unorm),
    );
    for (common, other) in [
        (small, large),
        (large, small),
        (small, block),
        (small, edge),
        (block, small),
        (small, too_wide),
    ] {
        let images: Vec<_> = (0..count).map(|_| create(common)).collect();
        let write = |i, tex: &Texture| {
            heap.write(i, Rc::new(Descriptor::texture(tex, false).unwrap()))
                .unwrap();
        };
        for (i, image) in images.iter().enumerate() {
            write(i as u32, image);
        }
        // 257 BC1 blocks and 257 RGBA 8x8 planes both exceed one 64x64
        // sheet. An individual 65x65 plane still exceeds the atlas edge.
        let fits = other != too_wide;
        let other = create(other);
        for outlier in [None, Some(0), Some(count - 1)] {
            if let Some(i) = outlier {
                write(0, &images[0]);
                write(i, &other);
            }
            let snapshot = ShaderTable::snapshot(&table);
            if fits || outlier.is_none() {
                let rows = snapshot.unwrap();
                assert_eq!(
                    rows.textures[1].as_ref().unwrap().depth_or_array_layers,
                    count
                );
            } else {
                assert!(matches!(snapshot, Err(Error::UNSUPPORTED)));
            }
        }
    }
}

fn sampled_root(textures: u32, samplers: u32) -> Rc<super::super::Signature> {
    use super::super::Signature;
    #[rustfmt::skip]
    let words = [
        1u32, 3, 24, 0, 0, 0, 0, 0, 60, 4, 0, 68, 0, 0, 76, 1, 84, 0, 0, 1, 104,
        0, textures, 17, 5, 0, 3, samplers, 3, 6, 0,
    ];
    Rc::new(Signature::decode(words.map(u32::to_le_bytes).as_flattened()).unwrap())
}

#[test]
fn full_finite_texture_bank_still_allows_independent_sampler_growth() {
    use super::super::Pipeline;
    let device = device(&Gpu::default());
    let code = include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil");
    for samplers in [2048, u32::MAX] {
        let pipeline = Pipeline::new(&device, sampled_root(128, samplers), code).unwrap();
        let wide = if samplers == u32::MAX {
            assert_eq!(pipeline.inputs.len(), 128 + 16 + 1);
            pipeline.next_layout.as_deref().unwrap()
        } else {
            pipeline.as_ref()
        };
        assert!(
            wide.inputs
                .iter()
                .any(|r| matches!(r.projection, Some(Projection::Layers { count: 128, .. })))
        );
        assert!(wide.inputs.iter().any(|r| matches!(r.projection, Some(Projection::Samplers { count, .. }) if count == samplers)));
    }
    for samplers in [16, 17] {
        let compact = Pipeline::new(&device, sampled_root(128, samplers), code).unwrap();
        assert_eq!(compact.inputs.len(), 128 + samplers as usize + 1);
        assert!(compact.next_layout.is_none());
    }
}

#[test]
fn indexed_samplers_capture_compatible_live_slots_at_submission() {
    use super::super::{Pipeline, Program, State, sampler};
    let device = device(&Gpu::default());
    let root = sampled_root(1_000_000, 2048);
    let pipeline = Pipeline::new(
        &device,
        root.clone(),
        include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil"),
    )
    .unwrap();
    assert_eq!(pipeline.inputs.len(), 3);
    let input = pipeline
        .inputs
        .iter()
        .find(|input| root.regions[input.region].file == File::Sampler)
        .unwrap();
    let Some(Projection::Samplers { srv, count: 2048 }) = input.projection else {
        panic!()
    };
    let Program::Compute(compute) = &pipeline.program else {
        panic!()
    };
    let table = compute.create_table().unwrap();
    let heap = Heap::new(true, 2048, None).unwrap();
    let mut args = State::default();
    args.compute.signature(Some(root.clone()));
    args.set_heaps(QueueType::Direct, [None, Some(heap.clone())])
        .unwrap();
    assert!(args.table(false, 2, heap.clone(), true, 1).is_err());
    args.table(false, 2, heap.clone(), true, 0).unwrap();
    args.compute.apply(input, &root, &table).unwrap();

    let write = |slot, filter, red: f32| {
        let words = [
            filter,
            4,
            3,
            3,
            1.25f32.to_bits(),
            1,
            1,
            red.to_bits(),
            0,
            0,
            0,
            0,
            0,
        ];
        let state = sampler(words.map(u32::to_le_bytes).as_flattened(), false).unwrap();
        heap.write(slot, Rc::new(Descriptor::sampler(state)))
            .unwrap();
    };
    write(0, 0, 1.);
    write(6, 0x80, 1.); // Only comparison shaders consume this row.
    write(2047, 0, 0.75);
    let mut shared = SharedArrays::default();
    let first = table.snapshot_with_arrays(&mut shared).unwrap();
    let again = table.snapshot_with_arrays(&mut shared).unwrap();
    let metadata = |snapshot: &crate::direct3d::d3d12::descriptors::Bindings| {
        snapshot.reads[srv as usize].as_ref().unwrap().buffer.id()
    };
    assert_eq!(metadata(&first), metadata(&again));
    assert_eq!(shared.views.len(), 1);
    write(2047, 0, 0.25);
    let second = ShaderTable::snapshot(&table).unwrap();
    assert_ne!(metadata(&first), metadata(&second));
    for (snapshot, red) in [(first, 0.75f32), (second, 0.25)] {
        let metadata = snapshot.reads[srv as usize].as_ref().unwrap();
        assert_eq!(metadata.size, 36 * 2048);
        let bytes = metadata.buffer.cpu_contents().unwrap();
        assert_eq!(&bytes[16..20], &1f32.to_le_bytes());
        assert!(bytes[36..36 * 2047].iter().all(|b| *b == 0));
        let last = &bytes[36 * 2047..];
        assert_eq!(&last[16..20], &red.to_le_bytes());
        assert_eq!(&last[32..36], &1.25f32.to_le_bytes());
    }
    // A slot changing from ordinary to comparison is no longer part of
    // the next ordinary projection. Earlier snapshots retain the original.
    write(2047, 0x80, 1.);
    let next = ShaderTable::snapshot(&table).unwrap();
    let bytes = next.reads[srv as usize]
        .as_ref()
        .unwrap()
        .buffer
        .cpu_contents()
        .unwrap();
    assert!(bytes[36..].iter().all(|&b| b == 0));
}

#[test]
fn compact_sampler_tables_allow_unreferenced_holes_but_direct_writes_stay_strict() {
    use super::super::{Pipeline, Program, State, sampler};
    let device = device(&Gpu::default());
    let code = include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil");
    let heap = Heap::new(true, 16, None).unwrap();
    let state = |filter| {
        let words = [filter, 3, 3, 3, 0, 1, 1, 0, 0, 0, 0, 0, 0u32];
        sampler(words.map(u32::to_le_bytes).as_flattened(), false).unwrap()
    };
    let comparison = state(0x80);
    for (slot, binding) in [(0, state(0)), (6, comparison), (15, state(0))] {
        heap.write(slot, Rc::new(Descriptor::sampler(binding)))
            .unwrap();
    }
    for count in [16, u32::MAX] {
        let root = sampled_root(u32::MAX, count);
        let pipeline = Pipeline::new(&device, root.clone(), code).unwrap();
        let Program::Compute(compute) = &pipeline.program else {
            panic!()
        };
        let table = compute.create_table().unwrap();
        assert_eq!(
            table.write_sampler(6, Some(comparison)),
            Err(Error::INVALID_ARGUMENT)
        );
        let mut args = State::default();
        args.compute.signature(Some(root.clone()));
        args.set_heaps(QueueType::Direct, [None, Some(heap.clone())])
            .unwrap();
        args.table(false, 2, heap.clone(), true, 0).unwrap();
        for input in &pipeline.inputs {
            if root.regions[input.region].file == File::Sampler {
                args.compute.apply(input, &root, &table).unwrap();
            }
        }
        let snapshot = ShaderTable::snapshot(&table).unwrap();
        assert_eq!(snapshot.samplers.len(), 16);
        for (slot, entry) in snapshot.samplers.iter().enumerate() {
            assert_eq!(entry.is_some(), matches!(slot, 0 | 15));
        }
    }
}

#[test]
fn open_textures_reselect_after_volatile_growth_and_shrink() {
    use super::super::{Kind, Pipeline, Signature, State};
    use crate::{
        direct3d::d3d12::ShaderSet,
        graphics::{modern::InputTopology, programmable::Assembly},
    };
    let device = device(&Gpu::default());
    #[rustfmt::skip]
    let words = [
        1u32, 2, 24, 0, 0, 0, 0, 0, 48, 4, 0, 56, 1, 64, 0, 0, 0, u32::MAX, 17, 5, 2,
    ];
    let root = Rc::new(Signature::decode(words.map(u32::to_le_bytes).as_flattened()).unwrap());
    let pso = Pipeline::new(
        &device,
        root.clone(),
        include_bytes!("../../../../../tests/support/dxil/large_textures.cs.dxil"),
    )
    .unwrap();
    let (vs, ps) = crate::test_dxbc::graphics_open_textures();
    let graphics = Pipeline::link_graphics(
        &device,
        root.clone(),
        ShaderSet {
            vertex: &vs,
            pixel: &ps,
            ..Default::default()
        },
        InputTopology::Regular(Assembly::Triangles),
        &[],
        texture_output(),
    )
    .unwrap();
    let super::super::Program::Graphics(wide) = &graphics.next_layout.as_ref().unwrap().program
    else {
        panic!()
    };
    let module = naga::front::wgsl::parse_str(wide.pipeline.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let heap = Heap::new(false, 132, None).unwrap();
    let output = device
        .create_buffer(HeapType::Default, 32, ResourceState::COMMON)
        .unwrap();
    let mut state = State::default();
    state.graphics.signature(Some(root.clone()));
    state.compute.signature(Some(root));
    state
        .set_heaps(QueueType::Direct, [Some(heap.clone()), None])
        .unwrap();
    state.table(true, 0, heap.clone(), false, 1).unwrap();
    state.table(false, 0, heap.clone(), false, 1).unwrap();
    state
        .compute
        .descriptor(&device, 1, Kind::Uav, output.gpu_virtual_address())
        .unwrap();
    let table = pso.compute_table(&state.compute).unwrap();
    let draw = graphics.graphics_table(&state.graphics).unwrap();
    drop(state);
    let make = |width| {
        device
            .create_texture_2d(
                [width, 1],
                PixelFormat::Abgr8888,
                1,
                0,
                ResourceState::COMMON,
            )
            .unwrap()
    };
    let first = make(1);
    let other = make(2);
    let a = Rc::new(Descriptor::texture(&first, false).unwrap());
    let b = Rc::new(Descriptor::texture(&other, false).unwrap());
    // Table base 1 plus range offset 2 leaves exactly 128 ordinary views.
    heap.write(3, a.clone()).unwrap();
    // An unrelated, expired buffer and a different texture shape are not
    // consumed by either the compact or the wider Texture2D layout.
    let buffer = device
        .create_buffer(HeapType::Default, 16, ResourceState::COMMON)
        .unwrap();
    let raw =
        Descriptor::buffer(Some(&buffer), Some(Default::default()), 0, 1, 0, 39, true).unwrap();
    heap.write(4, Rc::new(raw)).unwrap();
    drop(buffer);
    heap.write(
        5,
        Rc::new(Descriptor::null_texture(false, TextureDimension::Cube, 28).unwrap()),
    )
    .unwrap();
    heap.write(130, b.clone()).unwrap();
    assert!(!table.exceeds_projection());
    table.capture(&device, &mut Default::default()).unwrap();
    draw.capture(&device, &mut Default::default()).unwrap();
    heap.write(131, a.clone()).unwrap();
    assert!(table.exceeds_projection());
    // Growth moves a mixed-size table onto the shared virtual backing.
    let mut shared = SharedArrays::default();
    table.capture(&device, &mut shared).unwrap();
    let accepted = draw.capture(&device, &mut shared).unwrap();
    assert_eq!(shared.views.len(), 1);
    heap.write(131, Rc::new(Descriptor::constant(None).unwrap()))
        .unwrap();
    heap.write(130, b).unwrap();
    assert!(!table.exceeds_projection());
    table.capture(&device, &mut Default::default()).unwrap();
    let later = draw.capture(&device, &mut Default::default()).unwrap();
    // A queue wait can delay execution past the next heap mutation.
    use crate::direct3d::d3d12::draw::{Binding, Graphics};
    let binding = Binding::Table(draw);
    for (captured, slots) in [(accepted, 1), (later, 128)] {
        let mut state = Graphics::default();
        state.bind(&binding, &mut std::slice::from_ref(&captured).iter());
        assert_eq!(state.pipeline.unwrap().pipeline.textures().len(), slots);
    }
}

#[test]
fn compact_expansion_budget_does_not_reject_indexable_open_tables() {
    use super::super::Pipeline;
    let device = device(&Gpu::default());
    let root = sampled_root(u32::MAX, u32::MAX);
    let code = crate::test_dxbc::compute_dependent_samples();
    let pipeline = Pipeline::new(&device, root, &code).unwrap();
    assert!(
        pipeline
            .inputs
            .iter()
            .any(|input| matches!(input.projection, Some(Projection::Samplers { .. })))
    );
    assert!(
        pipeline
            .inputs
            .iter()
            .any(|input| matches!(input.projection, Some(Projection::Tail(127))))
    );
    assert!(
        pipeline
            .next_layout
            .as_ref()
            .unwrap()
            .inputs
            .iter()
            .any(|input| matches!(input.projection, Some(Projection::Layers { .. })))
    );
}

#[test]
fn independent_sampler_growth_preserves_unrelated_open_texture_views() {
    use super::super::{Kind, Pipeline, State, sampler};
    let device = device(&Gpu::default());
    let root = sampled_root(u32::MAX, u32::MAX);
    let pipeline = Pipeline::new(
        &device,
        root.clone(),
        include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil"),
    )
    .unwrap();
    let textures = Heap::new(false, 128, None).unwrap();
    let samplers = Heap::new(true, 2048, None).unwrap();
    let output = device
        .create_buffer(HeapType::Default, 32, ResourceState::COMMON)
        .unwrap();
    let mut state = State::default();
    state.compute.signature(Some(root));
    state
        .set_heaps(
            QueueType::Direct,
            [Some(textures.clone()), Some(samplers.clone())],
        )
        .unwrap();
    state.table(false, 0, textures.clone(), false, 0).unwrap();
    state
        .compute
        .descriptor(&device, 1, Kind::Uav, output.gpu_virtual_address())
        .unwrap();
    state.table(false, 2, samplers.clone(), true, 0).unwrap();
    let table = pipeline.compute_table(&state.compute).unwrap();
    let images = [1, 2].map(|width| {
        device
            .create_texture_2d(
                [width, 1],
                PixelFormat::Abgr8888,
                1,
                0,
                ResourceState::COMMON,
            )
            .unwrap()
    });
    for (slot, image) in images.iter().enumerate() {
        textures
            .write(
                slot as u32,
                Rc::new(Descriptor::texture(image, false).unwrap()),
            )
            .unwrap();
    }
    let words = [0u32, 3, 3, 3, 0, 1, 1, 0, 0, 0, 0, 0, 0];
    let state = sampler(words.map(u32::to_le_bytes).as_flattened(), false).unwrap();
    for slot in [15, 16, 2047] {
        samplers
            .write(slot, Rc::new(Descriptor::sampler(state)))
            .unwrap();
        assert_eq!(table.exceeds_projection(), slot >= 16);
        table.capture(&device, &mut Default::default()).unwrap();
    }

    // Force both arrays into their indexed layouts. The same recorded list
    // binds them twice, then executes again with different volatile contents.
    let image = Rc::new(Descriptor::texture(&images[0], false).unwrap());
    textures.write(1, image.clone()).unwrap();
    textures.write(127, image).unwrap();
    let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = device.create_command_list(0, &allocator).unwrap();
    for _ in 0..2 {
        list.set_compute_table(&table);
        list.dispatch([1; 3]);
        list.uav_barrier(Some(&output));
    }
    list.close().unwrap();
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let mut gpu = Gpu::default();
    queue.execute_command_lists(&[&list]).unwrap();
    device.submit(&mut gpu).unwrap();
    textures
        .write(
            127,
            Rc::new(Descriptor::null_texture(false, TextureDimension::D2, 28).unwrap()),
        )
        .unwrap();
    let mut changed = words;
    changed[1] = 4; // Use the new border color on U.
    changed[7] = 1f32.to_bits();
    let state = sampler(changed.map(u32::to_le_bytes).as_flattened(), false).unwrap();
    samplers
        .write(2047, Rc::new(Descriptor::sampler(state)))
        .unwrap();
    queue.execute_command_lists(&[&list]).unwrap();
    device.submit(&mut gpu).unwrap();
    assert_eq!(gpu.1.len(), 4);
    for (size, offset, expected) in [
        (128 * 4, 127 * 4, [1u32, 0]),
        (2048 * 36, 2047 * 36 + 16, [0, 1f32.to_bits()]),
    ] {
        let rows = |i: usize| gpu.1[i].iter().find(|b| b.size() == size).unwrap();
        assert_ne!(rows(0).id(), rows(2).id());
        for (i, value) in [0, 2].into_iter().zip(expected) {
            assert_eq!(rows(i).id(), rows(i + 1).id());
            let bytes = rows(i).cpu_contents().unwrap();
            assert_eq!(&bytes[offset..offset + 4], value.to_le_bytes());
        }
    }
}

#[test]
fn tier_two_registers_fit_a_single_pair_of_visible_heaps() {
    use super::super::{Pipeline, Signature};
    #[rustfmt::skip]
    let words = [
        1u32, 2, 24, 0, 0, 0,
        0, 0, 48, 0, 0, 56,
        3, 64, 1, 124,
        0, 999_922, 17, 5, 0,
        1, 64, 0, 0, 999_922,
        2, 14, 0, 0, 999_986,
        3, 2048, 3, 6, 0,
    ];
    let root = Rc::new(Signature::decode(words.map(u32::to_le_bytes).as_flattened()).unwrap());
    let pipeline = Pipeline::new(
        &device(&Gpu::default()),
        root.clone(),
        include_bytes!("../../../../../tests/support/dxil/tier_two.cs.dxil"),
    )
    .unwrap();
    let slots = |file| {
        pipeline
            .inputs
            .iter()
            .filter(|i| root.regions[i.region].file == file)
            .count()
    };
    assert_eq!(slots(File::Cbv), 14);
    assert_eq!(slots(File::Uav), 64);
    assert!(pipeline.inputs.iter().any(|i| matches!(
        i.projection,
        Some(Projection::Layers { count: 999_922, .. })
    )));
    assert!(
        pipeline
            .inputs
            .iter()
            .any(|i| matches!(i.projection, Some(Projection::Samplers { count: 2048, .. })))
    );
}

#[test]
fn overlapping_uavs_keep_their_individual_byte_bounds() {
    use crate::direct3d::d3d12::state::GroupStates;
    let device = device(&Gpu::default());
    let buffer = device
        .create_buffer(HeapType::Default, 32, ResourceState::UNORDERED_ACCESS)
        .unwrap();
    let table = device
        .create_compute_pipeline(include_bytes!(
            "../../../../../tests/support/dxil/alias_views.cs.dxil"
        ))
        .unwrap()
        .create_table()
        .unwrap();
    let ranges = [8..20, 4..16, 12..24, 28..32];
    for (slot, range) in ranges.iter().enumerate() {
        table
            .write_uav(slot as u32, Some((&buffer, range.clone())))
            .unwrap();
    }
    let bindings = table.snapshot().unwrap();
    bindings
        .validate(
            &mut GroupStates::default(),
            ResourceState::NON_PIXEL_SHADER_RESOURCE,
        )
        .unwrap();
    for (slot, range) in ranges.iter().enumerate() {
        let view = bindings.writes[slot].as_ref().unwrap();
        assert_eq!(view.buffer.id(), buffer.memory().id());
        assert_eq!(view.offset..view.offset + view.size, *range);
    }
}
