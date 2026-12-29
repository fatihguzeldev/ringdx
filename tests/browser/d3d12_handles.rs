// Dynamic DXIL handles use native registers b21, t17 and u13. The tables
// exposed by the typed API use the compact slots allocated during linkage.
async fn verify_dxil_handles(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let result = dispatch_dxil_handles(renderer, device).await.map_err(js)?;
    let expected = [43u32, 96, 0, 1f32.to_bits()];
    if &*result != bytemuck::cast_slice::<u32, u8>(&expected)
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!("DXIL indexed resources returned {result:?}")));
    }
    let cache = mapped_guest::Origin::open()?;
    let cold = verify_dxil_texture_shapes(renderer, &cache).await?;
    if cache.counts() != (1, 0) {
        return Err(js("DXIL cold PSO did not commit one origin record"));
    }
    let warm = verify_dxil_texture_shapes(renderer, &cache).await?;
    if cache.counts() != (1, 1) || cold != warm {
        return Err(js(format!(
            "DXIL warm PSO differed: {cold:?} vs {warm:?}, cache counts {:?}",
            cache.counts()
        )));
    }
    cache.cleanup()
}

async fn dispatch_dxil_handles(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    use ringdx::graphics::{
        AddressMode, BufferImageCopy, PixelFormat, Rect,
        modern::{Filter, SamplerDesc},
    };
    let buffers = device
        .create_compute_pipeline(include_bytes!("../support/dxil/indexed_buffers.cs.dxil"))?
        .create_table()?;
    let textures = device
        .create_compute_pipeline(include_bytes!("../support/dxil/indexed_textures.cs.dxil"))?
        .create_table()?;
    let constants = device.create_buffer(HeapType::Upload, 768, S::GENERIC_READ)?;
    let pixels = device.create_buffer(HeapType::Upload, 1024, S::GENERIC_READ)?;
    let result = device.create_buffer(HeapType::Readback, 16, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    let heap = device.create_buffer_heap(HeapType::Default, 131072)?;
    let placed = device.create_placed_buffer(&heap, 65536, 8, S::COPY_DEST)?;
    for slot in 0..2u32 {
        let start = slot * 256;
        constants.write(start, &(40 + slot * 40).to_le_bytes())?;
        buffers.write_cbv(slot, Some((&constants, start..start + 256)))?;
        let input = device.create_buffer(HeapType::Upload, 4, S::GENERIC_READ)?;
        input.write(0, &(3 + slot * 13).to_le_bytes())?;
        if slot == 0 {
            // The first input shares a heap with u13. Its bytes become
            // available only after the copy and occupy the second word.
            list.copy_buffer_region(&placed, 4, &input, 0, 4);
            list.transition_buffer(
                &placed,
                S::COPY_DEST,
                S::NON_PIXEL_SHADER_RESOURCE,
                Transition::Full,
            );
            buffers.write_srv(slot, Some((&placed, 4..8)))?;
        } else {
            buffers.write_srv(slot, Some((&input, 0..4)))?;
        }

        let offset = slot * 512;
        let red = if slot == 0 { 255 } else { 0 };
        pixels.write(offset, &[red, 0, 0, 255, 255 - red, 0, 0, 255])?;
        let image = device.create_texture_2d([2, 1], PixelFormat::Abgr8888, 1, 0, S::COPY_DEST)?;
        list.copy_buffer_texture(
            &pixels,
            &image,
            BufferImageCopy {
                offset,
                pitch: 256,
                region: Rect {
                    left: 0,
                    top: 0,
                    right: 2,
                    bottom: 1,
                },
                to_image: true,
            },
        );
        list.transition_texture(
            &image,
            S::COPY_DEST,
            S::NON_PIXEL_SHADER_RESOURCE,
            Transition::Full,
        );
        textures.write_texture_srv(slot, Some(&image))?;
        // The uniform texture selector picks image one. At x=1.25, wrap
        // samples the black texel and clamp samples the white texel.
        let sampler = SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Point,
            u: if slot == 0 {
                AddressMode::Wrap
            } else {
                AddressMode::Clamp
            },
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: 1.,
        };
        textures.write_sampler(slot, Some(sampler.into()))?;
    }
    constants.write(512, &1u32.to_le_bytes())?;
    textures.write_cbv(0, Some((&constants, 512..768)))?;
    for (table, base) in [(buffers, 0), (textures, 8)] {
        let outputs = [
            if base == 0 {
                device.create_placed_buffer(&heap, 0, 4, S::UNORDERED_ACCESS)?
            } else {
                device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?
            },
            device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?,
        ];
        for (slot, output) in outputs.iter().enumerate() {
            table.write_uav(slot as u32, Some((output, 0..4)))?;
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
            list.copy_buffer_region(&result, base + 4 * slot as u32, output, 0, 4);
        }
    }
    list.close()?;
    device
        .create_command_queue(QueueType::Direct, 0, 0)?
        .execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, 16).await
}

// The first five inputs contribute distinct bits. The last checks tap order.
// Only the chosen layer, slice or cube face is initialized from the upload.
async fn verify_dxil_texture_shapes(
    renderer: &mut Renderer,
    cache: &std::rc::Rc<mapped_guest::Origin>,
) -> Result<[f32; 2], JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    const SHADER: &[u8] = include_bytes!("../support/dxil/shapes.cs.dxil");
    let before = renderer.statistics().readbacks;
    let mut source = [0u8; 2824];
    for (row, value) in source.chunks_mut(512).zip([1f32, 2., 4., 16., 32.]) {
        row[..4].copy_from_slice(&value.to_le_bytes());
    }
    for (at, row) in [(2560, [1f32, 2.]), (2816, [3., 4.])] {
        source[at..at + 8].copy_from_slice(bytemuck::cast_slice(&row));
    }
    let mut h = mapped_guest::Guest::new(&source, 516);
    h.cache = Some(cache.clone());
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(54)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let dev = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "DXIL shapes ",
                    stringify!($obj),
                    " slot ",
                    stringify!($slot),
                    " line ",
                    line!()
                )))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(dev,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }

    // t0..t5, u0 in a single table, with a static point sampler.
    #[rustfmt::skip]
    let signature=[
        u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,180,1,36,
        u32::from_le_bytes(*b"RTS0"),136,1,1,24,1,84,0,
        0,0,36, 2,44, 0,6,0,0,0, 1,1,0,0,6,
        0,3,3,3,0,1,1,0,0,0,0,0,0,
    ];
    h.host.words(128, &signature);
    let root = create!(RootSignature12, 16, 0, 128, 180);
    let shader = h.map_shader(SHADER);
    h.host.memory[320..344].copy_from_slice(bytemuck::cast_slice(&[
        root,
        shader,
        SHADER.len() as u64,
    ]));
    p.begin_shader_cache_transaction(&h).map_err(js)?;
    let pipeline = create!(PipelineState12, 11, 320);
    p.commit_shader_cache_transaction(&h).map_err(js)?;
    let queue = create!(CommandQueue12, 8, 384);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12, 12, 0, 0, allocator, pipeline);
    h.host.words(384, &[0, 7, 1, 0]);
    let heap = create!(DescriptorHeap12, 14, 384);
    let step = call!(dev, 15, &[0]);
    call!(heap, 9, &[64]);
    let cpu = h.host.pointer(64).map_err(js)?;
    call!(heap, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    h.host.memory[408..416].copy_from_slice(&heap.to_le_bytes());
    call!(list, 28, &[1, 408]);
    call!(list, 29, &[root]);
    call!(list, 31, &[0, gpu]);
    h.host.words(416, &[2]);
    h.host
        .words(448, &[1, 0, 0, 0, 2824, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let upload = create!(Resource12, 27, 416, 0, 448, 0xac3, 0);
    call!(upload, 8, &[0, 32, 64]);
    call!(upload, 9, &[0, 0]);
    h.host.words(416, &[3]);
    h.host.words(464, &[516]);
    let readback = create!(Resource12, 27, 416, 0, 448, 0x400, 0);
    h.host.words(416, &[1]);
    h.host.memory[512..520].copy_from_slice(&upload.to_le_bytes());
    for (slot, (kind, layers, dim, slice, z)) in [
        (2, 1, 2, 0, 0),
        (2, 2, 3, 1, 0),
        (4, 2, 8, 0, 1),
        (3, 6, 9, 0, 0),
        (3, 12, 10, 6, 0),
        (3, 2, 5, 1, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let side = if slot == 5 { 2 } else { 1 };
        h.host.words(
            448,
            &[
                kind,
                0,
                0,
                0,
                side,
                0,
                side,
                0x10000 | layers,
                41,
                1,
                0,
                0,
                0,
                0,
            ],
        );
        let image = create!(Resource12, 27, 416, 0, 448, 0x400, 0);
        h.host
            .words(520, &[1, 0, slot as u32 * 512, 0, 41, side, side, 1, 256]);
        h.host.memory[560..568].copy_from_slice(&image.to_le_bytes());
        h.host.words(576, &[slice]);
        call!(list, 16, &[560, 0, 0, z, 512, 0]);
        h.host.memory[616..624].copy_from_slice(&image.to_le_bytes());
        h.host.words(624, &[u32::MAX, 0x400, 0x40]);
        call!(list, 26, &[1, 608]);
        h.host.words(656, &[41, dim, 0x1688, 0, 0, 1, 0, 2, 0, 0]);
        call!(dev, 18, &[image, 656, cpu + slot as u64 * step]);
    }
    h.host
        .words(448, &[3, 0, 0, 0, 1, 0, 1, 0x10002, 41, 1, 0, 0, 4, 0]);
    let out = create!(Resource12, 27, 416, 0, 448, 8, 0);
    h.host.words(656, &[41, 5, 0, 1, 1, 0, 0, 0, 0, 0]);
    call!(dev, 19, &[out, 0, 656, cpu + 6 * step]);
    call!(list, 14, &[1, 1, 1]);
    h.host.memory[616..624].copy_from_slice(&out.to_le_bytes());
    h.host.words(624, &[u32::MAX, 8, 0x800]);
    call!(list, 26, &[1, 608]);
    h.host.memory[512..520].copy_from_slice(&readback.to_le_bytes());
    h.host.memory[560..568].copy_from_slice(&out.to_le_bytes());
    h.host.words(540, &[1, 1]);
    for layer in 0..2 {
        h.host.words(528, &[layer * 512]);
        h.host.words(576, &[layer]);
        call!(list, 16, &[512, 0, 0, 0, 560, 0]);
    }
    call!(list, 9, &[]);
    h.host.memory[704..712].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 704]);
    call!(readback, 8, &[0, 0, 64]);
    let word = |offset| f32::from_le_bytes(h.bytes()[offset..offset + 4].try_into().unwrap());
    let result = [word(0), word(512)];
    call!(readback, 9, &[0, 0]);
    // Gather begins at the lower left and proceeds counterclockwise.
    let gather = 3. + 4. * 8. + 2. * 64. + 512.;
    if result != [0., 59. + gather + 4096. * 2.] || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!("DXIL texture inputs returned {result:?}")));
    }
    Ok(result)
}
