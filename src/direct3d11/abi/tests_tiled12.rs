use super::*;

#[test]
fn reserved_layout_and_queue_mappings_are_width_independent() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        let heap_iid = h.store(96, &Interface::Heap12.iid());
        let riid = h.store(112, &Interface::Resource12.iid());
        let qiid = h.store(128, &Interface::CommandQueue12.iid());
        let aiid = h.store(144, &Interface::CommandAllocator12.iid());
        let liid = h.store(160, &Interface::GraphicsCommandList12.iid());
        let empty = h.store(176, &[0; 16]);
        let heap_desc = h.store(192, &131072u64.to_le_bytes());
        h.store(200, &1u32.to_le_bytes());
        h.store(232, &0x44u32.to_le_bytes());
        let desc = h.base + 240;
        for (offset, word) in [
            (0, 3u32),
            (16, 256),
            (24, 128),
            (28, 0x10001),
            (32, 28),
            (36, 1),
            (44, 2),
        ] {
            h.store(240 + offset, &word.to_le_bytes());
        }
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                call!(device, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let queue = create!(8, &[empty, qiid, out]);
        let heap = create!(28, &[heap_desc, heap_iid, out]);
        assert_eq!(call!(device, 30, &[desc, 0, 0, riid, 0]), Ok(1));
        let texture = create!(30, &[desc, 0, 0, riid, out]);
        let props = h.store(320, &[0xab; 56]);
        assert_eq!(
            call!(texture, 14, &[props, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<20>(&h, props).unwrap(), [0xab; 20]);
        call!(texture, 10, &[props]).unwrap();
        assert_eq!(
            memory::read::<56>(&h, props).unwrap(),
            memory::read::<56>(&h, desc).unwrap()
        );
        let tiling = h.store(400, &[0xab; 64]);
        h.store(428, &7u32.to_le_bytes());
        call!(
            device,
            42,
            &[
                texture,
                tiling,
                tiling + 4,
                tiling + 16,
                tiling + 28,
                0,
                tiling + 32
            ]
        )
        .unwrap();
        let layout = memory::read::<48>(&h, tiling).unwrap();
        assert_eq!(
            [0, 4, 16, 20, 24, 28, 32, 36, 40, 44].map(|i| memory::at_u32(&layout, i)),
            [2, 1, 128, 128, 1, 1, 2, 0x10001, 0, 0xabababab]
        );
        let tile = h.store(464, &1u32.to_le_bytes());
        let one = h.store(480, &1u32.to_le_bytes());
        assert_eq!(
            call!(queue, 8, &[texture, 1, 0, 0, heap, 1, 0, tile, 0, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(queue, 8, &[texture, 1, 0, 0, heap, 1, 0, empty, 0, 0]).unwrap();
        call!(queue, 9, &[texture, tile, texture, empty, one, 0]).unwrap();
        assert_eq!(call!(heap, 2, &[]), Ok(0));
        call!(queue, 8, &[texture, 1, 0, 0, 0, 1, one, 0, 0, 0]).unwrap();
        // A 64-bit offset must be checked intact, even for an x86 guest.
        for (offset, word) in [(0, 1u32), (16, 65536), (24, 1), (32, 0), (44, 1)] {
            h.store(240 + offset, &word.to_le_bytes());
        }
        let props = h.store(512, &2u32.to_le_bytes());
        let upload = create!(27, &[props, 0, desc, 0xac3, 0, riid, out]);
        let allocator = create!(9, &[0, aiid, out]);
        for offset in [0, 1u64 << 32] {
            let list = create!(12, &[0, 0, allocator, 0, liid, out]);
            call!(list, 18, &[texture, empty, one, upload, offset, 2]).unwrap();
            assert_eq!(
                call!(list, 9, &[]),
                if offset == 0 {
                    Ok(0)
                } else {
                    Err(Error::INVALID_ARGUMENT)
                }
            );
        }
    }
}
