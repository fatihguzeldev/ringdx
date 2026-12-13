// The x64 guest draws two disjoint triangles, each 1/16 pixel across,
// then copies the D24S8 planes independently and reads them through SRVs.
async fn verify_depth_positions(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    if !ringdx::graphics::Renderer::supports_color_sample_positions(renderer) {
        return Ok(());
    }
    let before = renderer.statistics().readbacks;
    const PIXELS: u32 = 12;
    let vertices = [
        // Locations (3,9) and (9,10) in sixteenths of the viewport pixel.
        [-0.6875f32, -0.1875, 0.25, 1.],
        [-0.625, -0.0625, 0.25, 1.],
        [-0.5625, -0.1875, 0.25, 1.],
        [0.0625, -0.3125, 0.5, 1.],
        [0.125, -0.1875, 0.5, 1.],
        [0.1875, -0.3125, 0.5, 1.],
        // Full-screen triangle for each resolved pixel.
        [-1., -1., 0., 1.],
        [-1., 3., 0., 1.],
        [3., -1., 0., 1.],
    ];
    let mut h = mapped_guest::Guest::new(bytemuck::cast_slice(&vertices), PIXELS as usize * 4);
    let mut process = Process::new(Factory::new(vec![AdapterDesc::new(52)]).map_err(js)?);
    process
        .bind_d3d12_device(&mut h, renderer, 0, 64)
        .map_err(js)?;
    let device = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            process
                .invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "depth positions ",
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
            call!(device,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    macro_rules! transition {
        ($list:expr,$surface:expr,$from:expr,$to:expr) => {{
            h.host.memory[520..528].copy_from_slice(&$surface.to_le_bytes());
            h.host.words(528, &[u32::MAX, $from, $to]);
            call!($list, 26, &[1, 512]);
        }};
    }
    // Root signature 1.0 with an input layout and one pixel-visible SRV, t4.
    h.host.words(
        128,
        &[
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            108,
            1,
            36,
            u32::from_le_bytes(*b"RTS0"),
            64,
            1,
            1,
            24,
            0,
            0,
            1,
            0,
            5,
            36,
            1,
            44,
            0,
            1,
            4,
            0,
            0,
        ],
    );
    let root = create!(RootSignature12, 16, 0, 128, 108);
    let vs = modern_shader_bytes::position_only_vertex_shader();
    h.host.memory[1024..1024 + vs.len()].copy_from_slice(&vs);
    h.host.memory[928..937].copy_from_slice(b"POSITION\0");
    h.host.words(944, &[928, 0, 0, 2, 0, 0, 0, 0]);
    let mut pipelines = [0u64; 6];
    for (index, pixel) in [
        Vec::new(),
        modern_shader_bytes::load_pixel_shader(3, [0; 4]),
        modern_shader_bytes::check_integer_texture_shader(false, [0, 11, 0, 1]),
        modern_shader_bytes::check_integer_texture_shader(false, [0, 29, 0, 1]),
        modern_shader_bytes::check_integer_texture_shader(false, [0, 37, 0, 1]),
        include_bytes!("../support/dxil/exports.ps.dxil").to_vec(),
    ]
    .into_iter()
    .enumerate()
    {
        h.host.memory[256..912].fill(0);
        let ps = if pixel.is_empty() {
            0
        } else {
            h.map_shader(&pixel)
        };
        h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice(&[
            root,
            1024,
            vs.len() as u64,
            ps,
            pixel.len() as u64,
        ]));
        h.host.words(256 + 164, &[15]);
        h.host.words(256 + 448, &[u32::MAX, 3, 1]);
        h.host.words(256 + 476, &[1]);
        h.host.words(256 + 552, &[944, 0, 1]);
        h.host.words(256 + 572, &[3]);
        if index == 0 || index == 5 {
            h.host.words(256 + 496, &[1, 1, 8]);
            if index == 5 {
                // Replace passing samples with the shader-supplied reference.
                h.host
                    .words(256 + 508, &[1, 0xffff, 1, 1, 3, 8, 1, 1, 3, 8]);
            }
            h.host.words(256 + 612, &[45, 4]);
        } else {
            h.host.words(256 + 576, &[1, 28]);
            h.host.words(256 + 616, &[1]);
        }
        pipelines[index] = create!(PipelineState12, 10, 256);
    }
    h.host.memory[256..912].fill(0);
    let queue = create!(CommandQueue12, 8, 256);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12_1, 12, 0, 0, allocator, pipelines[0]);
    h.host.words(384, &[2]);
    h.host
        .words(416, &[1, 0, 0, 0, 144, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let vb = create!(Resource12, 27, 384, 0, 416, 0xac3, 0);
    call!(vb, 8, &[0, 32, 64]);
    call!(vb, 9, &[0, 0]);
    let address = call!(vb, 11, &[]);
    h.host.memory[688..696].copy_from_slice(&address.to_le_bytes());
    h.host.words(696, &[144, 16]);
    h.host.words(384, &[3]);
    h.host.words(432, &[PIXELS * 4]);
    let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
    h.host.words(384, &[1]);
    h.host.words(464, &[1]);
    let output = create!(Resource12, 27, 384, 0, 416, 4, 0);
    h.host
        .words(416, &[3, 0, 0, 0, 5, 0, 2, 0x10001, 44, 4, 0, 0, 2, 0]);
    let source = create!(Resource12, 27, 384, 0, 416, 0x10, 0);
    let copied = create!(Resource12, 27, 384, 0, 416, 0x10, 0);
    h.host.words(432, &[1, 0, 1]);
    h.host.words(452, &[1]);
    let dest = create!(Resource12, 27, 384, 0, 416, 0x1000, 0);
    h.host.words(320, &[3, 2, 0, 0]);
    let dsvs = create!(DescriptorHeap12, 14, 320);
    call!(dsvs, 9, &[608]);
    let dsv = h.host.pointer(608).map_err(js)?;
    let copied_dsv = dsv + call!(device, 15, &[3]);
    h.host.words(576, &[45, 5, 0, 0, 0, 0]);
    call!(device, 21, &[source, 576, dsv]);
    call!(device, 21, &[copied, 576, copied_dsv]);
    h.host.words(320, &[2, 1, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 320);
    call!(rtvs, 9, &[616]);
    let rtv = h.host.pointer(616).map_err(js)?;
    h.host.words(576, &[28, 1, 0, 0, PIXELS, 0]);
    call!(device, 20, &[output, 576, rtv]);
    h.host.words(320, &[0, 2, 1, 0]);
    let srvs = create!(DescriptorHeap12, 14, 320);
    call!(srvs, 9, &[64]);
    let cpu = h.host.pointer(64).map_err(js)?;
    call!(srvs, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    let step = call!(device, 15, &[0]);
    for plane in 0..2u32 {
        h.host
            .words(560, &[46 + plane, 4, 0x1688, 0, 0, 1, plane, 0, 0]);
        call!(device, 18, &[dest, 560, cpu + step * u64::from(plane)]);
    }
    h.host.memory[624..632].copy_from_slice(&srvs.to_le_bytes());
    h.host
        .words(640, &[1f32, 1., 1., 1., 0., 1.].map(f32::to_bits));
    h.host.words(664, &[0, 0, PIXELS, 2]);
    call!(list, 28, &[1, 624]);
    call!(list, 30, &[root]);
    call!(list, 20, &[4]);
    call!(list, 21, &[1, 640]);
    call!(list, 22, &[1, 664]);
    call!(list, 44, &[0, 1, 688]);
    call!(list, 46, &[0, 0, 0, 608]);
    h.host.memory[704..712].copy_from_slice(&[0xfb, 1, 1, 2, 3, 3, 5, 4]);
    call!(list, 63, &[4, 1, 704]);
    // The nonzero first vertex enables the initial patterned depth clear.
    // Invert the same GPU predicate to skip a conflicting value.
    call!(list, 55, &[vb, 0, 0]);
    call!(list, 47, &[dsv, 3, u64::from(0.5f32.to_bits()), 29, 0, 0]);
    call!(list, 55, &[vb, 0, 1]);
    call!(list, 47, &[dsv, 3, 0, 0, 0, 0]);
    call!(list, 55, &[0, 0, 0]);
    call!(
        list,
        47,
        &[copied_dsv, 3, u64::from(0.875f32.to_bits()), 29, 0, 0]
    );
    // Only the copied pixel has stencil 11. The depth-only clear must
    // preserve it, ignoring the supplied 99.
    h.host.words(720, &[1, 1, 2, 2]);
    call!(list, 47, &[dsv, 2, 0, 11, 1, 720]);
    call!(
        list,
        47,
        &[dsv, 1, u64::from(0.75f32.to_bits()), 99, 1, 720]
    );
    call!(list, 12, &[6, 1, 0, 0]);
    // DXIL exports .75 depth and stencil 37 on samples 0 and 2 only.
    h.host.memory[600..608].copy_from_slice(&copied_dsv.to_le_bytes());
    call!(list, 46, &[0, 0, 0, 600]);
    call!(list, 25, &[pipelines[5]]);
    h.host.words(640, &[4f32.to_bits(), 0]);
    call!(list, 21, &[1, 640]);
    call!(list, 12, &[3, 1, 6, 0]);
    call!(list, 46, &[1, 616, 1, 0]);
    // Clearing only stencil ignores the reset pattern and leaves depth 0.875.
    call!(list, 63, &[0, 0, 0]);
    h.host.words(720, &[3, 0, 4, 1]);
    call!(list, 47, &[copied_dsv, 2, 0, 11, 1, 720]);
    call!(list, 63, &[4, 1, 704]);
    transition!(list, source, 0x10, 0x800);
    transition!(list, copied, 0x10, 0x400);
    // x64 subresource copy locations. Copy depth from (1,1) to (2,0),
    // then copy stencil from the same source to (1,0) under a reset.
    h.host.memory[736..744].copy_from_slice(&source.to_le_bytes());
    h.host.memory[784..792].copy_from_slice(&copied.to_le_bytes());
    h.host.words(832, &[1, 1, 0, 2, 2, 1]);
    call!(list, 16, &[784, 2, 0, 0, 736, 832]);
    call!(list, 63, &[0, 0, 0]);
    h.host.words(752, &[1]);
    h.host.words(800, &[1]);
    call!(list, 16, &[784, 1, 0, 0, 736, 832]);
    call!(list, 63, &[4, 1, 704]);
    transition!(list, copied, 0x400, 0x2000);
    // A full discard ends the source's custom pattern lifetime. Its next
    // transition uses standard sample locations, while the copy keeps its own.
    transition!(list, source, 0x800, 0x10);
    call!(list, 51, &[source, 0]);
    call!(list, 63, &[0, 0, 0]);
    transition!(list, source, 0x10, 0x800);

    // For each column, resolve stencil first and verify it after the depth
    // resolves. The final column checks the untouched end of the row.
    let mut pixel = 0;
    for (x, stencil_pipeline, modes) in [
        (2, 3, 1u64..=3),
        (1, 2, 3..=3),
        (3, 2, 3..=3),
        (4, 4, 3..=3),
        (0, 3, 3..=3),
    ] {
        h.host.words(720, &[x, 0, x + 1, 1]);
        call!(list, 63, &[0, 0, 0]);
        call!(list, 64, &[dest, 1, 0, 0, copied, 1, 720, 45, 2]);
        for mode in modes.chain(std::iter::once(0)) {
            if mode != 0 {
                call!(list, 63, &[4, 1, 704]);
                call!(list, 64, &[dest, 0, 0, 0, copied, 0, 720, 45, mode]);
                call!(list, 63, &[0, 0, 0]);
                transition!(list, dest, 0x1000, 0x80);
            }
            let pipeline = if mode == 0 { stencil_pipeline } else { 1 };
            call!(list, 25, &[pipelines[pipeline]]);
            call!(list, 32, &[0, if mode == 0 { gpu + step } else { gpu }]);
            h.host.words(640, &[(pixel as f32).to_bits(), 0]);
            call!(list, 21, &[1, 640]);
            call!(list, 12, &[3, 1, 6, 0]);
            pixel += 1;
            if mode != 3 {
                transition!(list, dest, 0x80, 0x1000);
            }
        }
    }
    transition!(list, output, 4, 0x800);
    call!(list, 15, &[result, 0, output, 0, u64::from(PIXELS * 4)]);
    call!(list, 9, &[]);
    h.host.memory[736..744].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 736]);
    call!(result, 8, &[0, 0, 64]);
    // Depth is the blue byte. The copied samples are .25, .5, .75, .75.
    // White checks all four integer lanes against the expected stencil SRV.
    let depth = |blue| [0, 0, blue, 255];
    let stencil = [255; 4];
    for (i, expected) in [
        depth(64),
        depth(191),
        depth(143),
        stencil,
        depth(223),
        stencil,
        depth(223),
        stencil,
        // The average is (.75 + .875) / 2, the maximum stencil is 37.
        depth(207),
        stencil,
        depth(223),
        stencil,
    ]
    .into_iter()
    .enumerate()
    {
        check_sample_pixel(&h.bytes(), i * 4, expected)?;
    }
    call!(result, 9, &[0, 0]);
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("D3D12 depth sample resolves performed extra readbacks"));
    }
    Ok(())
}
