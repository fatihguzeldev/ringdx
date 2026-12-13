// Exercise descriptor indices beyond both the legacy 128 SRVs and the
// renderer's physical texture slots. Textures are produced on the same list.
async fn verify_large_texture_srvs(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};

    const SLOTS: u32 = 1_000_000;
    const SHADER: &[u8] = include_bytes!("../support/dxil/large_textures.cs.dxil");
    const BYTES: u32 = 6 * 4;
    let before = renderer.statistics().readbacks;
    let mut h = mapped_guest::Guest::new(&[], BYTES as usize);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(53)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let dev = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "indexed textures ",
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
    // RTS0 1.0 with a volatile t17,space5 table and a root UAV at u0.
    h.host.words(
        128,
        &[u32::from_le_bytes(*b"DXBC"), 0, 0, 0, 0, 1, 128, 1, 36],
    );
    h.host
        .words(164, &[u32::from_le_bytes(*b"RTS0"), 84, 1, 2, 24, 0, 0, 0]);
    h.host
        .words(196, &[0, 0, 48, 4, 0, 56, 1, 64, 0, 0, 0, SLOTS, 17, 5, 0]);
    let root = create!(RootSignature12, 16, 0, 128, 128);
    let address = h.map_shader(SHADER);
    h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice(&[
        root,
        address,
        SHADER.len() as u64,
    ]));
    let pso = create!(PipelineState12, 11, 256);
    let queue = create!(CommandQueue12, 8, 320);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12, 12, 0, 0, allocator, pso);
    h.host.words(352, &[0, SLOTS, 1, 0]);
    let heap = create!(DescriptorHeap12, 14, 352);
    let step = call!(dev, 15, &[0]);
    call!(heap, 9, &[64]);
    let cpu = h.host.pointer(64).map_err(js)?;
    call!(heap, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    h.host.words(352, &[2, 1, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 352);
    call!(rtvs, 9, &[64]);
    let rtv = h.host.pointer(64).map_err(js)?;

    h.host.words(384, &[1]);
    h.host
        .words(416, &[3, 0, 0, 0, 1, 0, 1, 0x10001, 28, 1, 0, 0, 1, 0]);
    h.host.words(560, &[28, 4, 0x1688, 0, 0, 1, 0, 0, 0]);
    let mut last = 0;
    for i in 0..130u32 {
        let image = create!(Resource12, 27, 384, 0, 416, 4, 0);
        // RTVs snapshot at recording. The shader-visible table resolves
        // only at submission, including our write to its very last slot.
        call!(dev, 20, &[image, 0, rtv]);
        let red = (i + 1) as f32 / 255.;
        h.host.words(608, &[red, 0.75, 0.25, 1.].map(f32::to_bits));
        call!(list, 48, &[rtv, 608, 0, 0]);
        h.host.memory[520..528].copy_from_slice(&image.to_le_bytes());
        h.host.words(528, &[u32::MAX, 4, 0x40]);
        call!(list, 26, &[1, 512]);
        if i <= 128 {
            call!(dev, 18, &[image, 560, cpu + step * u64::from(i)]);
        } else {
            last = image;
        }
    }
    let end = cpu + step * u64::from(SLOTS - 1);
    call!(dev, 18, &[0, 560, end - step]);
    call!(dev, 18, &[0, 560, end]);
    h.host
        .words(416, &[1, 0, 0, 0, BYTES, 0, 1, 0x10001, 0, 1, 0, 1, 4, 0]);
    let output = create!(Resource12, 27, 384, 0, 416, 8, 0);
    h.host.words(384, &[3]);
    h.host.words(464, &[0]);
    let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
    h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
    call!(list, 28, &[1, 480]);
    call!(list, 29, &[root]);
    call!(list, 31, &[0, gpu]);
    let output_address = call!(output, 11, &[]);
    call!(list, 41, &[1, output_address]);
    call!(list, 14, &[1, 1, 1]);
    h.host.memory[520..528].copy_from_slice(&output.to_le_bytes());
    h.host.words(528, &[u32::MAX, 8, 0x800]);
    call!(list, 26, &[1, 512]);
    call!(list, 15, &[result, 0, output, 0, u64::from(BYTES)]);
    call!(list, 9, &[]);
    call!(dev, 18, &[last, 560, end]);
    h.host.memory[608..616].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 608]);
    call!(result, 8, &[0, 0, 64]);
    for (word, (index, red)) in h.bytes().chunks_exact(4).zip([
        (0, 1),
        (127, 128),
        (128, 129),
        (999_998, 0),
        (999_999, 130),
        (9, 10),
    ]) {
        let bits = u32::from_le_bytes(word.try_into().unwrap());
        let expected = (red as f32 / 255.).to_bits();
        // UNORM loads can differ by one ulp. A null descriptor returns zero.
        if bits.abs_diff(expected) > u32::from(red != 0) {
            return Err(js(format!(
                "Texture SRV {index} returned {bits:#x}, expected {expected:#x}"
            )));
        }
    }
    call!(result, 9, &[0, 0]);
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("Indexed texture dispatch performed extra readbacks"));
    }
    Ok(())
}
