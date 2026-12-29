// The only host-visible operation is the final Map. Every decode, copy,
// re-encode and shader write shares a single direct command list.
async fn record_sampler_feedback(
    renderer: &mut Renderer,
) -> Result<
    (
        ringdx::direct3d11::abi::Process,
        mapped_guest::Guest,
        u64,
        u64,
    ),
    JsValue,
> {
    use ringdx::direct3d11::abi::{Interface, Process};
    const ALL: u64 = u32::MAX as u64;
    const LEVEL: &[u8] = include_bytes!("../support/dxil/write_feedback_level.cs.dxil");
    const ARRAY: &[u8] = include_bytes!("../support/dxil/write_feedback_array.cs.dxil");
    const GRAD: &[u8] = include_bytes!("../support/dxil/write_feedback_grad.cs.dxil");
    const IMPLICIT: &[u8] = include_bytes!("../support/dxil/write_feedback.ps.dxil");
    const BIAS: &[u8] = include_bytes!("../support/dxil/write_feedback_bias.ps.dxil");
    const ADDRESS: &[u8] = include_bytes!("../support/dxil/write_feedback_address.cs.dxil");
    const ANISOTROPIC: &[u8] = include_bytes!("../support/dxil/write_feedback_anisotropic.cs.dxil");
    const DISCARD: &[u8] = include_bytes!("../support/dxil/write_feedback_discard.ps.dxil");
    const TINT: &[u8] = include_bytes!("../support/dxil/tint.ps.dxil");
    let mut h = mapped_guest::Guest::new(&[], 256);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(67)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let base = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "sampler feedback ",
                    stringify!($obj),
                    " slot ",
                    stringify!($slot),
                    " line ",
                    line!()
                )))?
        };
    }
    h.host.memory[80..96].copy_from_slice(&Interface::Device12_8.iid());
    call!(base, 0, &[80, 64]);
    let dev = h.host.pointer(64).map_err(js)?;
    // OPTIONS7 is output-only. The operation probes below do not grant a tier.
    for tier in [90, 100] {
        h.host.words(128, &[10, tier]);
        if call!(dev, 13, &[32, 128, 8]) != 0 || h.host.memory[128..136] != [0; 8] {
            return Err(js(
                "D3D12 OPTIONS7 unexpectedly advertised an optional tier",
            ));
        }
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(dev,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    // Two root tables, with adjacent t0 and u0 in the first and s0 in the second.
    h.host.words(
        128,
        &[
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            168,
            1,
            36,
            u32::from_le_bytes(*b"RTS0"),
            124,
            1,
            2,
            24,
            0,
            0,
            0,
            0,
            0,
            48,
            0,
            0,
            56,
            2,
            64,
            1,
            104,
            0,
            1,
            0,
            0,
            0,
            1,
            1,
            0,
            0,
            1,
            3,
            1,
            0,
            0,
            0,
        ],
    );
    let root = create!(RootSignature12, 16, 0, 128, 168);
    let mut pipelines = [0; 9];
    let (vs, _) = modern_shader_bytes::graphics_open_textures();
    h.host.memory[1024..1024 + vs.len()].copy_from_slice(&vs);
    for (i, shader) in [
        LEVEL,
        ARRAY,
        GRAD,
        IMPLICIT,
        BIAS,
        ANISOTROPIC,
        DISCARD,
        TINT,
        ADDRESS,
    ]
    .into_iter()
    .enumerate()
    {
        let address = h.map_shader(shader);
        h.host.memory[256..944].fill(0);
        pipelines[i] = if matches!(i, 0..=2 | 5 | 8) {
            h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice(&[
                root,
                address,
                shader.len() as u64,
            ]));
            create!(PipelineState12, 11, 256)
        } else {
            h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice(&[
                root,
                1024,
                vs.len() as u64,
                address,
                shader.len() as u64,
            ]));
            h.host.words(256 + 164, &[15]);
            h.host.words(256 + 448, &[u32::MAX, 3, 1]);
            h.host.words(256 + 476, &[1]);
            let topology = if i == 7 {
                for (field, code) in [
                    (
                        1,
                        include_bytes!("../support/dxil/write_feedback.vs.dxil").as_slice(),
                    ),
                    (
                        5,
                        include_bytes!("../support/dxil/write_feedback.ds.dxil").as_slice(),
                    ),
                    (
                        7,
                        // The control points sample t0 with s0. Patch constants
                        // reuse both registers to write the third feedback cell.
                        include_bytes!("../support/dxil/feedback_patch.hs.dxil").as_slice(),
                    ),
                    (
                        9,
                        include_bytes!("../support/dxil/write_feedback.gs.dxil").as_slice(),
                    ),
                ] {
                    let ptr = h.map_shader(code);
                    let start = 256 + field * 8;
                    h.host.memory[start..start + 16]
                        .copy_from_slice(bytemuck::cast_slice(&[ptr, code.len() as u64]));
                }
                4
            } else {
                3
            };
            h.host.words(256 + 572, &[topology, 1, 28]);
            h.host.words(256 + 616, &[1]);
            create!(PipelineState12, 10, 256)
        };
    }
    h.host.memory[256..944].fill(0);
    let queue = create!(CommandQueue12, 8, 320);
    let alloc = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12_1, 12, 0, 0, alloc, pipelines[0]);
    let step = call!(dev, 15, &[0]);
    macro_rules! heap {
        ($kind:expr,$n:expr,$visible:expr) => {{
            h.host.words(352, &[$kind, $n, $visible, 0]);
            let heap = create!(DescriptorHeap12, 14, 352);
            call!(heap, 9, &[64]);
            (heap, h.host.pointer(64).map_err(js)?)
        }};
    }
    let (heap, cpu) = heap!(0, 30, 1);
    call!(heap, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    let (_, clear) = heap!(0, 1, 0);
    let (samplers, samp) = heap!(1, 7, 1);
    call!(samplers, 10, &[64]);
    let sampler = h.host.pointer(64).map_err(js)?;
    h.host
        .words(672, &[0, 3, 3, 3, 0, 1, 1, 0, 0, 0, 0, 0, 16f32.to_bits()]);
    call!(dev, 22, &[672, samp]);
    let sampler_step = call!(dev, 15, &[1]);
    h.host.words(672, &[0x55, 1, 3, 3, 0, 8]);
    call!(dev, 22, &[672, samp + sampler_step]);
    for mode in 1..=5 {
        h.host.words(672, &[0, mode, 3, 3, 0, 1]);
        call!(dev, 22, &[672, samp + (mode as u64 + 1) * sampler_step]);
    }
    let (_, rtv) = heap!(2, 1, 0);
    h.host.memory[480..496].copy_from_slice(bytemuck::cast_slice(&[heap, samplers]));
    call!(list, 28, &[2, 480]);
    call!(list, 29, &[root]);
    call!(list, 31, &[1, sampler]);
    call!(list, 30, &[root]);
    call!(list, 32, &[1, sampler]);
    macro_rules! transition {
        ($resource:expr,$from:expr,$to:expr) => {{
            h.host.memory[520..528].copy_from_slice(&$resource.to_le_bytes());
            h.host.words(528, &[u32::MAX, $from, $to]);
            call!(list, 26, &[1, 512]);
        }};
    }
    macro_rules! buffer {
        ($kind:expr,$size:expr,$state:expr) => {{
            h.host.words(384, &[$kind]);
            h.host
                .words(416, &[1, 0, 0, 0, $size, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
            create!(Resource12, 27, 384, 0, 416, $state, 0)
        }};
    }
    macro_rules! texture {
        ($side:expr,$shape:expr,$format:expr,$flags:expr,$state:expr) => {{
            let region = if $format >= 189 { 4 } else { 0 };
            h.host.words(384, &[1]);
            h.host.words(
                416,
                &[
                    3, 0, 0, 0, $side, 0, $side, $shape, $format, 1, 0, 0, $flags, region, region,
                    0,
                ],
            );
            create!(Resource12_2, 69, 384, 0, 416, $state, 0, 0)
        }};
    }
    let result = buffer!(3, 256, 0x400);
    let one_hit = buffer!(1, 16, 0x400);
    let scratch = buffer!(1, 1024, 0x400);
    let target = texture!(16, 0x10001, 28, 1, 4);
    call!(dev, 20, &[target, 0, rtv]);
    h.host.memory[640..648].copy_from_slice(&rtv.to_le_bytes());
    h.host
        .words(704, &[0f32, 0., 16., 16., 0., 1.].map(f32::to_bits));
    call!(list, 20, &[4]);
    call!(list, 21, &[1, 704]);
    call!(list, 46, &[1, 640, 1, 0]);
    // Clear values, including non-zero values for region-used, are ignored.
    h.host.words(560, &[37; 4]);
    h.host.words(576, &[0, 0, 1, 1]);
    for (i, pipeline) in [0, 1, 2, 3, 4, 0, 0, 5, 6, 7]
        .into_iter()
        .chain([8; 5])
        .enumerate()
    {
        let slot = 2 * i as u64 * step;
        let side = if i == 0 { 15 } else { 16 };
        let shape = match i {
            1 => 0x30002,
            6 => 0x50001,
            _ => 0x30001,
        };
        let format = if matches!(i, 2 | 4) { 190 } else { 189 };
        let paired = texture!(side, shape, 28, 0, 0xc0);
        let map = texture!(side, shape, format, 4, 8);
        let texture = if i == 5 { 0 } else { paired };
        if i == 1 {
            // Relative level 1 and slice 0 address absolute level 2 and slice 1.
            h.host.words(768, &[28, 5, 0x1688, 0, 1, 2, 1, 1, 0, 0]);
        } else if i == 6 {
            // Limit the SRV to the paired texture's 1x1 mip.
            h.host.words(768, &[28, 4, 0x1688, 0, 4, 1, 0, 0, 0, 0]);
        }
        call!(
            dev,
            18,
            &[paired, if matches!(i, 1 | 6) { 768 } else { 0 }, cpu + slot]
        );
        if i == 1 {
            // Each invalid replacement must preserve the live restricted SRV.
            for [mip, levels, layer, layers] in [
                [3, 1, 0, 1],
                [1, 3, 0, 1],
                [0, 0, 0, 1],
                [0, 1, 2, 1],
                [0, 1, 1, 2],
                [0, 1, 1, 0],
                [0, 1, u32::MAX, 2],
            ] {
                h.host.words(784, &[mip, levels, layer, layers]);
                if p.invoke(&mut h, renderer, dev, 18, &[paired, 768, cpu + slot])
                    .await
                    != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
                {
                    return Err(js("accepted invalid mip or array range for feedback"));
                }
            }
        }
        call!(dev, 71, &[texture, map, cpu + slot + step]);
        call!(dev, 71, &[texture, map, clear]);
        call!(list, 49, &[gpu + slot + step, clear, map, 560, 1, 576]);
        call!(list, 25, &[pipelines[pipeline]]);
        if matches!(i, 3 | 4 | 8 | 9) {
            if i == 9 {
                call!(list, 20, &[35]); // 3-control-point patch list
            }
            let x = if i == 3 { 3 } else { 9 };
            h.host.words(736, &[x, x, x + 1, x + 1]);
            call!(list, 22, &[1, 736]);
            call!(list, 32, &[0, gpu + slot]);
            call!(list, 12, &[3, 1, 0, 0]);
        } else {
            let groups = match i {
                0 => 5,
                2 => 9,
                5 => 16,
                _ => 1,
            };
            let state = match i {
                7 => 1,
                10.. => 2 + (i - 10) as u64,
                _ => 0,
            };
            call!(list, 31, &[1, sampler + state * sampler_step]);
            call!(list, 31, &[0, gpu + slot]);
            call!(list, 14, &[groups, 1, 1]);
        }
        transition!(map, 8, 0x800);
        let copy = texture!(side, shape, format, 4, 0x400);
        call!(list, 17, &[copy, map]);
        transition!(copy, 0x400, 0x2000);
        let offset = i as u64 * 16;
        if format == 189 && i != 1 {
            let decoded = buffer!(1, 16, 0x1000);
            call!(list, 64, &[decoded, 0, 0, 0, copy, ALL, 0, 62, 5]);
            if i == 0 {
                transition!(decoded, 0x1000, 0x2000);
                transition!(map, 0x800, 0x1000);
                call!(list, 64, &[map, ALL, 0, 0, decoded, 0, 0, 62, 4]);
                transition!(map, 0x1000, 0x2000);
                transition!(decoded, 0x2000, 0x1000);
                call!(list, 64, &[decoded, ALL, 0, 0, map, ALL, 0, 62, 5]);
            }
            transition!(decoded, 0x1000, 0x800);
            call!(list, 15, &[result, offset, decoded, 0, 16]);
            if i == 5 {
                call!(list, 15, &[one_hit, 0, decoded, 0, 16]);
            } else if i == 6 {
                // A single byte requesting mip 4 must cover every region.
                call!(list, 15, &[one_hit, 7, decoded, 0, 1]);
                transition!(one_hit, 0x400, 0x2000);
                let encoded = texture!(side, shape, format, 4, 0x1000);
                call!(list, 64, &[encoded, ALL, 0, 0, one_hit, 0, 0, 62, 4]);
                transition!(encoded, 0x1000, 0x2000);
                transition!(decoded, 0x800, 0x1000);
                call!(list, 64, &[decoded, ALL, 0, 0, encoded, ALL, 0, 62, 5]);
                transition!(decoded, 0x1000, 0x800);
                call!(list, 15, &[result, 240, decoded, 0, 16]);
            }
        } else {
            // Padding leaves four readable bytes in each row at mip one.
            let decoded = if i == 1 {
                texture!(4, 0x10002, 62, 0, 0x1000)
            } else {
                texture!(8, shape, 62, 0, 0x1000)
            };
            call!(list, 64, &[decoded, ALL, 0, 0, copy, ALL, 0, 62, 5]);
            if i == 2 {
                // Copy a requested region to the untouched row via a partial encode.
                h.host.words(736, &[1, 0, 2, 1]);
                transition!(decoded, 0x1000, 0x2000);
                transition!(map, 0x800, 0x1000);
                call!(list, 64, &[map, 1, 0, 1, decoded, 1, 736, 62, 4]);
                transition!(map, 0x1000, 0x2000);
                transition!(decoded, 0x2000, 0x1000);
                call!(list, 64, &[decoded, 1, 0, 0, map, 1, 0, 62, 5]);
            } else if i == 4 {
                // Decode the one live cell onto the preceding column. The
                // original cell and the padding in this row must survive.
                h.host.words(736, &[1, 1, 2, 2]);
                call!(list, 64, &[decoded, 1, 0, 1, copy, 1, 736, 62, 5]);
            }
            transition!(decoded, 0x1000, 0x800);
            h.host.memory[800..808].copy_from_slice(&scratch.to_le_bytes());
            h.host.words(808, &[1, 0, 0, 0, 62, 4, 4, 1, 256]);
            h.host.memory[848..856].copy_from_slice(&decoded.to_le_bytes());
            h.host.words(856, &[0, 0, 1]);
            call!(list, 16, &[800, 0, 0, 0, 848, 0]);
            transition!(scratch, 0x400, 0x800);
            for row in 0..4 {
                call!(list, 15, &[result, offset + 4 * row, scratch, 256 * row, 4]);
            }
            transition!(scratch, 0x800, 0x400);
        }
    }
    call!(list, 9, &[]);
    h.host.memory[608..616].copy_from_slice(&list.to_le_bytes());
    Ok((p, h, queue, result))
}

async fn verify_sampler_feedback(renderer: &mut Renderer) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let (mut p, mut h, queue, result) = record_sampler_feedback(renderer).await?;
    p.invoke(&mut h, renderer, queue, 10, &[1, 608])
        .await
        .map_err(stage("sampler feedback queue execution"))?;
    if renderer.statistics().readbacks != before {
        return Err(js("sampler feedback required internal GPU readback"));
    }
    p.invoke(&mut h, renderer, result, 8, &[0, 0, 64])
        .await
        .map_err(stage("sampler feedback readback"))?;
    let mut expected = [255u8; 256];
    expected[..2].fill(0);
    expected[16] = 2;
    expected[32..48].fill(0);
    expected[32..34].fill(255);
    expected[36] = 255;
    expected[48] = 0;
    expected[64..80].fill(0);
    expected[68..70].fill(255);
    expected[96..112].fill(4);
    // The 8x1 footprint wraps around U=1 and straddles V=0.5 at level 0.
    for cell in [4, 7, 8, 11] {
        expected[112 + cell] = 0;
    }
    // At (9,9), only the write before discard may reach the feedback map.
    expected[128 + 10] = 0;
    // Vertex, geometry, hull and domain lanes write distinct cells of the same map.
    expected[156..160].fill(0);
    // U=-5.5/16 and 21.5/16 land in different rows. Compare all 16
    // decoded cells for each address mode, including no writes for border.
    for (mode, hits) in [
        [2, 5].as_slice(), // wrap
        &[1, 6],           // mirror
        &[0, 7],           // clamp
        &[],               // border
        &[1, 7],           // mirror once
    ]
    .into_iter()
    .enumerate()
    {
        for &cell in hits {
            expected[160 + 16 * mode + cell] = 0;
        }
    }
    expected[240..].fill(4);
    if *h.bytes() != expected {
        return Err(js(format!(
            "sampler feedback decoded {:?}, expected {expected:?}",
            h.bytes()
        )));
    }
    p.invoke(&mut h, renderer, result, 9, &[0, 0])
        .await
        .map_err(stage("sampler feedback unmap"))?;
    Ok(())
}
