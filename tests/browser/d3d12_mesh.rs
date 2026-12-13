// The second mesh group generates indices [0, 1, 2] relative to its own
// output base and moves its triangle one NDC unit to the right.
async fn verify_mesh_dispatch(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    const MESH: &[u8] = include_bytes!("../support/dxil/triangle.ms.dxil");
    const PIXEL: &[u8] = include_bytes!("../support/dxil/tint.ps.dxil");
    let before = renderer.statistics().readbacks;
    let mut h = mapped_guest::Guest::new(&[], 1056);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(68)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let base = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "mesh ",
                    stringify!($obj),
                    " slot ",
                    stringify!($slot),
                    " line ",
                    line!()
                )))?
        };
    }
    h.host.memory[80..96].copy_from_slice(&Interface::Device12_2.iid());
    call!(base, 0, &[80, 64]);
    let dev = h.host.pointer(64).map_err(js)?;
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(dev,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    h.host.words(
        128,
        &[
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            68,
            1,
            36,
            u32::from_le_bytes(*b"RTS0"),
            24,
            1,
            0,
            0,
            0,
            0,
            0,
        ],
    );
    let root = create!(RootSignature12, 16, 0, 128, 68);
    let ms = h.map_shader(MESH);
    let ps = h.host.memory.len() - PIXEL.len();
    assert!(ps >= 264);
    h.host.memory[ps..].copy_from_slice(PIXEL);
    h.host.memory[96..176].copy_from_slice(bytemuck::cast_slice(&[
        152u64,
        112,
        0,
        root,
        25,
        ms,
        MESH.len() as u64,
        2,
        ps as u64,
        PIXEL.len() as u64,
    ]));
    h.host.words(176, &[10, 3, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    h.host.words(224, &[15, 28, 0, 0, 0, 0, 0, 0, 0, 1]);
    let pso = create!(PipelineState12, 47, 96);
    h.host.memory[96..].fill(0);
    let queue = create!(CommandQueue12, 8, 128);
    let alloc = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12_6, 12, 0, 0, alloc, pso);
    h.host.words(128, &[2, 1, 0, 0]);
    let heap = create!(DescriptorHeap12, 14, 128);
    call!(heap, 9, &[144]);
    let rtv = h.host.pointer(144).map_err(js)?;
    h.host.words(160, &[1]);
    h.host
        .words(192, &[3, 0, 0, 0, 8, 0, 8, 0x10001, 28, 1, 0, 0, 1, 0]);
    let color = create!(Resource12, 27, 160, 0, 192, 4, 0);
    call!(dev, 20, &[color, 0, rtv]);
    h.host.words(160, &[3]);
    h.host
        .words(192, &[1, 0, 0, 0, 1056, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let result = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    h.host
        .words(256, &[0., 0., 8., 8., 0., 1.].map(f32::to_bits));
    h.host.words(288, &[0, 0, 8, 8]);
    h.host.words(304, &[0, 0, 0, 1f32.to_bits()]);
    call!(list, 30, &[root]);
    call!(list, 46, &[1, 144, 1, 0]);
    call!(list, 21, &[1, 256]);
    call!(list, 22, &[1, 288]);
    h.host.memory[328..336].copy_from_slice(&color.to_le_bytes());
    h.host.memory[352..360].copy_from_slice(&result.to_le_bytes());
    h.host.memory[400..408].copy_from_slice(&color.to_le_bytes());
    h.host.words(448, &[0, 0, 0, 8, 1, 1]);
    for groups in 0..=2 {
        call!(list, 48, &[rtv, 304, 0, 0]);
        call!(list, 79, &[groups, 1, 1]);
        h.host.words(336, &[u32::MAX, 4, 0x800]);
        call!(list, 26, &[1, 320]);
        h.host
            .words(360, &[1, 0, groups as u32 * 512, 0, 28, 8, 1, 1, 256]);
        call!(list, 16, &[352, 0, 0, 0, 400, 448]);
        h.host.words(336, &[u32::MAX, 0x800, 4]);
        call!(list, 26, &[1, 320]);
    }
    call!(list, 9, &[]);
    h.host.memory[488..496].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 488]);
    if renderer.statistics().readbacks != before {
        return Err(js("DispatchMesh required internal readback"));
    }
    call!(result, 8, &[0, 0, 64]);
    for groups in 0..=2 {
        let at = groups * 512;
        let expected: Vec<_> = (0..8)
            .flat_map(|x| {
                if x < groups * 4 {
                    [32u8, 32, 255, 255]
                } else {
                    [0, 0, 0, 255]
                }
            })
            .collect();
        if h.bytes()[at..at + 32] != expected {
            return Err(js(format!(
                "DispatchMesh({groups},1,1) first row {:?}",
                &h.bytes()[at..at + 32]
            )));
        }
    }
    call!(result, 9, &[0, 0]);
    Ok(())
}
