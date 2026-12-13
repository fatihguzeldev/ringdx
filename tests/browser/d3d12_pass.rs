// Clear green, then resolve a red MSAA rectangle into its center. Reuse
// the same descriptor slot before End to check the captured attachment.
async fn verify_render_pass(renderer: &mut Renderer) -> Result<(), JsValue> {
    for (split, batch) in [(false, false), (true, false), (false, true)] {
        render_pass_case(renderer, split, batch).await?;
    }
    Ok(())
}

async fn render_pass_case(
    renderer: &mut Renderer,
    split: bool,
    batch: bool,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::Process;
    let before = renderer.statistics().readbacks;
    let mut h = mapped_guest::Guest::new(&[], 1024);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(54)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let (queue, result, completion) = record_pass(renderer, &mut p, &mut h, split, batch).await?;
    p.invoke(
        &mut h,
        renderer,
        queue,
        10,
        &[if split { 2 } else { 1 }, 624],
    )
    .await
    .map_err(stage("execute render pass"))?;
    if let Some(fence) = completion {
        p.invoke(&mut h, renderer, fence, 9, &[PASS_COMPLETE, 0])
            .await
            .map_err(stage("wait for readback signal"))?;
        if p.invoke(&mut h, renderer, fence, 8, &[])
            .await
            .map_err(js)?
            != PASS_COMPLETE
        {
            return Err(js("D3D12 external signal lost high fence bits"));
        }
    }
    p.invoke(&mut h, renderer, result, 8, &[0, 0, 64])
        .await
        .map_err(stage("map render pass"))?;
    for y in 0..4 {
        for x in 0..4 {
            let center = (1..=2).contains(&x) && (1..=2).contains(&y);
            let copied = !split && y == 0 && (matches!(x, 0 | 3) || batch && x == 1);
            let expected = if batch && y == 1 && x == 3 {
                [0, 255, 255, 255]
            } else if batch && y == 2 && x == 0 {
                [255, 0, 255, 255]
            } else if batch && y == 3 && x == 0 {
                [0, 0, 255, 255]
            } else if copied || center != split || batch && y == 3 && x == 1 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            };
            check_sample_pixel(&h.bytes(), y * 256 + x * 4, expected)?;
        }
    }
    if batch && h.bytes()[16..20] != INTEGER_CLEAR.to_le_bytes() {
        return Err(js(format!(
            "R32_UINT clear and resolve mismatch {:?}",
            &h.bytes()[16..20]
        )));
    }
    p.invoke(&mut h, renderer, result, 9, &[0, 0])
        .await
        .map_err(js)?;
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("D3D12 render pass required extra readback"));
    }
    Ok(())
}

const PASS_COMPLETE: u64 = 0x1234_5678_9abc_def0;

async fn record_pass(
    renderer: &mut Renderer,
    p: &mut ringdx::direct3d11::abi::Process,
    h: &mut mapped_guest::Guest,
    split: bool,
    batch: bool,
) -> Result<(u64, u64, Option<u64>), JsValue> {
    use ringdx::direct3d11::abi::Interface;
    let device = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("render pass line ", line!())))?
        };
    }
    h.host.memory[80..96].copy_from_slice(&Interface::Device12_10.iid());
    call!(device, 0, &[80, 64]);
    let device = h.host.pointer(64).map_err(js)?;
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(device,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    h.host.words(96, &[u32::MAX; 4]);
    call!(device, 13, &[47, 96, 4]);
    call!(device, 13, &[27, 100, 12]);
    if h.host.memory[96..100] != 1u32.to_le_bytes() || h.host.memory[104..108] != [0; 4] {
        return Err(js("Expected RenderPassesValid with emulated Tier 0"));
    }
    let queue = create!(CommandQueue12, 8, 128);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = if batch {
        create!(GraphicsCommandList12_12, 12, 0, 0, allocator, 0)
    } else {
        create!(GraphicsCommandList12_11, 12, 0, 0, allocator, 0)
    };
    h.host.words(160, &[3]);
    h.host
        .words(192, &[1, 0, 0, 0, 1024, 0, 1, 0x10001, 0, 1, 0, 1]);
    let result = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    h.host.words(160, &[1]);
    h.host
        .words(192, &[3, 0, 0, 0, 4, 0, 4, 0x10001, 28, 1, 0, 0, 1]);
    let dest = create!(Resource12, 27, 160, 0, 192, if split { 4 } else { 0 }, 0);
    h.host.words(228, &[4]);
    // CreateCommittedResource3 accepts a layout. Legacy state 2 would
    // denote an index buffer instead of this multisample render target.
    let source = create!(Resource12, 76, 160, 0, 192, 2, 0, 0, 0, 0);
    h.host.words(256, &[2, 1, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 256);
    call!(rtvs, 9, &[64]);
    let rtv = h.host.pointer(64).map_err(js)?;
    call!(device, 20, &[dest, 0, rtv]);
    h.host.memory[320..328].copy_from_slice(&rtv.to_le_bytes());
    let one = 1f32.to_bits();
    h.host.words(328, &[2, 28, 0, one, 0, one, 1]);
    h.host.memory[624..632].copy_from_slice(&list.to_le_bytes());
    // Exercise slot 80 on the unsplit path, with a one-subresource range.
    // Rewriting the same payload must not alter recorded transitions.
    macro_rules! barrier {
        ($scope:expr) => {{
            h.host.words(680, &[1, 1, 704, 0]);
            h.host.words(704, &$scope);
            h.host.memory[728..736].copy_from_slice(&dest.to_le_bytes());
            h.host.words(736, &[0, 1, 0, 1, 0, 1, 0, 0]);
            call!(list, 80, &[1, 680]);
        }};
    }
    if !split {
        barrier!([0, 0x40, 1 << 31, 8, 0, 2]);
    }
    call!(list, 68, &[1, 320, 0, if split { 2 } else { 0 }]);
    if batch {
        h.host.words(800, &[0, one, one, one, 1, 0, 832, 0]);
        h.host.words(832, &[3, 1, 0, 16, 2, 4]);
        call!(list, 95, &[1, 800, 816, 824]);
        h.host.words(800, &[0; 14]);
    }
    call!(list, 69, &[]);
    let list = if split {
        call!(list, 9, &[]);
        let second = create!(GraphicsCommandList12_4, 12, 0, 0, allocator, 0);
        h.host.memory[632..640].copy_from_slice(&second.to_le_bytes());
        second
    } else {
        list
    };
    h.host.memory[456..464].copy_from_slice(&dest.to_le_bytes());
    if split {
        h.host.words(464, &[u32::MAX, 4, 0x1000]);
        call!(list, 26, &[1, 448]);
    } else {
        // Complete the render-target layout transition at SignalBarrier.
        // The matching wait names both old and new caches without redoing it.
        let fence = create!(Fence12, 36, 0, 8);
        h.host.words(704, &[0x40, 0, 8, 0x1000, 2, 10]);
        call!(list, 87, &[1, 680, fence, PASS_COMPLETE]);
        h.host
            .words(704, &[0, 0x400, 8, 0x1000, u32::MAX, u32::MAX]);
        h.host.memory[768..776].copy_from_slice(&fence.to_le_bytes());
        h.host.memory[776..784].copy_from_slice(&PASS_COMPLETE.to_le_bytes());
        call!(list, 86, &[1, 680, 1, 768, 776]);
        call!(fence, 2, &[]);
    }

    call!(device, 20, &[source, 0, rtv]);
    h.host.words(328, &[2, 28, one, 0, 0, one, 2]);
    h.host.memory[360..368].copy_from_slice(&source.to_le_bytes());
    h.host.memory[368..376].copy_from_slice(&dest.to_le_bytes());
    h.host.words(376, &[1, 0, 416, 0, 28, 3, 1]);
    h.host.words(416, &[0, 0, 1, 1, 0, 0, 2, 2]);
    call!(list, 68, &[1, 320, 0, if split { 4 } else { 0 }]);
    call!(device, 20, &[dest, 0, rtv]);
    call!(list, 69, &[]);
    h.host.words(416, &[0; 8]);

    h.host.words(520, &[1, 0, 0, 0, 28, 4, 4, 1, 256]);
    if split {
        let output = record_local_swap(renderer, p, h, device, list, dest).await?;
        h.host.words(464, &[u32::MAX, 8, 0x800]);
        call!(list, 26, &[1, 448]);
        h.host.memory[512..520].copy_from_slice(&result.to_le_bytes());
        h.host.memory[560..568].copy_from_slice(&output.to_le_bytes());
        call!(list, 16, &[512, 0, 0, 0, 560, 0]);
    } else {
        barrier!([0x400, 0x200, 0x1000, 0xc00, 10, 0]);
        if batch {
            h.host.memory[800..808].copy_from_slice(&dest.to_le_bytes());
            h.host.words(808, &[0, one, 0, one, one, 0, 840, 0]);
            h.host.words(840, &[0, 2, 0, 1, 3, 1]);
            call!(list, 96, &[1, 800]);
            barrier!([0x200, 0x200, 0x400, 0xc00, 0, 0]);
        }
        h.host.memory[560..568].copy_from_slice(&dest.to_le_bytes());
        h.host.words(768, &[1, 1, 0, 2, 2, 1]);
        call!(list, 16, &[560, 0, 0, 0, 560, 768]);
        barrier!([0x200, 0x200, 0xc00, 0x800, 0, 7]);
        record_buffer_self_copy(renderer, p, h, device, list, result, batch).await?;
    }
    if batch {
        integer_clear(renderer, p, h, device, list, result, rtv).await?;
    }
    let completion = if split {
        None
    } else {
        let fence = create!(Fence12, 36, 0, 24);
        h.host.words(680, &[0, 1, 704, 0]);
        h.host.words(704, &[0x200, 0, 0x400, 0x4000_0000]);
        call!(list, 87, &[1, 680, fence, PASS_COMPLETE]);
        Some(fence)
    };
    call!(list, 9, &[]);
    Ok((queue, result, completion))
}

// The texture copy put a center pixel in the top-left corner. Copy its bytes
// into the top-right corner of an intermediate buffer, all before Map.
async fn record_buffer_self_copy(
    renderer: &mut Renderer,
    p: &mut ringdx::direct3d11::abi::Process,
    h: &mut mapped_guest::Guest,
    device: u64,
    list: u64,
    result: u64,
    batch: bool,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::Interface;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("self copy line ", line!())))?
        };
    }
    h.host
        .words(192, &[1, 0, 0, 0, 1024, 0, 1, 0x10001, 0, 1, 0, 1, 0]);
    h.host.memory[80..96].copy_from_slice(&Interface::Resource12.iid());
    call!(device, 27, &[160, 0, 192, 0, 0, 80, 64]);
    let buffer = h.host.pointer(64).map_err(js)?;
    if batch {
        // Zero regions copies the full subresource and ignores the pointer.
        h.host.words(800, &[2, 0, u32::MAX, u32::MAX]);
        h.host.memory[816..824].copy_from_slice(&buffer.to_le_bytes());
        h.host.memory.copy_within(560..568, 824);
        h.host.words(832, &[0, 0, 0, 0, 28, 4, 4, 1, 256, 0]);
        call!(list, 89, &[1, 800]);
    } else {
        h.host.memory[512..520].copy_from_slice(&buffer.to_le_bytes());
        call!(list, 16, &[512, 0, 0, 0, 560, 0]);
    }
    h.host.words(680, &[2, 1, 704, 0]);
    h.host.words(704, &[0x200, 0x200, 0x400, 0xc00]);
    h.host.memory[720..728].copy_from_slice(&buffer.to_le_bytes());
    h.host.words(728, &[0, 0, 1024, 0]);
    call!(list, 80, &[1, 680]);
    if batch {
        // Both disjoint writes sample the red corner. Replace the texture
        // descriptor with their pointer and UINT64 offset arrays.
        h.host.memory[800..816].copy_from_slice(bytemuck::cast_slice(&[buffer, buffer]));
        h.host.words(816, &[4, 0, 12, 0, 0, 0, 0, 0, 4, 0, 4, 0]);
        call!(list, 88, &[2, 800, 816, 800, 832, 848]);
    } else {
        call!(list, 15, &[buffer, 12, buffer, 0, 4]);
    }
    if batch {
        h.host.words(712, &[0xc00, 0x400]);
        call!(list, 80, &[1, 680]);
        // Typed blue pixel followed by a two-byte raw write. Preserve
        // the alpha byte and both neighboring texels.
        h.host.memory[800..808].copy_from_slice(&buffer.to_le_bytes());
        h.host.words(
            808,
            &[768, 0, 0, 0, 1f32.to_bits(), 1f32.to_bits(), 28, 0, 1, 0],
        );
        h.host.memory[848..856].copy_from_slice(&buffer.to_le_bytes());
        h.host.words(856, &[772, 0, 255, 0, 0, 0, 0, 2, 1, 0]);
        call!(list, 97, &[2, 800]);
    }
    h.host
        .words(712, &[if batch { 0x400 } else { 0xc00 }, 0x800]);
    call!(list, 80, &[1, 680]);
    if batch {
        h.host.memory[816..824].copy_from_slice(&result.to_le_bytes());
        call!(list, 90, &[1, 816, 800]);
    } else {
        call!(list, 15, &[result, 0, buffer, 0, 1024]);
    }
    Ok(())
}

// Keep the two logical surfaces local to adjacent passes. The GPU reads
// the resolved source through t0 and writes swapped channels through u0.
async fn record_local_swap(
    renderer: &mut Renderer,
    p: &mut ringdx::direct3d11::abi::Process,
    h: &mut mapped_guest::Guest,
    device: u64,
    list: u64,
    source: u64,
) -> Result<u64, JsValue> {
    use ringdx::direct3d11::abi::Interface;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("local render pass line ", line!())))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(device,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    #[rustfmt::skip]
    let signature = [
        u32::from_le_bytes(*b"DXBC"), 0,0,0,0, 1,128,1,36,
        u32::from_le_bytes(*b"RTS0"), 84, 1,1,24,0,0,0,
        0,0,36, 2,44, 0,1,0,0,0, 1,1,0,0,1,
    ];
    h.host.words(680, &signature);
    let root = create!(RootSignature12, 16, 0, 680, 128);
    let code = modern_shader_bytes::local_texture_swap_shader();
    let shader = h.map_shader(&code);
    h.host.memory[816..840].copy_from_slice(bytemuck::cast_slice(&[
        root,
        shader,
        code.len() as u64,
    ]));
    let pso = create!(PipelineState12, 11, 816);
    h.host
        .words(192, &[3, 0, 0, 0, 4, 0, 4, 0x10001, 28, 1, 0, 0, 5, 0]);
    let output = create!(Resource12, 27, 160, 0, 192, 4, 0);
    h.host.words(880, &[2, 2, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 880);
    call!(rtvs, 9, &[64]);
    let input_rtv = h.host.pointer(64).map_err(js)?;
    let output_rtv = input_rtv + call!(device, 15, &[2]);
    call!(device, 20, &[source, 0, input_rtv]);
    call!(device, 20, &[output, 0, output_rtv]);
    h.host.words(880, &[0, 2, 1, 0]);
    let views = create!(DescriptorHeap12, 14, 880);
    call!(views, 9, &[64]);
    let cpu = h.host.pointer(64).map_err(js)?;
    call!(views, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    let step = call!(device, 15, &[0]);
    h.host.words(896, &[28, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0]);
    call!(device, 18, &[source, 896, cpu]);
    h.host.words(936, &[28, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
    call!(device, 19, &[output, 0, 936, cpu + step]);
    h.host.memory[984..992].copy_from_slice(&views.to_le_bytes());
    call!(list, 28, &[1, 984]);
    call!(list, 25, &[pso]);
    call!(list, 29, &[root]);
    call!(list, 31, &[0, gpu]);
    h.host
        .words(992, &[0., 0., 4., 4., 0., 1.].map(f32::to_bits));
    h.host.words(1016, &[0, 0, 4, 4]);
    call!(list, 21, &[1, 992]);
    call!(list, 22, &[1, 1016]);
    h.host.words(464, &[u32::MAX, 0x1000, 4]);
    call!(list, 26, &[1, 448]);
    h.host.memory[1040..1048].copy_from_slice(&input_rtv.to_le_bytes());
    h.host.memory[1128..1136].copy_from_slice(&output_rtv.to_le_bytes());
    h.host.words(1048, &[1, 0, 0, 0, 0, 0, 5]);
    h.host.words(1136, &[0, 0, 0, 0, 0, 0, 6]);
    call!(list, 68, &[2, 1040, 0, 0]);
    call!(list, 69, &[]);
    h.host.words(464, &[u32::MAX, 4, 0x40]);
    call!(list, 26, &[1, 448]);
    h.host.memory[456..464].copy_from_slice(&output.to_le_bytes());
    h.host.words(464, &[u32::MAX, 4, 8]);
    call!(list, 26, &[1, 448]);
    h.host.words(1048, &[5, 0, 0, 0, 0, 0, 1]);
    h.host.words(1136, &[6, 0, 0, 0, 0, 0, 1]);
    call!(list, 68, &[2, 1040, 0, 0]);
    call!(list, 14, &[4, 4, 1]);
    call!(list, 69, &[]);
    Ok(output)
}

// A float intermediate would round away the low bits. Resolve all four
// samples and store the word in the first row's unused pitch padding.
const INTEGER_CLEAR: u32 = 0xff80_00ff;

async fn integer_clear(
    renderer: &mut Renderer,
    p: &mut ringdx::direct3d11::abi::Process,
    h: &mut mapped_guest::Guest,
    device: u64,
    list: u64,
    result: u64,
    rtv: u64,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::Interface;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("integer clear line ", line!())))?
        };
    }
    h.host.memory[80..96].copy_from_slice(&Interface::Resource12.iid());
    h.host
        .words(192, &[3, 0, 0, 0, 1, 0, 1, 0x10001, 42, 4, 0, 0, 1]);
    call!(device, 27, &[160, 0, 192, 4, 0, 80, 64]);
    let source = h.host.pointer(64).map_err(js)?;
    h.host.words(228, &[1]);
    call!(device, 27, &[160, 0, 192, 0x1000, 0, 80, 64]);
    let dest = h.host.pointer(64).map_err(js)?;
    call!(device, 20, &[source, 0, rtv]);
    h.host.memory[320..328].copy_from_slice(&rtv.to_le_bytes());
    call!(list, 46, &[1, 320, 0, 0]);
    h.host.words(352, &[INTEGER_CLEAR, 0, 0, 0]);
    call!(list, 95, &[1, 352, 0, 0]);
    h.host.words(448, &[0, 0]);
    h.host.memory[456..464].copy_from_slice(&source.to_le_bytes());
    h.host.words(464, &[u32::MAX, 4, 0x2000]);
    call!(list, 26, &[1, 448]);
    call!(list, 92, &[dest, 0, 0, 0, source, 0, 0, 42, 1]);
    h.host.memory[456..464].copy_from_slice(&dest.to_le_bytes());
    h.host.words(464, &[u32::MAX, 0x1000, 0x800]);
    call!(list, 26, &[1, 448]);
    h.host.memory[512..520].copy_from_slice(&result.to_le_bytes());
    h.host.words(520, &[1, 0, 0, 0, 42, 5, 1, 1, 256]);
    h.host.memory[560..568].copy_from_slice(&dest.to_le_bytes());
    h.host.words(568, &[0, 0, 0]);
    call!(list, 16, &[512, 4, 0, 0, 560, 0]);
    Ok(())
}
