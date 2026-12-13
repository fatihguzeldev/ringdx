// Clear green, then resolve a red MSAA rectangle into its center. Reuse
// the same descriptor slot before End to check the captured attachment.
async fn verify_render_pass(renderer: &mut Renderer) -> Result<(), JsValue> {
    for split in [false, true] {
        render_pass_case(renderer, split).await?;
    }
    Ok(())
}

async fn render_pass_case(renderer: &mut Renderer, split: bool) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::Process;
    let before = renderer.statistics().readbacks;
    let mut h = mapped_guest::Guest::new(&[], 1024);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(54)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let (queue, result) = record_pass(renderer, &mut p, &mut h, split).await?;
    p.invoke(
        &mut h,
        renderer,
        queue,
        10,
        &[if split { 2 } else { 1 }, 624],
    )
    .await
    .map_err(stage("execute render pass"))?;
    p.invoke(&mut h, renderer, result, 8, &[0, 0, 64])
        .await
        .map_err(stage("map render pass"))?;
    for y in 0..4 {
        for x in 0..4 {
            let expected = if (1..=2).contains(&x) && (1..=2).contains(&y) {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            };
            check_sample_pixel(&h.bytes(), y * 256 + x * 4, expected)?;
        }
    }
    p.invoke(&mut h, renderer, result, 9, &[0, 0])
        .await
        .map_err(js)?;
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("D3D12 render pass required extra readback"));
    }
    Ok(())
}

async fn record_pass(
    renderer: &mut Renderer,
    p: &mut ringdx::direct3d11::abi::Process,
    h: &mut mapped_guest::Guest,
    split: bool,
) -> Result<(u64, u64), JsValue> {
    use ringdx::direct3d11::abi::Interface;
    let device = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("render pass line ", line!())))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(device,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    let queue = create!(CommandQueue12, 8, 128);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12_4, 12, 0, 0, allocator, 0);
    h.host.words(160, &[3]);
    h.host
        .words(192, &[1, 0, 0, 0, 1024, 0, 1, 0x10001, 0, 1, 0, 1]);
    let result = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    h.host.words(160, &[1]);
    h.host
        .words(192, &[3, 0, 0, 0, 4, 0, 4, 0x10001, 28, 1, 0, 0, 1]);
    let dest = create!(Resource12, 27, 160, 0, 192, 4, 0);
    h.host.words(228, &[4]);
    let source = create!(Resource12, 27, 160, 0, 192, 4, 0);
    h.host.words(256, &[2, 1, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 256);
    call!(rtvs, 9, &[64]);
    let rtv = h.host.pointer(64).map_err(js)?;
    call!(device, 20, &[dest, 0, rtv]);
    h.host.memory[320..328].copy_from_slice(&rtv.to_le_bytes());
    let one = 1f32.to_bits();
    h.host.words(328, &[2, 28, 0, one, 0, one, 1]);
    call!(list, 68, &[1, 320, 0, 0]);
    call!(list, 69, &[]);
    h.host.memory[456..464].copy_from_slice(&dest.to_le_bytes());
    h.host.words(464, &[u32::MAX, 4, 0x1000]);
    call!(list, 26, &[1, 448]);

    call!(device, 20, &[source, 0, rtv]);
    h.host.words(328, &[2, 28, one, 0, 0, one, 2]);
    h.host.memory[360..368].copy_from_slice(&source.to_le_bytes());
    h.host.memory[368..376].copy_from_slice(&dest.to_le_bytes());
    h.host.words(376, &[1, 0, 416, 0, 28, 3, 1]);
    h.host.words(416, &[0, 0, 1, 1, 0, 0, 2, 2]);
    h.host.memory[624..632].copy_from_slice(&list.to_le_bytes());
    let (list, resume) = if split {
        call!(list, 68, &[1, 320, 0, 2]);
        call!(device, 20, &[dest, 0, rtv]);
        call!(list, 69, &[]);
        call!(list, 9, &[]);
        let second = create!(GraphicsCommandList12_4, 12, 0, 0, allocator, 0);
        h.host.memory[632..640].copy_from_slice(&second.to_le_bytes());
        call!(device, 20, &[source, 0, rtv]);
        (second, 4)
    } else {
        (list, 0)
    };
    call!(list, 68, &[1, 320, 0, resume]);
    call!(device, 20, &[dest, 0, rtv]);
    call!(list, 69, &[]);
    h.host.words(416, &[0; 8]);

    h.host.words(464, &[u32::MAX, 0x1000, 0x800]);
    call!(list, 26, &[1, 448]);
    h.host.memory[512..520].copy_from_slice(&result.to_le_bytes());
    h.host.words(520, &[1, 0, 0, 0, 28, 4, 4, 1, 256]);
    h.host.memory[560..568].copy_from_slice(&dest.to_le_bytes());
    call!(list, 16, &[512, 0, 0, 0, 560, 0]);
    call!(list, 9, &[]);
    Ok((queue, result))
}
