use super::*;

#[test]
fn agility_620_distinguishes_tier_probes_from_unavailable_driver_exchanges() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let p = h.base + 128;
        let n = memory::pointer_bytes(&h);
        macro_rules! query {
            ($feature:expr,$len:expr) => {
                ready(process.invoke(&mut h, &mut Backend, dev, 13, &[$feature, p, $len as u64]))
            };
        }
        for (feature, len) in [
            (60, 4),
            (61, 288),
            (63, 4),
            (67, 4),
            (68, 8),
            (70, 8),
            (71, 12),
            (73, 4),
            (79, 4),
        ] {
            h.store(128, &[0xaa; 289]);
            assert_eq!(query!(feature, len - 1), Err(Error::INVALID_ARGUMENT));
            assert_eq!(h.memory[128..417], [0xaa; 289]);
            query!(feature, len).unwrap();
            assert!(h.memory[128..128 + len].iter().all(|&x| x == 0));
            assert_eq!(h.memory[128 + len], 0xaa);
        }
        query!(65, 16).unwrap();
        assert_eq!(
            h.memory[128..144],
            *[0u32, 0, 65535, 65535].map(u32::to_le_bytes).as_flattened()
        );
        for (feature, len, input) in [(59, 16, [0u32, 2]), (64, 12, [3, 29])] {
            let words = input.map(u32::to_le_bytes);
            h.store(128, &[0xff; 16]);
            h.store(128, words.as_flattened());
            query!(feature, len).unwrap();
            assert_eq!(&h.memory[128..136], words.as_flattened());
            assert!(h.memory[136..128 + len].iter().all(|&x| x == 0));
            h.store(132, &30u32.to_le_bytes());
            assert_eq!(query!(feature, len), Err(Error::INVALID_ARGUMENT));
        }
        h.store(128, &[0xaa; 24]);
        h.store(128, &0u64.to_le_bytes()[..n]);
        query!(55, n + 16).unwrap();
        assert_eq!(h.memory[128 + n..136 + n], [0xaa; 8]);
        assert_eq!(h.memory[136 + n..144 + n], [0; 8]);
        let desc = h.store(512, &[0; 80]);
        h.store(512, &3u32.to_le_bytes());
        h.store(544, &28u32.to_le_bytes());
        h.store(556, &4u32.to_le_bytes());
        h.store(128, &desc.to_le_bytes()[..n]);
        query!(55, n + 16).unwrap();
        assert_eq!(memory::pointer(&h, p).unwrap(), desc);
        assert_eq!(h.memory[128 + n..144 + n], [0; 16]);
        h.store(128, &[0xaa; 48]);
        h.store(128, &2u32.to_le_bytes());
        assert_eq!(query!(69, 16 + 4 * n), Err(Error::UNSUPPORTED));
        assert_eq!(h.memory[132..176], [0xaa; 44]);
    }
}

#[test]
fn device_queries_preserve_padding_and_report_only_qualified_contracts() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let p = h.base + 128;
        macro_rules! query {
            ($feature:expr,$len:expr) => {
                ready(process.invoke(&mut h, &mut Backend, dev, 13, &[$feature, p, $len]))
            };
        }
        for (feature, len) in [(27, 12), (30, 20), (32, 8), (53, 16)] {
            h.store(128, &[0xa5; 24]);
            assert_eq!(query!(feature, len - 1), Err(Error::INVALID_ARGUMENT));
            assert_eq!(memory::read::<24>(&h, p).unwrap(), [0xa5; 24]);
            assert_eq!(query!(feature, len), Ok(0));
            let data = memory::read::<24>(&h, p).unwrap();
            assert!(data[..len as usize].iter().all(|&v| v == 0));
            assert_eq!(data[len as usize], 0xa5);
        }
        h.store(128, &0x69u32.to_le_bytes());
        assert_eq!(query!(7, 4), Err(Error::UNSUPPORTED));
        assert_eq!(memory::read::<4>(&h, p).unwrap(), 0x69u32.to_le_bytes());
        assert_eq!(query!(50, 4), Ok(0));
        assert_eq!(memory::read::<4>(&h, p).unwrap(), [0; 4]);
        h.store(128, &28u32.to_le_bytes());
        assert_eq!(query!(3, 12), Ok(0));
        let data = memory::read::<12>(&h, p).unwrap();
        assert_eq!(memory::at_u32(&data, 0), 28);
        assert_ne!(memory::at_u32(&data, 4) & 0x4000, 0);
        for (format, roles) in [
            (27u32, 0x10_0060),
            (90, 0x10_0060),
            (39, 0x10_1030),
            (70, 0),
        ] {
            h.store(128, &format.to_le_bytes());
            assert_eq!(query!(3, 12), Ok(0));
            let data = memory::read::<12>(&h, p).unwrap();
            assert_eq!(memory::at_u32(&data, 4), roles);
            assert_eq!(memory::at_u32(&data, 8), 0);
        }
        for (format, count) in [(27u32, 1), (39, 1), (44, 1), (46, 0), (70, 0)] {
            let words = [format, 4, 0, u32::MAX].map(u32::to_le_bytes);
            h.store(128, words.as_flattened());
            assert_eq!(query!(4, 16), Ok(0));
            assert_eq!(
                memory::at_u32(&memory::read::<16>(&h, p).unwrap(), 12),
                count
            );
        }
        for (dimension, supported) in [(2, 0), (3, 1), (4, 1)] {
            let words = [27u32, dimension, 1, 0, 0, 1, 1, u32::MAX].map(u32::to_le_bytes);
            h.store(128, words.as_flattened());
            assert_eq!(query!(51, 32), Ok(0));
            assert_eq!(
                memory::at_u32(&memory::read::<32>(&h, p).unwrap(), 28),
                supported
            );
        }
        h.store(128, &[45, 0, 0, 0, 0xa5, 0xa5, 0xa5, 0xa5]);
        assert_eq!(query!(5, 8), Ok(0));
        assert_eq!(memory::read::<4>(&h, p + 4).unwrap(), [2, 0xa5, 0xa5, 0xa5]);

        let bytes = memory::pointer_bytes(&h);
        let levels = h.store(208, &[0, 0xc2, 0, 0, 0, 0xb0, 0, 0]);
        h.store(128, &[0xa5; 24]);
        h.store(128, &2u32.to_le_bytes());
        h.store(128 + bytes, &levels.to_le_bytes()[..bytes]);
        let len = 3 * bytes as u64;
        assert_eq!(query!(2, len), Ok(0));
        let data = memory::read::<24>(&h, p).unwrap();
        assert_eq!(memory::at_u32(&data, bytes * 2), 0);
        assert_eq!(data[bytes * 2 + 4], 0xa5);
        h.store(208, &[0xff; 4]);
        assert_eq!(query!(2, len), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::read::<24>(&h, p).unwrap(), data);
        assert_eq!(query!(u64::MAX, 4), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn copyable_footprints_keep_64_bit_offsets_and_exclude_final_padding() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let desc = h.store(128, &[0; 56]);
        for (off, n) in [
            (0, 3u32),
            (16, 5),
            (24, 3),
            (28, 0x20001),
            (32, 28),
            (36, 1),
        ] {
            h.store(128 + off, &n.to_le_bytes());
        }
        let layouts = h.store(256, &[0xa5; 128]);
        let base = 1u64 << 40;
        let mut args = [
            desc,
            0,
            2,
            base,
            layouts,
            layouts + 64,
            layouts + 72,
            layouts + 88,
        ];
        assert_eq!(
            ready(process.invoke(&mut h, &mut Backend, dev, 38, &args)),
            Ok(0)
        );
        let bytes = memory::read::<96>(&h, layouts).unwrap();
        let wide =
            |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        assert_eq!(
            [wide(0), wide(32), wide(72), wide(80), wide(88)],
            [base, base + 1024, 20, 8, 1032]
        );
        assert_eq!(memory::at_u32(&bytes, 24), 256);
        assert_eq!(&bytes[28..32], &[0xa5; 4]);
        assert_eq!(wide(64), 3 + (1 << 32));
        h.store(160, &27u32.to_le_bytes());
        ready(process.invoke(&mut h, &mut Backend, dev, 38, &args)).unwrap();
        let mut bytes = bytes;
        for start in [8, 40] {
            bytes[start..start + 4].copy_from_slice(&27u32.to_le_bytes());
        }
        assert_eq!(memory::read::<96>(&h, layouts).unwrap(), bytes);
        args[2] = 3;
        assert_eq!(
            ready(process.invoke(&mut h, &mut Backend, dev, 38, &args)),
            Ok(0)
        );
        assert_eq!(memory::read::<8>(&h, layouts + 88).unwrap(), [255; 8]);
        assert_eq!(memory::read::<88>(&h, layouts).unwrap(), bytes[..88]);
    }
}

#[test]
fn depth_stencil_footprints_cross_the_last_depth_mip_into_the_first_stencil_layer() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let desc = h.store(128, &[0; 64]);
        let layout = h.base + 256;
        for (off, n) in [(0, 3u32), (16, 5), (24, 3), (28, 0x20002), (36, 1), (48, 2)] {
            h.store(128 + off, &n.to_le_bytes());
        }
        for (slot, format) in [(38, 19u32), (72, 20), (38, 44), (72, 45)] {
            h.store(160, &format.to_le_bytes());
            let args = [
                desc,
                3,
                2,
                1024,
                layout,
                layout + 64,
                layout + 72,
                layout + 88,
            ];
            ready(process.invoke(&mut h, &mut Backend, dev, slot, &args)).unwrap();
            let bytes = memory::read::<96>(&h, layout).unwrap();
            let wide = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            let plane = |base: usize| [8, 12, 16, 20, 24].map(|i| memory::at_u32(&bytes, base + i));
            assert_eq!(plane(0), [39, 2, 1, 1, 512]);
            assert_eq!(plane(32), [60, 5, 3, 1, 512]);
            assert_eq!(
                [wide(0), wide(32), wide(72), wide(80), wide(88)],
                [1024, 1536, 8, 5, 1541]
            );
            assert_eq!(wide(64), 1 + (3 << 32));
        }
    }
}

#[test]
fn sdk_selection_and_query_version_are_independent_of_device_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let output = h.base + 8;
        let class = h.store(
            32,
            &[
                202, 106, 218, 124, 62, 160, 200, 73, 148, 88, 3, 52, 210, 14, 7, 206,
            ],
        );
        let sdk_iid = h.store(48, &Interface::SdkConfiguration12_1.iid());
        let factory_iid = h.store(64, &Interface::DeviceFactory12.iid());
        let iid = h.store(80, &Interface::Device12_16.iid());
        let path = h.store(96, b"./\0");
        let data = h.base + 112;
        let f = frame(&mut h, 800, &[class, sdk_iid, output], None);
        let result =
            ready(process.invoke_export(&mut h, &mut Backend, Export::D3D12GetInterface, f))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let sdk = memory::pointer(&h, output).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        for version in [0, 612, 621, 722] {
            assert_eq!(call!(sdk, 3, &[version, path]), Err(Error::UNSUPPORTED));
        }
        assert_eq!(call!(sdk, 4, &[620, path, iid, output]), Err(NO_INTERFACE));
        assert_eq!(memory::pointer(&h, output).unwrap(), sdk);
        assert_eq!(call!(sdk, 3, &[620, path]), Ok(0));
        assert_eq!(call!(sdk, 4, &[618, path, factory_iid, output]), Ok(0));
        let old = memory::pointer(&h, output).unwrap();
        assert_eq!(call!(old, 9, &[0, 0xb000, iid, 0]), Err(NO_INTERFACE));
        process
            .bind_d3d12_device(&mut h, &Backend, 0, output)
            .unwrap();
        let dev = memory::pointer(&h, output).unwrap();
        call!(dev, 0, &[iid, output]).unwrap();
        let extended = memory::pointer(&h, output).unwrap();
        assert_eq!(
            h.interface(dev).unwrap().id,
            h.interface(extended).unwrap().id
        );
        let mut format = None;
        for version in [618, 620, 722, 619] {
            h.store(112, &[0xaa; 16]);
            h.store(112, &28u32.to_le_bytes());
            let f = frame(&mut h, 800, &[extended, 3, data, 12, version], None);
            let result = ready(process.invoke_frame(&mut h, &mut Backend, 103, f)).unwrap();
            assert_eq!(result.value, ReturnValue::HResult(0));
            if width == PointerWidth::Bits32 {
                assert_eq!(result.x86_stack_argument_bytes, 20);
            }
            let bytes = memory::read::<16>(&h, data).unwrap();
            assert_eq!(format.get_or_insert(bytes), &bytes);
            assert_ne!(memory::at_u32(&bytes, 4) & 0x4000, 0);
            assert_eq!(bytes[12..], [0xaa; 4]);
        }
        for (size, version) in [(16, 621), (16, 721), (12, 620)] {
            h.store(112, &[0xcc; 16]);
            assert_eq!(
                call!(extended, 103, &[53, data, size, version]),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(memory::read::<16>(&h, data).unwrap(), [0xcc; 16]);
        }
    }
}
