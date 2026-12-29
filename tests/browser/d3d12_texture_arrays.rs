// Exercise descriptor indices beyond both the legacy 128 SRVs and the
// renderer's physical texture slots. Textures are produced on the same list.
async fn verify_large_texture_srvs(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};

    use ringdx::graphics::modern::TextureAspect::{Color, Depth, Stencil};

    const SLOTS: u32 = 1_000_000;
    const SHADER: &[u8] = include_bytes!("../support/dxil/large_textures.cs.dxil");
    const SAMPLE: &[u8] = include_bytes!("../support/dxil/sampled_textures.cs.dxil");
    const STATUS: u32 = 96 + 13 * 24;
    const TAIL: u32 = STATUS + 24;
    const STRIPS: u32 = TAIL + 32;
    const DENSE: u32 = STRIPS + 128;
    const FILES: u32 = DENSE + 4 * SLOTS;
    const BYTES: u32 = FILES + 64 * 4;
    const CONSTANTS: u32 = 768;
    const PAGE: u32 = 1021; // Coprime with the 2048 sampler indices.
    const STRIP_TABLES: [(u32, u32); 2] = [(SLOTS - 512, 1), (SLOTS - 1024, 17)];
    let native_layers = ringdx::graphics::Renderer::device_limits(renderer)
        .texture_array_layers
        .min(2048);
    let edge = ringdx::graphics::Renderer::device_limits(renderer)
        .texture_2d
        .min(16384);
    let before = renderer.statistics().readbacks;
    // The signed BC4 and BC5 views read the same aligned block. BC5's
    // green endpoint distinguishes the second cube from the first.
    const BLOCKS: [u8; 528] = {
        let mut bytes = [0; 528];
        bytes[0] = 64;
        bytes[512] = 32;
        bytes[520] = 127;
        bytes
    };
    let all_stages = ringdx::graphics::Renderer::supports_d3d11_1_unordered_access(renderer);
    let mut source = vec![0; CONSTANTS as usize + 14 * 256];
    source[..BLOCKS.len()].copy_from_slice(&BLOCKS);
    for i in 0..14u32 {
        let base = (CONSTANTS + i * 256) as usize;
        source[base..base + 4].copy_from_slice(&((i + 1) * 256).to_le_bytes());
    }
    let mut h = mapped_guest::Guest::new(&source, BYTES as usize);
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
    // RTS0 1.0 with independent volatile t17,space5 and s3,space6 tables.
    h.host.words(
        128,
        &[u32::from_le_bytes(*b"DXBC"), 0, 0, 0, 0, 1, 168, 1, 36],
    );
    h.host
        .words(164, &[u32::from_le_bytes(*b"RTS0"), 124, 1, 3, 24, 0, 0, 0]);
    h.host
        .words(196, &[0, 0, 60, 4, 0, 68, 0, 0, 76, 1, 84, 0, 0, 1, 104]);
    h.host.words(256, &[0, SLOTS, 17, 5, 0, 3, 2048, 3, 6, 0]);
    let bounded = create!(RootSignature12, 16, 0, 128, 168);
    h.host
        .words(256, &[0, u32::MAX, 17, 5, 0, 3, u32::MAX, 3, 6, 0]);
    let root = create!(RootSignature12, 16, 0, 128, 168);
    let (vs, ps) = modern_shader_bytes::graphics_open_textures();
    h.host.memory[960..960 + vs.len()].copy_from_slice(&vs);
    h.host.memory[1376..1376 + ps.len()].copy_from_slice(&ps);
    h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice(&[
        root,
        960,
        vs.len() as u64,
        1376,
        ps.len() as u64,
    ]));
    h.host.words(256 + 164, &[15]);
    h.host.words(256 + 448, &[u32::MAX, 3, 1]);
    h.host.words(256 + 476, &[1]);
    h.host.words(256 + 572, &[3, 1, 28]);
    h.host.words(256 + 616, &[1]);
    let graphics = create!(PipelineState12, 10, 256);
    let mut extra = [0; 2];
    for (pso, pixel) in extra.iter_mut().zip([
        modern_shader_bytes::indexed_gather_pixel_shader(false, true),
        modern_shader_bytes::indexed_feedback_pixel_shader(),
    ]) {
        let address = h.map_shader(&pixel);
        h.host.memory[280..296]
            .copy_from_slice(bytemuck::cast_slice(&[address, pixel.len() as u64]));
        *pso = create!(PipelineState12, 10, 256);
    }
    let [gather, feedback] = extra;
    let mut shapes = [
        (2, 2, 1, 1, Color, 0),
        (4, 6, 4, 1, Color, 0),
        (5, 8, 1, 2, Color, 0),
        (6, 9, 1, 6, Color, 0),
        (7, 3, 1, 2, Color, 0),
        (8, 5, 1, 2, Color, 0),
        (9, 7, 4, 2, Color, 0),
        (10, 10, 1, 12, Color, 0),
        (3, 4, 1, 1, Color, 0),
        (3, 4, 1, 1, Depth, 0),
        (3, 4, 1, 1, Stencil, 0),
    ];
    for (shape, _, _, _, aspect, pso) in &mut shapes {
        let pixel = if *aspect == Stencil {
            modern_shader_bytes::indexed_stencil_pixel_shader()
        } else if *shape == 3 {
            modern_shader_bytes::indexed_gather_pixel_shader(true, false)
        } else {
            modern_shader_bytes::graphics_indexed_textures(*shape).1
        };
        let address = h.map_shader(&pixel);
        h.host.memory[280..296]
            .copy_from_slice(bytemuck::cast_slice(&[address, pixel.len() as u64]));
        *pso = create!(PipelineState12, 10, 256);
    }
    h.host.memory[256..960].fill(0);
    let mut pipelines = [0; 4];
    for (pso, (signature, shader)) in pipelines.iter_mut().zip([
        (root, SHADER),
        (bounded, SAMPLE),
        (root, SAMPLE),
        (
            bounded,
            include_bytes!("../support/dxil/dense_heap.cs.dxil"),
        ),
    ]) {
        let address = h.map_shader(shader);
        h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice(&[
            signature,
            address,
            shader.len() as u64,
        ]));
        *pso = create!(PipelineState12, 11, 256);
    }
    let [pso, bounded_sample, open_sample, dense] = pipelines;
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
    h.host.words(352, &[1, 2048, 1, 0]);
    let samplers = create!(DescriptorHeap12, 14, 352);
    let stride = call!(dev, 15, &[1]);
    call!(samplers, 9, &[64]);
    let sampler_cpu = h.host.pointer(64).map_err(js)?;
    call!(samplers, 10, &[64]);
    let sampler_gpu = h.host.pointer(64).map_err(js)?;
    let state = |u, red: f32| [0, u, 3, 3, 0, 1, 1, red.to_bits(), 0, 0, 0, 0, 0];
    h.host.words(672, &state(1, 0.));
    call!(dev, 22, &[672, sampler_cpu]);
    // HDR border values must survive for the float view at index 127.
    h.host.words(672, &state(4, 1.5));
    call!(dev, 22, &[672, sampler_cpu + stride * 15]);
    // Both stencil planes expose G as an unsigned byte.
    let mut stencil = state(4, 0.);
    stencil[8] = 192f32.to_bits();
    h.host.words(672, &stencil);
    call!(dev, 22, &[672, sampler_cpu + stride * 18]);
    h.host.words(352, &[2, 1, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 352);
    call!(rtvs, 9, &[64]);
    let rtv = h.host.pointer(64).map_err(js)?;

    h.host.words(384, &[1]);
    h.host
        .words(416, &[3, 0, 0, 0, 1, 0, 1, 0x10001, 28, 1, 0, 0, 1, 0]);
    h.host.words(560, &[28, 4, 0x1688, 0, 0, 1, 0, 0, 0]);
    call!(dev, 13, &[0, 744, 60]);
    let tiled = h.host.memory[756] != 0; // D3D12_OPTIONS.TiledResourcesTier
    let mut late = [0; 3];
    for i in 0..130u32 {
        if i == 0 {
            h.host.words(448, &[61]); // R8 UNORM
        } else if i == 1 {
            h.host.words(448, &[28]);
        } else if i == 127 {
            h.host.words(448, &[10]); // RGBA16 FLOAT
            h.host.words(560, &[10]);
        } else if i == 128 {
            h.host.words(448, &[27]); // RGBA8 typeless
            h.host.words(560, &[28]);
            h.host.words(640, &[28, 4, 0, 0, 0, 0]);
        } else if i == 129 {
            h.host.words(432, &[8, 0, 4, 0x20001]);
            h.host.words(448, &[87]); // BGRA8 UNORM
        }
        // A reserved plane behind dense descriptors must still resolve
        // through its mapped tile when the SRVs share one backing array.
        if tiled && i == 111 {
            // Deliberately unmapped, beside a mapped reserved view at 127.
            h.host.words(460, &[2]);
            let sparse = create!(Resource12, 30, 416, 0xc0, 0);
            h.host.words(460, &[0]);
            call!(dev, 18, &[sparse, 560, cpu + step * 111]);
            continue;
        }
        let image = if tiled && i == 127 {
            h.host
                .words(744, &[65536, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x84, 0]);
            let tiles = create!(Heap12, 28, 744);
            h.host.words(460, &[2]);
            let image = create!(Resource12, 30, 416, 4, 0);
            h.host.words(460, &[0]);
            call!(queue, 8, &[image, 1, 0, 0, tiles, 1, 0, 460, 0, 0]);
            image
        } else {
            create!(Resource12, 27, 384, 0, 416, 4, 0)
        };
        // RTVs snapshot at recording. The shader-visible table resolves
        // only at submission, including our write to its very last slot.
        call!(dev, 20, &[image, if i == 128 { 640 } else { 0 }, rtv]);
        let red = if i == 127 { 0.5 } else { (i + 1) as f32 / 255. };
        h.host.words(608, &[red, 0.75, 0.25, 1.].map(f32::to_bits));
        call!(list, 48, &[rtv, 608, 0, 0]);
        if i == 129 {
            // The independent load uses mip 0. Sampler 2046 selects mip
            // 1 (4x2), where wrapping (1.25, 0.5) reads (1, 1).
            h.host.words(640, &[87, 4, 1, 0, 0, 0]);
            call!(dev, 20, &[image, 640, rtv]);
            h.host.words(608, &[0, 0.5f32.to_bits()]);
            call!(list, 48, &[rtv, 608, 0, 0]);
            h.host.words(608, &[(220f32 / 255.).to_bits()]);
            h.host.words(624, &[1, 1, 2, 2]);
            call!(list, 48, &[rtv, 608, 1, 624]);
        }
        h.host.memory[520..528].copy_from_slice(&image.to_le_bytes());
        h.host.words(528, &[u32::MAX, 4, 0xc0]);
        call!(list, 26, &[1, 512]);
        if i == 0 {
            late[2] = image;
        } else if i < 128 {
            call!(dev, 18, &[image, 560, cpu + step * u64::from(i)]);
        } else {
            late[(i - 128) as usize] = image;
        }
    }
    // Opposite aspect ratios must not produce an edge x edge atlas.
    // The second pair crosses multiple physical sheets in both directions.
    let mut strips = [[0; 2]; 2];
    for (pair, (_, short)) in strips.iter_mut().zip(STRIP_TABLES) {
        for (index, (w, height, base)) in [(edge, short, 17.), (short, edge, 33.)]
            .into_iter()
            .enumerate()
        {
            h.host
                .words(416, &[3, 0, 0, 0, w, 0, height, 0x10001, 28, 1, 0, 0, 1, 0]);
            let image = create!(Resource12, 27, 384, 0, 416, 4, 0);
            call!(dev, 20, &[image, 0, rtv]);
            h.host
                .words(608, &[base / 255f32, 0., 0., 1.].map(f32::to_bits));
            call!(list, 48, &[rtv, 608, 0, 0]);
            h.host.memory[520..528].copy_from_slice(&image.to_le_bytes());
            h.host.words(528, &[u32::MAX, 4, 0xc0]);
            call!(list, 26, &[1, 512]);
            pair[index] = image;
        }
    }
    let end = cpu + step * u64::from(SLOTS - 1);
    h.host
        .words(416, &[1, 0, 0, 0, 24, 0, 1, 0x10001, 0, 1, 0, 1, 1, 0]);
    let colors = create!(Resource12, 27, 384, 0, 416, 4, 0);
    let gathered = create!(Resource12, 27, 384, 0, 416, 4, 0);
    let status = create!(Resource12, 27, 384, 0, 416, 4, 0);
    h.host
        .words(416, &[1, 0, 0, 0, BYTES, 0, 1, 0x10001, 0, 1, 0, 1, 4, 0]);
    let output = create!(Resource12, 27, 384, 0, 416, 8, 0);
    h.host.words(384, &[3]);
    h.host.words(464, &[0]);
    let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
    h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
    h.host.memory[488..496].copy_from_slice(&samplers.to_le_bytes());
    call!(list, 28, &[2, 480]);
    call!(list, 29, &[root]);
    call!(list, 31, &[0, gpu]);
    let output_address = call!(output, 11, &[]);
    call!(list, 41, &[1, output_address]);
    call!(list, 14, &[1, 1, 1]);
    // Slide the same open table to its last 129 rows. The same nonuniform
    // shader now hits the last valid slot, a null, and two out-of-bounds
    // selectors. None of those lanes may wrap into the first table.
    call!(list, 31, &[0, gpu + u64::from(SLOTS - 129) * step]);
    call!(list, 41, &[1, output_address + u64::from(TAIL)]);
    call!(list, 14, &[1, 1, 1]);
    for (i, (table, short)) in STRIP_TABLES.into_iter().enumerate() {
        let offset = output_address + u64::from(STRIPS) + 64 * i as u64;
        call!(list, 25, &[pso]);
        call!(list, 31, &[0, gpu + u64::from(table) * step]);
        call!(list, 41, &[1, offset]);
        call!(list, 14, &[1, 1, 1]);
        // After the Load dispatch has already materialized these views,
        // update one pixel through each RTV. SampleLevel wraps (1.25, 0.5)
        // to the changed pixel, testing both addressing and cache freshness.
        for (image, x, y, marked) in [
            (strips[i][0], edge / 4, short / 2, 81.),
            (strips[i][1], short / 4, edge / 2, 137.),
        ] {
            h.host.memory[520..528].copy_from_slice(&image.to_le_bytes());
            h.host.words(528, &[u32::MAX, 0xc0, 4]);
            call!(list, 26, &[1, 512]);
            call!(dev, 20, &[image, 0, rtv]);
            h.host.words(608, &[(marked / 255f32).to_bits()]);
            h.host.words(624, &[x, y, x + 1, y + 1]);
            call!(list, 48, &[rtv, 608, 1, 624]);
            h.host.words(528, &[u32::MAX, 4, 0xc0]);
            call!(list, 26, &[1, 512]);
        }
        call!(list, 25, &[open_sample]);
        call!(list, 31, &[2, sampler_gpu]);
        call!(list, 41, &[1, offset + 32]);
        call!(list, 14, &[1, 1, 1]);
    }
    for (sample, signature, offset) in [(bounded_sample, bounded, 32), (open_sample, root, 64)] {
        call!(list, 25, &[sample]);
        call!(list, 29, &[signature]);
        call!(list, 31, &[0, gpu]);
        call!(list, 31, &[2, sampler_gpu]);
        call!(list, 41, &[1, output_address + offset]);
        call!(list, 14, &[1, 1, 1]);
    }
    h.host.memory[664..672].copy_from_slice(&rtv.to_le_bytes());
    h.host.words(672, &[28, 1, 0, 0, 6, 0]);
    call!(dev, 20, &[colors, 672, rtv]);
    h.host
        .words(704, &[0f32, 0., 6., 1., 0., 1.].map(f32::to_bits));
    h.host.words(728, &[0, 0, 6, 1]);
    call!(list, 25, &[graphics]);
    call!(list, 30, &[root]);
    call!(list, 32, &[0, gpu]);
    call!(list, 46, &[1, 664, 1, 0]);
    call!(list, 20, &[4]);
    call!(list, 21, &[1, 704]);
    call!(list, 22, &[1, 728]);
    call!(list, 12, &[3, 1, 0, 0]);
    for (target, pso) in [(gathered, gather), (status, feedback)] {
        call!(dev, 20, &[target, 672, rtv]);
        call!(list, 25, &[pso]);
        call!(list, 32, &[2, sampler_gpu]);
        call!(list, 46, &[1, 664, 1, 0]);
        call!(list, 12, &[3, 1, 0, 0]);
    }
    for (resource, initial, offset, size) in [
        (output, 8, 0, 96),
        (colors, 4, 96, 24),
        (gathered, 4, 120, 24),
        (status, 4, u64::from(STATUS), 24),
    ] {
        h.host.memory[520..528].copy_from_slice(&resource.to_le_bytes());
        h.host.words(528, &[u32::MAX, initial, 0x800]);
        call!(list, 26, &[1, 512]);
        call!(list, 15, &[result, offset, resource, 0, size]);
        if resource == output {
            let tail = u64::from(TAIL);
            call!(
                list,
                15,
                &[result, tail, output, tail, u64::from(DENSE - TAIL)]
            );
        }
    }
    h.host.words(384, &[2]);
    let size = source.len() as u32;
    h.host
        .words(896, &[1, 0, 0, 0, size, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let upload = create!(Resource12, 27, 384, 0, 896, 0xac3, 0);
    // Preserve the prefilled blocks with an empty Map read range.
    call!(upload, 8, &[0, 32, 64]);
    call!(upload, 9, &[0, 0]);
    // Both stages share one sparse sampler heap. Only comparison gathers
    // use these EQUAL rows. The ordinary shaders use the same table base.
    h.host
        .words(608, &[0x80, 3, 3, 3, 0, 1, 3, 0, 0, 0, 0, 0, 0]);
    for index in [1, 14, 19, 2044, 2045] {
        call!(dev, 22, &[608, sampler_cpu + stride * index]);
    }
    // Each shape uses its own SRV heap.
    h.host.words(384, &[1]);
    for (i, (shape, dimension, samples, layers, aspect, pso)) in shapes.into_iter().enumerate() {
        let slots = if shape == 8 { 129 + 2048 } else { 129 };
        h.host.words(352, &[0, slots, 1, 0]);
        let heap = create!(DescriptorHeap12, 14, 352);
        call!(heap, 9, &[64]);
        let start = h.host.pointer(64).map_err(js)?;
        call!(heap, 10, &[64]);
        let table = h.host.pointer(64).map_err(js)?;
        h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
        let dsv = if aspect != Color {
            h.host.words(352, &[3, 1, 0, 0]);
            let heap = create!(DescriptorHeap12, 14, 352);
            call!(heap, 9, &[64]);
            h.host.pointer(64).map_err(js)?
        } else {
            0
        };
        h.host.memory[488..496].copy_from_slice(&samplers.to_le_bytes());
        call!(list, 28, &[2, 480]);
        let null = if aspect == Stencil { 42 } else { 28 };
        h.host
            .words(744, &[null, dimension, 0x1688, 0, 0, 1, 0, 0, 0]);
        call!(dev, 18, &[0, 744, start + step]);
        let kind = match shape {
            2 | 7 => 2,
            5 => 4,
            _ => 3,
        };
        h.host.words(
            416,
            &[
                kind,
                0,
                0,
                0,
                1,
                0,
                1,
                0x10000 | layers,
                28,
                samples,
                0,
                0,
                1,
                0,
            ],
        );
        // Clear value, descriptor indices and (resource, SRV, DSV) formats.
        // D16/D24 references round up to the chosen texel. The same 0.5
        // reference falls below the D32 value.
        let views: &[(f32, &[u64], [u32; 3])] = match aspect {
            Depth => &[
                // A color plane first must not select the decoder for the
                // following depth planes in the same comparison table.
                (32768. / 65535., &[0], [56, 56, 0]),
                (32768. / 65535., &[128, 9], [53, 56, 55]),
                (32768. / 65535., &[127], [39, 41, 40]),
                (8388608. / 16777215., &[2], [44, 46, 45]),
            ],
            Stencil => &[
                (64., &[0, 128, 9], [44, 47, 45]),
                (128., &[127, 2], [19, 22, 20]),
            ],
            Color => &[
                (0.25, &[0, 128, 9], [56, 56, 0]),
                (0.5, &[127, 2], [41, 41, 0]),
            ],
        };
        for &(red, slots, [resource, srv, dsv_format]) in views {
            let oversized = shape == 8 && red == 0.5;
            // (format, upload offset, destination +X face, component routes)
            let block = match (shape, red == 0.25) {
                (6, true) => Some((80, 0, 0, 0x1688)),     // BC4 UNORM
                (10, true) => Some((81, 512, 0, 0x1688)),  // BC4 SNORM
                (10, false) => Some((84, 512, 6, 0x1681)), // BC5 SNORM, green to red
                _ => None,
            };
            if shape == 2 {
                // Single-channel R16F and dual-channel RG16F share one table.
                let format = if red == 0.25 { 54 } else { 34 };
                h.host.words(448, &[format]);
                h.host.words(744, &[format]);
            }
            if shape == 3 {
                h.host.words(448, &[resource]);
                h.host.words(744, &[srv]);
                if dsv_format != 0 {
                    h.host.words(464, &[2]);
                    h.host.words(768, &[u32::from(aspect == Stencil)]);
                    h.host.words(784, &[dsv_format, 3, 0, 0, 0, 0]);
                }
            }
            if matches!(shape, 6 | 10) {
                // Equal-size BC4 and BGRA8 cubes need independent decoding.
                let (format, _, _, routes) = block.unwrap_or((87, 0, 0, 0x1688));
                h.host.words(432, &[4, 0, 4]);
                h.host.words(448, &[format]);
                h.host.words(464, &[u32::from(block.is_none())]);
                h.host.words(744, &[format, dimension, routes]);
            }
            if shape == 5 {
                // Two local Z chains, [2, 1] and [4, 2, 1]. Only the second
                // view starts at mip 1. Write Z = 1 at different local mips.
                // Mix RGBA8 with packed RGB10A2 UNORM in the same table.
                let (layout, format, base, levels, mip) = if red == 0.25 {
                    (0x20002, 28, 0, 2, 0)
                } else {
                    (0x40008, 24, 1, 3, 2)
                };
                h.host.words(444, &[layout, format]);
                h.host.words(744, &[format]);
                h.host.words(760, &[base, levels]);
                h.host.words(784, &[format, 8, mip, 1, 1, 0]);
            } else if oversized {
                // Overlapping views cover more than 16,384² logical texels,
                // while only 680 distinct planes need atlas storage.
                h.host.words(432, &[64, 0, 64, 0x10000 | 680]);
            }
            let initial = if dsv_format != 0 {
                0x10
            } else if block.is_some() {
                0x400u32
            } else {
                4
            };
            let image = create!(Resource12, 27, 384, 0, 416, u64::from(initial), 0);
            let target_view = if shape == 5 {
                784
            } else if shape >= 7 {
                // The first SRV has one logical slice and its neighbor two.
                // Clear only the last visible slice, or the last cube's +X face.
                let count = if red == 0.25 { 1 } else { 2 };
                let layer = (count - 1) * (layers / 2);
                let (srv, target) = match shape {
                    8 if oversized => ([0, 1, 127, count], [28, 5, 0, 128, 2, 0]),
                    9 => ([0, count, 0, 0], [28, 7, layer, 1, 0, 0]),
                    _ => ([0, 1, 0, count], [28, dimension.min(5), 0, layer, 1, 0]),
                };
                h.host.words(760, &srv);
                h.host.words(784, &target);
                784
            } else {
                0
            };
            if let Some((format, offset, face, _)) = block {
                h.host.memory[800..808].copy_from_slice(&upload.to_le_bytes());
                h.host.words(808, &[1, 0, offset, 0, format, 4, 4, 1, 256]);
                h.host.memory[848..856].copy_from_slice(&image.to_le_bytes());
                h.host.words(856, &[0, 0, face, 0, 0, 0, 0, 0, 0, 0]);
                call!(list, 16, &[848, 0, 0, 0, 800, 0]);
            } else if dsv_format != 0 {
                call!(dev, 21, &[image, 784, dsv]);
                let (flags, value, stencil) = if aspect == Stencil {
                    (3, 0, red as u64)
                } else {
                    (1, u64::from(red.to_bits()), 0)
                };
                call!(list, 47, &[dsv, flags, value, stencil, 0, 0]);
            } else {
                call!(dev, 20, &[image, target_view, rtv]);
                // 0.5 quantizes to 32768 in R16_UNORM. As an R32_FLOAT
                // reference it is strictly smaller than the stored value.
                let red = if shape == 3 { 32768. / 65535. } else { red };
                h.host.words(608, &[red.to_bits(), 0, 0, 0]);
                call!(list, 48, &[rtv, 608, 0, 0]);
            }
            h.host.memory[520..528].copy_from_slice(&image.to_le_bytes());
            h.host.words(528, &[u32::MAX, initial, 0xc0]);
            call!(list, 26, &[1, 512]);
            for slot in slots {
                call!(dev, 18, &[image, 744, start + step * slot]);
            }
            if oversized {
                // Hide the single mip through the first two-slice view.
                h.host.words(780, &[1f32.to_bits()]);
                call!(dev, 18, &[image, 744, start + step * 2]);
                h.host.words(780, &[0]);
                // Overlapping views reference all 680 slices. Varying
                // both endpoints puts the logical total above 2^20.
                for layer in 0..116 {
                    h.host.words(768, &[layer, 565]);
                    call!(dev, 18, &[image, 744, start + step * u64::from(10 + layer)]);
                }
                for i in 0..2048 {
                    h.host.words(768, &[i / 32, 566 + i % 32]);
                    call!(dev, 18, &[image, 744, start + step * u64::from(129 + i)]);
                }
                // A second independent chain pushes the number of distinct
                // physical images past the native array limit before slot 127.
                let extra = native_layers.saturating_sub(680) + 1;
                h.host.words(432, &[2, 0, 1, 0x10000 | extra]);
                h.host.words(464, &[0]);
                let independent = create!(Resource12, 27, 384, 0, 416, 0xc0, 0);
                h.host.words(768, &[0, extra]);
                call!(dev, 18, &[independent, 744, start + step * 126]);
                // This view starts one slice after the clamped alias.
                h.host.words(768, &[128, 2]);
                call!(dev, 18, &[image, 744, start + step * 127]);
            }
        }
        h.host
            .words(416, &[1, 0, 0, 0, 24, 0, 1, 0x10001, 0, 1, 0, 1, 1, 0]);
        let target = create!(Resource12, 27, 384, 0, 416, 4, 0);
        call!(dev, 20, &[target, 672, rtv]);
        call!(list, 25, &[pso]);
        call!(list, 32, &[0, table]);
        call!(list, 32, &[2, sampler_gpu]);
        call!(list, 46, &[1, 664, 1, 0]);
        call!(list, 12, &[3, 1, 0, 0]);
        h.host.memory[520..528].copy_from_slice(&target.to_le_bytes());
        h.host.words(528, &[u32::MAX, 4, 0x800]);
        call!(list, 26, &[1, 512]);
        call!(list, 15, &[result, 144 + i as u64 * 24, target, 0, 24]);
    }
    call!(list, 9, &[]);
    // The live tables first exceed the compact projection after Close.
    // Two SRVs share a layer but only index 128 swaps red and green.
    h.host.words(568, &[0x1681]);
    call!(dev, 18, &[late[0], 560, cpu + step * 128]);
    h.host.words(568, &[0x1688]);
    call!(dev, 18, &[late[0], 560, cpu + step * 8]);
    // The same RTV write is visible through an unswizzled alias here and
    // through the swizzled and sRGB selectors in the first table.
    call!(dev, 18, &[late[0], 560, end - step * 128]);
    call!(dev, 18, &[0, 560, end - step * 119]);
    for (pair, (table, _)) in strips.into_iter().zip(STRIP_TABLES) {
        for (slot, texture) in [(0, pair[0]), (9, pair[1]), (127, late[0]), (128, 0)] {
            call!(
                dev,
                18,
                &[texture, 560, cpu + step * u64::from(table + slot)]
            );
        }
    }
    // R8's missing alpha maps to green, even on a clamped-out sample.
    h.host.words(560, &[61, 4, 0x1698]);
    h.host.words(588, &[1f32.to_bits()]);
    call!(dev, 18, &[late[2], 560, cpu]);
    h.host.words(588, &[0]);
    h.host.words(560, &[28, 4, 0x1688]);
    call!(dev, 18, &[0, 560, end - step]);
    // Index 9 decodes the same bytes as 8 and 128 through an sRGB SRV.
    h.host.words(560, &[29]);
    call!(dev, 18, &[late[0], 560, cpu + step * 9]);
    h.host.words(560, &[87]);
    call!(dev, 18, &[late[1], 560, cpu + step * 10]);
    h.host.words(580, &[2]);
    call!(dev, 18, &[late[1], 560, end]);
    // Unreferenced raw-buffer and cube descriptors may share this full
    // heap with the Texture2D ranges in both compute and pixel shaders.
    h.host.words(560, &[39, 1, 0x1688, 0, 0, 0, 1, 0, 1]);
    call!(dev, 18, &[upload, 560, cpu + step * 3]);
    h.host.words(560, &[28, 9, 0x1688, 0, 0, 1, 0, 0, 0]);
    call!(dev, 18, &[0, 560, cpu + step * 4]);
    h.host.words(672, &state(1, 0.));
    call!(dev, 22, &[672, sampler_cpu + stride * 16]);
    h.host.words(720, &[8f32.to_bits()]);
    call!(dev, 22, &[672, sampler_cpu + stride * 17]);
    h.host.words(716, &[1f32.to_bits(); 2]);
    call!(dev, 22, &[672, sampler_cpu + stride * 2046]);
    let mut biased = state(4, 1.5);
    biased[4] = 0.25f32.to_bits();
    biased[8] = 0.5f32.to_bits();
    h.host.words(672, &biased);
    call!(dev, 22, &[672, sampler_cpu + stride * 2047]);
    h.host.memory[608..616].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 608]);

    // Reuse both visible heaps before reading the first submission back.
    // The next dispatch touches every slot, including every sampler, in a
    // single invocation of Dispatch. The prior snapshots must stay intact.
    h.host.words(352, &[0, PAGE, 0, 0]);
    let staging = create!(DescriptorHeap12, 14, 352);
    call!(staging, 9, &[64]);
    let source = h.host.pointer(64).map_err(js)?;
    h.host.words(560, &[28, 4, 0x1688, 0, 0, 1, 0, 0, 0]);
    let textures = [late[0], strips[0][0], strips[0][1]];
    for slot in 0..PAGE {
        let texture = textures[slot as usize % textures.len()];
        call!(dev, 18, &[texture, 560, source + step * u64::from(slot)]);
    }
    for slot in (0..SLOTS).step_by(PAGE as usize) {
        let count = PAGE.min(SLOTS - slot);
        call!(
            dev,
            24,
            &[u64::from(count), cpu + step * u64::from(slot), source, 0]
        );
    }
    for slot in 0..2048 {
        h.host.words(672, &state(4, slot as f32 / 2048.));
        call!(dev, 22, &[672, sampler_cpu + stride * slot]);
    }
    let allocator = create!(CommandAllocator12, 9, 0);
    let sweep = create!(GraphicsCommandList12, 12, 0, 0, allocator, dense);
    h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
    h.host.memory[488..496].copy_from_slice(&samplers.to_le_bytes());
    h.host.memory[520..528].copy_from_slice(&output.to_le_bytes());
    h.host.words(528, &[u32::MAX, 0x800, 8]);
    call!(sweep, 26, &[1, 512]);
    call!(sweep, 28, &[2, 480]);
    call!(sweep, 29, &[bounded]);
    call!(sweep, 31, &[0, gpu]);
    call!(sweep, 31, &[2, sampler_gpu]);
    call!(sweep, 41, &[1, output_address]);
    call!(sweep, 14, &[u64::from(SLOTS / 64), 1, 1]);
    h.host.words(528, &[u32::MAX, 8, 0x800]);
    call!(sweep, 26, &[1, 512]);
    call!(
        sweep,
        15,
        &[result, u64::from(DENSE), output, 0, u64::from(4 * SLOTS)]
    );
    call!(sweep, 9, &[]);
    h.host.memory[608..616].copy_from_slice(&sweep.to_le_bytes());
    call!(queue, 10, &[1, 608]);
    // Reserve the last 78 slots of the same heap for all 64 UAVs and
    // 14 constant buffers. Every lane indexes all four descriptor files.
    if all_stages {
        h.host.words(
            128,
            &[u32::from_le_bytes(*b"DXBC"), 0, 0, 0, 0, 1, 188, 1, 36],
        );
        h.host
            .words(164, &[u32::from_le_bytes(*b"RTS0"), 144, 1, 2, 24, 0, 0, 0]);
        h.host.words(196, &[0, 0, 48, 0, 0, 56, 3, 64, 1, 124]);
        h.host.words(
            236,
            &[
                0,
                SLOTS - 78,
                17,
                5,
                0,
                1,
                64,
                0,
                0,
                SLOTS - 78,
                2,
                14,
                0,
                0,
                SLOTS - 14,
                3,
                2048,
                3,
                6,
                0,
            ],
        );
        let full = create!(RootSignature12, 16, 0, 128, 188);
        let shader = include_bytes!("../support/dxil/tier_two.cs.dxil");
        let shader_address = h.map_shader(shader);
        h.host.memory[256..320].fill(0);
        h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice(&[
            full,
            shader_address,
            shader.len() as u64,
        ]));
        let pso = create!(PipelineState12, 11, 256);
        let constants = call!(upload, 11, &[]) + u64::from(CONSTANTS);
        for i in 0..14u64 {
            h.host.memory[560..568].copy_from_slice(&(constants + i * 256).to_le_bytes());
            h.host.words(568, &[256]);
            call!(dev, 17, &[560, end - step * (13 - i)]);
        }
        h.host.words(384, &[1]);
        h.host
            .words(416, &[1, 0, 0, 0, 4, 0, 1, 0x10001, 0, 1, 0, 1, 4, 0]);
        h.host.words(560, &[0, 1, 0, 0, 1, 4, 0, 0, 0]);
        let mut outputs = [0; 64];
        for (i, output) in outputs.iter_mut().enumerate() {
            *output = create!(Resource12, 27, 384, 0, 416, 8, 0);
            call!(dev, 19, &[*output, 0, 560, end - step * (77 - i as u64)]);
        }
        let allocator = create!(CommandAllocator12, 9, 0);
        let list = create!(GraphicsCommandList12, 12, 0, 0, allocator, pso);
        call!(list, 28, &[2, 480]);
        call!(list, 29, &[full]);
        call!(list, 31, &[0, gpu]);
        call!(list, 31, &[1, sampler_gpu]);
        call!(list, 14, &[1, 1, 1]);
        h.host.words(528, &[u32::MAX, 8, 0x800]);
        for (i, output) in outputs.into_iter().enumerate() {
            h.host.memory[520..528].copy_from_slice(&output.to_le_bytes());
            call!(list, 26, &[1, 512]);
            call!(
                list,
                15,
                &[result, u64::from(FILES) + i as u64 * 4, output, 0, 4]
            );
        }
        call!(list, 9, &[]);
        h.host.memory[608..616].copy_from_slice(&list.to_le_bytes());
        call!(queue, 10, &[1, 608]);
    }
    call!(result, 8, &[0, 0, 64]);
    let linear = ((129f32 / 255. + 0.055) / 1.055).powf(2.4);
    let matches = |bits: u32, expected: f32| {
        if expected == linear {
            // Hardware sRGB conversion may round differently across adapters.
            (f32::from_bits(bits) - expected).abs() < 1. / 255.
        } else {
            bits.abs_diff(expected.to_bits()) <= u32::from(expected != 0.)
        }
    };
    for (lane, (word, (index, red))) in h
        .bytes()
        .chunks_exact(4)
        .zip([
            (0, 0),
            (127, 128),
            (128, 191),
            (999_998, 0),
            (999_999, 130),
            (9, (linear * 255.).round() as u8),
        ])
        .enumerate()
    {
        let color = &h.bytes()[96 + 4 * lane..100 + 4 * lane];
        let mips = match index {
            999_998 => 0,
            999_999 => 128,
            _ => 64,
        };
        // RESINFO_RCPFLOAT returns +infinity for a null view's zero width.
        // It saturates to one in the UNORM target, while mip count stays zero.
        let inverse_width = if index == 999_999 { 32 } else { 255 };
        let expected = [red, mips, 0, inverse_width];
        if color != expected {
            return Err(js(format!(
                "Pixel SRV {index} load and dimensions returned {color:?}, expected {expected:?}"
            )));
        }
        let bits = u32::from_le_bytes(word.try_into().unwrap());
        let expected = if index == 9 {
            linear
        } else if index == 127 {
            0.5
        } else {
            red as f32 / 255.
        };
        // UNORM loads can differ by one ulp. A null descriptor returns zero.
        if !matches(bits, expected) {
            return Err(js(format!(
                "Texture SRV {index} returned {bits:#x}, expected {expected}"
            )));
        }
    }
    // Gather uses the top mip even with sampler 2046. Wrap reads 0.75, the
    // last lane reads sampler 2047's green border and 0.25 unclamped LOD bias.
    // The first descriptor is R8 and must not suppress that green channel.
    for (i, pixel) in h.bytes()[120..144].chunks_exact(4).enumerate() {
        let green = match i {
            0 => 255,
            2 => 129, // The green gather sees the original red channel.
            4 => 191,
            5 => 128,
            _ => 0,
        };
        let lod = match i {
            4 => 255, // log2(8), saturated in the UNORM target.
            5 => 64,
            _ => 0,
        };
        if pixel != [green, green, green, lod] {
            return Err(js(format!(
                "Indexed gather and LOD lane {i} returned {pixel:?}"
            )));
        }
    }
    for ((kind, array), pixels) in [
        ("1D", false),
        ("2DMS", false),
        ("3D", true),
        ("Cube", false),
        ("1DArray", true),
        ("2DArray", true),
        ("2DMSArray", true),
        ("CubeArray", true),
        ("Comparison", false),
        ("DepthComparison", false),
        ("Stencil", false),
    ]
    .into_iter()
    .zip(h.bytes()[144..].chunks_exact(24))
    {
        for (lane, (pixel, red)) in pixels
            .chunks_exact(4)
            .zip([64, 128, 64, 0, 128, 64])
            .enumerate()
        {
            if kind == "Stencil" {
                let (border, alpha) = if red == 0 { (0, 0) } else { (192, 255) };
                if pixel != [border, red, 0, alpha] {
                    return Err(js(format!(
                        "Indexed stencil lane {lane} returned {pixel:?}"
                    )));
                }
                continue;
            }
            if matches!(kind, "Comparison" | "DepthComparison") {
                let equal = if red == 64 || kind == "DepthComparison" && lane == 4 {
                    255
                } else {
                    0
                };
                if pixel != [equal, equal, equal, 255] {
                    return Err(js(format!("Indexed {kind} lane {lane} returned {pixel:?}")));
                }
                continue;
            }
            if kind == "3D" {
                // Load mip 0, level count, base depth, load mip 1.
                let expected = match red {
                    64 => [64, 128, 128, 0],
                    128 => [0, 191, 255, 128],
                    _ => [0; 4],
                };
                if pixel != expected {
                    return Err(js(format!("Indexed volume lane {lane} returned {pixel:?}")));
                }
                continue;
            }
            let present = if red == 0 { 0 } else { 255 };
            let slices = if array { red } else { 0 };
            // Load(slice=1) must miss the one-slice view. SampleLevel(cube=5)
            // must clamp to the last cube inside each SRV.
            let load = if kind == "CubeArray" && red == 128 {
                255 // BC5 SNORM green is 127 / 127.
            } else if array && red == 64 && kind != "CubeArray" || kind == "2DArray" && lane == 4 {
                0
            } else {
                red
            };
            let (green, alpha) = if matches!(kind, "2DMS" | "2DMSArray") && red != 0 {
                (96, 128) // Sample 1 has X = 6/16, and the count is 4/8.
            } else {
                (present, present)
            };
            if pixel != [load, green, slices, alpha] {
                return Err(js(format!("Indexed {kind} lane {lane} returned {pixel:?}")));
            }
        }
    }
    // Lane 4 reaches the second mip solely through the instruction clamp.
    // The null SRV on lane 3 never touches a missing tile.
    for (lane, (pixel, red)) in h.bytes()[STATUS as usize..]
        .chunks_exact(4)
        .zip([112, 128, 191, 0, 220, 129])
        .enumerate()
    {
        let expected = if tiled && lane == 0 {
            [0; 4]
        } else {
            [red, 255, 255, 255]
        };
        if pixel != expected {
            return Err(js(format!(
                "Indexed texture status lane {lane} returned {pixel:?}"
            )));
        }
    }
    // Indices 5–7 select the same texture using three sampler slots.
    // The null SRV on lane 3 ignores even a nonzero border color.
    // The same 1.5 border stays 1.5 on RGBA16F but clamps to 1 on sRGB.
    let expected = [0., 1.5, 191. / 255., 0., 220. / 255., linear, 1., linear];
    for (lane, (word, red)) in h.bytes()[32..96]
        .chunks_exact(4)
        .zip(expected.into_iter().cycle())
        .enumerate()
    {
        let bits = u32::from_le_bytes(word.try_into().unwrap());
        if !matches(bits, red) {
            return Err(js(format!(
                "Indexed sample lane {lane} returned {bits:#x}, expected {red}"
            )));
        }
    }
    for (i, (_, short)) in STRIP_TABLES.into_iter().enumerate() {
        let result = h.bytes();
        let offset = STRIPS as usize + i * 64;
        let loads = &result[offset..offset + 24];
        let samples = &result[offset + 32..offset + 64];
        for (op, bytes, reds) in [
            ("load", loads, &[17., 129., 0., 0., 0., 33.][..]),
            (
                "sample",
                samples,
                &[81., 255., 0., 0., 0., 137., 255., 137.][..],
            ),
        ] {
            for (lane, (word, red)) in bytes.chunks_exact(4).zip(reds).enumerate() {
                let bits = u32::from_le_bytes(word.try_into().unwrap());
                if !matches(bits, *red / 255.) {
                    return Err(js(format!(
                        "Mixed {edge}x{short} strip {op} lane {lane} returned {bits:#x}, expected {red}/255"
                    )));
                }
            }
        }
    }
    for (lane, (word, red)) in h.bytes()[TAIL as usize..TAIL as usize + 24]
        .chunks_exact(4)
        .zip([129., 0., 130., 0., 0., 0.])
        .enumerate()
    {
        let bits = u32::from_le_bytes(word.try_into().unwrap());
        if !matches(bits, red / 255.) {
            return Err(js(format!(
                "Rebased texture table lane {lane} returned {bits:#x}"
            )));
        }
    }
    for (index, word) in h.bytes()[DENSE as usize..FILES as usize]
        .chunks_exact(4)
        .enumerate()
    {
        let texel = [129., 17., 33.][index % PAGE as usize % 3] / 255.;
        let expected = texel + (index % 2048) as f32 / 2048.;
        let red = f32::from_le_bytes(word.try_into().unwrap());
        if red.to_bits().abs_diff(expected.to_bits()) > 1 {
            return Err(js(format!(
                "Dense SRV {index} with sampler {} returned {red}, expected {expected}",
                index % 2048
            )));
        }
    }
    if all_stages {
        for (i, word) in h.bytes()[FILES as usize..].chunks_exact(4).enumerate() {
            let texel = [129., 17., 33.][(i * 15871) % PAGE as usize % 3] / 255.;
            let border = (i * 32 + 31) as f32 / 2048.;
            let expected = (texel + border).to_bits() + (i as u32 % 14 + 1) * 256;
            let actual = u32::from_le_bytes(word.try_into().unwrap());
            if actual.abs_diff(expected) > 1 {
                return Err(js(format!(
                    "Combined heap UAV {i} returned {actual:#x}, expected {expected:#x}"
                )));
            }
        }
    }
    call!(result, 9, &[0, 0]);
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("Indexed texture dispatch performed extra readbacks"));
    }
    Ok(())
}
