use super::*;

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
        h.store(128, &28u32.to_le_bytes());
        assert_eq!(query!(3, 12), Ok(0));
        let data = memory::read::<12>(&h, p).unwrap();
        assert_eq!(memory::at_u32(&data, 0), 28);
        assert_ne!(memory::at_u32(&data, 4) & 0x4000, 0);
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
