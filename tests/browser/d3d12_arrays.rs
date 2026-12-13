// End-to-end guest descriptor tables, including a volatile entry written only
// after Close. No test-only entry points into the shader or D3D12 internals.
async fn verify_large_srvs(renderer: &mut Renderer) -> Result<(), JsValue> {
    use modern_shader_bytes::ArrayInput::{Raw, Structured, Uint};
    use ringdx::direct3d11::abi::{Interface, Process};
    const OPEN: u32 = u32::MAX;
    for ((input, format, multiple, raster, n), separate) in [
        (Structured, 0, false, false, 1_000_000),
        (Raw, 39, false, false, OPEN),
        (Raw, 39, false, false, 129),
        (Raw, 39, true, false, OPEN),
        (Structured, 0, true, false, 1_000_000),
        (Raw, 39, true, true, OPEN),
        (Uint, 17, false, false, OPEN),
        (Uint, 17, true, false, OPEN),
        (Uint, 36, true, false, OPEN),
        (Uint, 50, true, false, OPEN),
    ]
    .into_iter()
    .map(|case| (case, false))
    .chain([((Raw, 39, false, false, 129), true)])
    {
        let before = renderer.statistics().readbacks;
        let fixed = n == 129;
        let mut source = if fixed {
            (1..=n).flat_map(|x| [x, 3 * x]).collect()
        } else {
            vec![11u32, 12, 21, 22, 31, 32, 41, 42]
        };
        // Keep the same eight-byte spacing. R8G8 starts two bytes into
        // the first word, so neither side of the view may include padding.
        let mapped = multiple && input != Raw;
        let mixed = format == 17 && multiple;
        for (index, pair) in source.chunks_exact_mut(2).enumerate() {
            let row_format = match (mixed, index) {
                (true, 1) => 36,
                (true, 2) => 50,
                _ => format,
            };
            pair[0] = match row_format {
                36 => pair[0] | (pair[1] << 16),
                50 => 0xcafe | (pair[0] << 16) | (pair[1] << 24),
                _ => continue,
            };
            pair[1] = 0xdead_beef;
        }
        if raster {
            source.extend([-1f32, -1., -1., 3., 3., -1.].map(f32::to_bits));
        }
        let src_size = source.len() as u32 * 4;
        let dst_size = if raster { 24u32 } else { 96 };
        let mut h = mapped_guest::Guest::new(bytemuck::cast_slice(&source), dst_size as usize);
        let mut p = Process::new(Factory::new(vec![AdapterDesc::new(51)]).map_err(js)?);
        p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
        let dev = h.host.pointer(64).map_err(js)?;
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, renderer, $obj, $slot, $args)
                    .await
                    .map_err(stage(concat!(
                        "large SRV ",
                        stringify!($obj),
                        " slot ",
                        stringify!($slot)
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
        const PAGE: u32 = 65536;
        const SPAN: u32 = 256 << 20;
        const LAST: u32 = SPAN - PAGE;
        let sparse = input == Raw && multiple && !raster;
        if sparse {
            call!(dev, 13, &[0, 744, 60]);
            if h.host.memory[756] < 2 {
                // D3D12_OPTIONS.TiledResourcesTier
                continue;
            }
        }
        // RTS0 1.0 contains a table at t17,space5 and a root UAV at u0.
        h.host.words(
            128,
            &[
                u32::from_le_bytes(*b"DXBC"),
                0,
                0,
                0,
                0,
                1,
                128,
                1,
                36,
                u32::from_le_bytes(*b"RTS0"),
                84,
                1,
                2,
                24,
                0,
                0,
                0,
                0,
                0,
                48,
                4,
                0,
                56,
                1,
                64,
                0,
                0,
                0,
                n,
                17,
                5,
                0,
            ],
        );
        let root = create!(RootSignature12, 16, 0, 128, 128);
        let feedback = !raster && (input == Raw || multiple && (input == Structured || mixed));
        let pso = if raster {
            let (vs, ps) = modern_shader_bytes::graphics_large_srv_arrays();
            h.host.memory[960..960 + vs.len()].copy_from_slice(&vs);
            h.host.memory[1376..1376 + ps.len()].copy_from_slice(&ps);
            // x64 D3D12_GRAPHICS_PIPELINE_STATE_DESC, no vertex stream.
            h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice::<u64, u8>(&[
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
            let pso = create!(PipelineState12, 10, 256);
            h.host.memory[256..960].fill(0);
            pso
        } else {
            let shader = if fixed {
                modern_shader_bytes::compute_fixed_srv_sum(separate)
            } else if feedback {
                modern_shader_bytes::compute_large_srv_array_status(input, n)
            } else {
                modern_shader_bytes::compute_large_srv_array(input, n)
            };
            let shader_address = h.map_shader(&shader);
            h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice::<u64, u8>(&[
                root,
                shader_address,
                shader.len() as u64,
            ]));
            create!(PipelineState12, 11, 256)
        };
        let kind = if raster { 0 } else { 2 };
        h.host.words(320, &[kind]);
        let q = create!(CommandQueue12, 8, 320);
        let alloc = create!(CommandAllocator12, 9, u64::from(kind));
        let list = create!(GraphicsCommandList12, 12, 0, u64::from(kind), alloc, pso);
        h.host.words(352, &[0, 1_000_000, 1, 0]);
        let heap = create!(DescriptorHeap12, 14, 352);
        let step = call!(dev, 15, &[0]);
        call!(heap, 9, &[64]);
        let cpu = h.host.pointer(64).map_err(js)?;
        call!(heap, 10, &[64]);
        let gpu = h.host.pointer(64).map_err(js)?;
        h.host.words(384, &[2]);
        h.host.words(
            416,
            &[1, 0, 0, 0, src_size, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0],
        );
        let src = create!(Resource12, 27, 384, 0, 416, 0xac3, 0);
        call!(src, 8, &[0, 32, 64]);
        call!(src, 9, &[0, 0]);
        h.host.words(384, &[1]);
        // Place one gathered structured SRV and the root UAV in disjoint
        // halves of a single default heap.
        let placed = if multiple && input == Structured {
            h.host
                .words(744, &[PAGE * 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0]);
            create!(Heap12, 28, 744)
        } else {
            0
        };
        let second = if multiple {
            // Populate bytes 8..24 on the GPU, before the same list reads
            // them in reverse element order through distant descriptors.
            let second = if sparse {
                // The mapped view at slot 127 follows 3.75 GiB of live raw
                // views. The last two buffers have disjoint end views, so
                // gathering their full spans would exceed 4 GiB.
                h.host.words(432, &[SPAN]);
                for index in 0..16u64 {
                    let extra = create!(Resource12, 30, 416, 0x40, 0);
                    for (j, first) in [0, SPAN / 4 - 2].into_iter().enumerate() {
                        let slot = 32 + 2 * index + j as u64;
                        let count = if index < 15 && j == 0 { SPAN / 4 } else { 2 };
                        h.host
                            .words(560, &[39, 1, 0x1688, 0, first, 0, count, 0, 1]);
                        call!(dev, 18, &[extra, 560, cpu + slot * step]);
                    }
                }
                let buffer = create!(Resource12, 30, 416, 0x400, 0);
                h.host
                    .words(744, &[PAGE, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0]);
                let tiles = create!(Heap12, 28, 744);
                h.host.words(640, &[LAST / PAGE, 0, 0, 0]);
                call!(q, 8, &[buffer, 1, 640, 0, tiles, 1, 0, 644, 0, 0]);
                buffer
            } else if placed != 0 {
                create!(Resource12, 29, placed, u64::from(PAGE), 416, 0x400, 0)
            } else {
                create!(Resource12, 27, 384, 0, 416, 0x400, 0)
            };
            let offset = if sparse { LAST + 8 } else { 8 };
            call!(list, 15, &[second, u64::from(offset), src, 0, 16]);
            h.host.memory[520..528].copy_from_slice(&second.to_le_bytes());
            h.host
                .words(528, &[u32::MAX, 0x400, if raster { 0xc0 } else { 0x40 }]);
            call!(list, 26, &[1, 512]);
            second
        } else {
            src
        };
        h.host.words(432, &[dst_size]);
        h.host.words(464, &[if raster { 1 } else { 4 }]);
        let output = if raster { 4u32 } else { 8 };
        let dst = if placed != 0 {
            create!(Resource12, 29, placed, 0, 416, u64::from(output), 0)
        } else {
            create!(Resource12, 27, 384, 0, 416, u64::from(output), 0)
        };
        h.host.words(384, &[3]);
        h.host.words(464, &[0]);
        let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
        h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
        call!(list, 28, &[1, 480]);
        if raster {
            h.host.words(640, &[2, 1, 0, 0]);
            let rtvs = create!(DescriptorHeap12, 14, 640);
            call!(rtvs, 9, &[664]);
            let rtv = h.host.pointer(664).map_err(js)?;
            h.host.words(672, &[28, 1, 0, 0, 6, 0]);
            call!(dev, 20, &[dst, 672, rtv]);
            h.host
                .words(704, &[0f32, 0., 6., 1., 0., 1.].map(f32::to_bits));
            h.host.words(728, &[0, 0, 6, 1]);
            call!(list, 30, &[root]);
            call!(list, 32, &[0, gpu]);
            call!(list, 46, &[1, 664, 1, 0]);
            call!(list, 20, &[4]);
            call!(list, 21, &[1, 704]);
            call!(list, 22, &[1, 728]);
            call!(list, 12, &[3, 1, 0, 0]);
        } else {
            call!(list, 29, &[root]);
            call!(list, 31, &[0, gpu]);
            let address = call!(dst, 11, &[]);
            call!(list, 41, &[1, address]);
            call!(list, 14, &[1, 1, 1]);
        }
        h.host.memory[520..528].copy_from_slice(&dst.to_le_bytes());
        h.host.words(528, &[u32::MAX, output, 0x800]);
        call!(list, 26, &[1, 512]);
        call!(list, 15, &[result, 0, dst, 0, u64::from(dst_size)]);
        call!(list, 9, &[]);
        let colors = if fixed {
            (0..n).map(|i| (u64::from(i), i)).collect()
        } else {
            vec![(0, 0), (127, 1), (128, 2), (999_998, 0), (999_999, 3)]
        };
        let positions = [(255, 4), (256, 5), (257, 6)];
        for (slot, element) in colors
            .into_iter()
            .chain(positions.into_iter().filter(|_| raster))
        {
            let (buffer, element) = match slot {
                999_998 => (0, 0),
                127 if sparse => (second, LAST / 8 + 2),
                127 if multiple => (second, 2),
                999_999 if multiple => (second, 1),
                _ => (src, element),
            };
            let format = match (mixed, slot) {
                (true, 127) => 36,     // R16G16_UINT
                (true, 128) => 50,     // R8G8_UINT at a half-word offset
                (true, 999_999) => 42, // R32_UINT
                _ => format,
            };
            let mapping = if raster && slot == 0 {
                // Route the first lane from .z, past the two-word view.
                // The next word in the gathered payload must stay hidden.
                0x1a82
            } else if mapped && !(mixed && slot != 0 || input == Structured && slot == 127) {
                0x1a81
            } else {
                0x1688
            };
            let (stride, count, first) = match input {
                Raw => (0, 2, 2 * element),
                Structured => (8, 1, element),
                Uint if format == 50 => (0, 1, 4 * element + 1),
                Uint if matches!(format, 36 | 42) => (0, 1, 2 * element),
                Uint => (0, 1, element),
            };
            h.host.words(
                560,
                &[
                    format,
                    1,
                    mapping,
                    0,
                    first,
                    0,
                    count,
                    stride,
                    u32::from(input == Raw),
                ],
            );
            call!(dev, 18, &[buffer, 560, cpu + slot * step]);
        }
        h.host.memory[608..616].copy_from_slice(&list.to_le_bytes());
        call!(q, 10, &[1, 608]);
        call!(result, 8, &[0, 0, 64]);
        let mut expected: [u32; 24] = [
            11, 12, 0, 0, 21, 22, 0, 0, 31, 32, 0, 0, 0, 0, 0, 0, 41, 42, 0, 0, 31, 32, 0, 0,
        ];
        if multiple {
            expected[16..18].copy_from_slice(&[11, 12]);
        }
        if input == Uint || mapped {
            // Mapped views swap R/G and force alpha. A null view still
            // returns zero in every lane, including the forced component.
            for lane in [0, 1, 2, 4, 5] {
                if mapped {
                    expected.swap(lane * 4, lane * 4 + 1);
                }
                expected[lane * 4 + 3] = 1;
            }
        }
        // The same descriptor index is used twice. Both loads must see
        // its own channel order, regardless of the preceding register.
        if mixed {
            for lane in [1, 2, 4, 5] {
                expected.swap(lane * 4, lane * 4 + 1);
            }
            expected[17] = 0;
        } else if mapped && input == Structured {
            expected[4..8].copy_from_slice(&[21, 22, 0, 0]);
        }
        if raster {
            expected[..4].copy_from_slice(&[0, 11, 0, 1]);
        } else {
            // BUFINFO returns byte lengths for raw views, element counts
            // otherwise, and zero for the null view selected by thread 3.
            for lane in [0, 1, 2, 4, 5] {
                expected[lane * 4 + 2] = if input == Raw { 8 } else { 1 };
            }
        }
        if fixed {
            let sum = n * (n + 1) / 2;
            for lane in expected.chunks_exact_mut(4) {
                lane.copy_from_slice(&[sum, 3 * sum, n, 3 * n]);
            }
        } else if feedback {
            // Dense, out-of-range and null reads never touch a missing tile.
            for lane in expected.chunks_exact_mut(4) {
                lane[3] |= 128;
            }
            if sparse {
                // An unmapped read returns zero with false status. The
                // descriptor still exists, so BUFINFO reports its range.
                expected[16..20].copy_from_slice(&[0, 0, 8, 0]);
            }
        }
        let pixels = expected.map(|x| x as u8);
        let bytes = if raster {
            pixels.as_slice()
        } else {
            bytemuck::cast_slice(&expected)
        };
        if &*h.bytes() != bytes || renderer.statistics().readbacks != before + 1 {
            return Err(js(format!(
                "Large descriptor table input={input:?} format={format} multiple={multiple} raster={raster} n={n} separate={separate} returned {:?}",
                h.bytes()
            )));
        }
        call!(result, 9, &[0, 0]);
    }
    Ok(())
}
