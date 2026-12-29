use super::*;

#[test]
fn heap_properties_survive_guest_release_and_placed_views_validate_padded_extents() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let factory = factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let mut process = Process::new(factory);
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let heap_iid = h.store(96, &Interface::Heap12.iid());
        let riid = h.store(112, &Interface::Resource12.iid());
        let heap = h.store(128, &65537u64.to_le_bytes());
        h.store(136, &1u32.to_le_bytes());
        h.store(168, &0xc0u32.to_le_bytes());
        let info = h.base + 176;
        let desc = h.base + 240;
        for i in 0..2 {
            for (offset, word) in [
                (0, 1u32),
                (16, 32),
                (24, 1),
                (28, 0x10001),
                (36, 1),
                (44, 1),
            ] {
                h.store(240 + i * 56 + offset, &word.to_le_bytes());
            }
        }
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let read = |h: &Guest, addr| u64::from_le_bytes(memory::read(h, addr).unwrap());
        assert_eq!(call!(dev, 25, &[info, 0, 2, desc]), Ok(info));
        assert_eq!((read(&h, info), read(&h, info + 8)), (131072, 65536));
        assert_eq!(call!(dev, 28, &[heap, heap_iid, 0]), Ok(1));
        call!(dev, 28, &[heap, heap_iid, out]).unwrap();
        let owner = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(owner, 8, &[info]), Ok(info));
        assert_eq!((read(&h, info), read(&h, info + 32)), (131072, 65536));
        for invalid in [4, 131072, u64::MAX] {
            assert_eq!(
                call!(dev, 29, &[owner, invalid, desc, 0, 0, riid, out]),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        call!(dev, 29, &[owner, 0, desc, 0, 0, riid, out]).unwrap();
        let first = memory::pointer(&h, out).unwrap();
        call!(dev, 29, &[owner, 65536, desc, 0, 0, riid, out]).unwrap();
        let second = memory::pointer(&h, out).unwrap();
        let address = call!(first, 11, &[]).unwrap();
        let list = h.store(416, &owner.to_le_bytes());
        h.store(416 + memory::pointer_bytes(&h), &first.to_le_bytes());
        // The view borrows its physical memory. Reject the entire pair.
        assert_eq!(call!(dev, 35, &[2, list]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(call!(dev, 34, &[1, list]), Ok(0));
        assert_eq!(call!(dev, 35, &[1, list]), Ok(0));
        assert_eq!(call!(dev, 35, &[1, list]), Ok(0));
        assert_eq!(call!(dev, 35, &[1, list]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(call!(first, 11, &[]), Ok(address));
        let iid = h.store(448, &Interface::Device12_3.iid());
        call!(dev, 0, &[iid, out]).unwrap();
        let extended = memory::pointer(&h, out).unwrap();
        let priority = h.store(480, &0xa0011234u32.to_le_bytes());
        assert!(call!(extended, 46, &[1, list, 0]).is_err());
        assert_eq!(call!(extended, 46, &[1, list, priority]), Ok(0));
        assert_eq!(call!(dev, 35, &[1, list]), Err(Error::INVALID_ARGUMENT));
        let fiid = h.store(464, &Interface::Fence12.iid());
        call!(dev, 36, &[3, 0, fiid, out]).unwrap();
        let fence = memory::pointer(&h, out).unwrap();
        let target = (1u64 << 39) + 9;
        for (flags, count) in [(2, 1), (0, 2)] {
            assert_eq!(
                call!(extended, 50, &[flags, count, list, fence, target]),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(call!(fence, 8, &[]), Ok(3));
            assert_eq!(call!(dev, 35, &[1, list]), Err(Error::INVALID_ARGUMENT));
        }
        let pid = process.process_id();
        let usage = || {
            adapter
                .query_video_memory_info(pid, 0, 0)
                .unwrap()
                .current_usage
        };
        assert_eq!(usage(), 0);
        adapter.set_memory_budget(131071).unwrap();
        assert_eq!(
            call!(extended, 50, &[1, 1, list, fence, target]),
            Err(Error::OUT_OF_MEMORY)
        );
        assert_eq!(call!(fence, 8, &[]), Ok(3));
        assert_eq!(usage(), 0);
        assert_eq!(call!(first, 11, &[]), Ok(address));
        adapter.set_memory_budget(131072).unwrap();
        assert_eq!(call!(extended, 50, &[1, 1, list, fence, target]), Ok(0));
        assert_eq!(usage(), 131072);
        assert_eq!(call!(first, 11, &[]), Ok(address));
        adapter.set_memory_budget(16 << 20).unwrap();
        assert_eq!(call!(fence, 8, &[]), Ok(target));
        assert_eq!(call!(owner, 2, &[]), Ok(0));
        assert_eq!(
            call!(second, 11, &[]).unwrap(),
            call!(first, 11, &[]).unwrap() + 65536
        );
        call!(first, 14, &[info, info + 20]).unwrap();
        let returned = memory::read::<24>(&h, info).unwrap();
        assert_eq!(
            [0, 4, 8, 12, 16, 20].map(|i| memory::at_u32(&returned, i)),
            [1, 0, 0, 1, 1, 0xc0]
        );
        call!(dev, 26, &[info, 1, 2]).unwrap();
        let custom = memory::read::<20>(&h, info).unwrap();
        assert_eq!(
            [0, 4, 8, 12, 16].map(|i| memory::at_u32(&custom, i)),
            [4, 2, 1, 1, 1]
        );
        for creation in [27, 28] {
            h.store(168, &0x8c0u32.to_le_bytes());
            if creation == 27 {
                call!(dev, 27, &[heap + 8, 0x800, desc, 0, 0, riid, out]).unwrap();
            } else {
                call!(dev, 28, &[heap, heap_iid, out]).unwrap();
            }
            let object = memory::pointer(&h, out).unwrap();
            h.store(416, &object.to_le_bytes());
            assert_eq!(call!(dev, 35, &[1, list]), Err(Error::INVALID_ARGUMENT));
            assert_eq!(call!(dev, 34, &[1, list]), Ok(0));
            if creation == 27 {
                call!(object, 14, &[info, info + 20]).unwrap();
                assert_eq!(
                    memory::read::<4>(&h, info + 20).unwrap(),
                    0x800u32.to_le_bytes()
                );
            }
        }
        h.store(240 + 56 + 16, &0u32.to_le_bytes());
        assert_eq!(call!(dev, 25, &[info, 0, 2, desc]), Ok(info));
        assert_eq!(read(&h, info), u64::MAX);
    }
}

#[test]
fn dedicated_texture_heaps_validate_category_clear_hints_and_live_overlap() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let heap_iid = h.store(96, &Interface::Heap12.iid());
        let riid = h.store(112, &Interface::Resource12.iid());
        let heap = h.store(128, &131072u64.to_le_bytes());
        h.store(136, &1u32.to_le_bytes());
        h.store(168, &0x84u32.to_le_bytes());
        let info = h.base + 176;
        let desc = h.base + 240;
        let clear = h.store(320, &87u32.to_le_bytes());
        for (offset, word) in [
            (0, 3u32),
            (16, 8),
            (24, 4),
            (28, 0x10001),
            (32, 28),
            (36, 1),
        ] {
            h.store(240 + offset, &word.to_le_bytes());
        }
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        for (format, dimension, kind, expected) in [
            (0u32, 1u32, 2u32, 1u32),
            (28, 3, 1, 1),
            (28, 3, 2, 0),
            (28, 2, 1, 0),
            (44, 3, 1, 1),
            (46, 3, 1, 0),
        ] {
            h.store(176, &format.to_le_bytes());
            h.store(180, &dimension.to_le_bytes());
            h.store(184, &kind.to_le_bytes());
            let input = memory::read::<28>(&h, info).unwrap();
            call!(dev, 13, &[51, info, 32]).unwrap();
            assert_eq!(memory::read::<28>(&h, info).unwrap(), input);
            assert_eq!(
                memory::read::<4>(&h, info + 28).unwrap(),
                expected.to_le_bytes()
            );
        }
        assert_eq!(call!(dev, 28, &[heap, heap_iid, 0]), Ok(1));
        call!(dev, 28, &[heap, heap_iid, out]).unwrap();
        let owner = memory::pointer(&h, out).unwrap();
        assert_eq!(
            call!(dev, 29, &[owner, 0, desc, 0, 0, riid, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        h.store(288, &1u32.to_le_bytes());
        let args = [owner, 0, desc, 0, clear, riid, out];
        h.store(272, &27u32.to_le_bytes());
        for hint in [27u32, 87] {
            h.store(320, &hint.to_le_bytes());
            assert_eq!(call!(dev, 29, &args), Err(Error::INVALID_ARGUMENT));
        }
        h.store(320, &29u32.to_le_bytes());
        call!(dev, 29, &args).unwrap();
        let typeless = memory::pointer(&h, out).unwrap();
        call!(typeless, 10, &[info]).unwrap();
        assert_eq!(
            memory::read::<4>(&h, info + 32).unwrap(),
            27u32.to_le_bytes()
        );
        call!(typeless, 2, &[]).unwrap();
        h.store(272, &28u32.to_le_bytes());
        assert_eq!(call!(dev, 29, &args), Err(Error::INVALID_ARGUMENT));
        h.store(320, &28u32.to_le_bytes());
        call!(dev, 29, &args).unwrap();
        let first = memory::pointer(&h, out).unwrap();
        call!(dev, 29, &args).unwrap();
        let alias = memory::pointer(&h, out).unwrap();
        assert_ne!(alias, first);
        assert_eq!(call!(alias, 2, &[]), Ok(0));
        assert_eq!(call!(first, 2, &[]), Ok(0));
        call!(dev, 29, &args).unwrap();
        let second = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(owner, 2, &[]), Ok(0));
        call!(second, 14, &[0, info]).unwrap();
        assert_eq!(memory::read::<4>(&h, info).unwrap(), 0x84u32.to_le_bytes());
        assert_eq!(call!(second, 2, &[]), Ok(0));
    }
}

#[test]
fn fixed_texture_patterns_round_trip_through_all_three_guest_allocations() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let heap_iid = h.store(96, &Interface::Heap12.iid());
        let riid = h.store(112, &Interface::Resource12.iid());
        let heap = h.store(128, &4194304u64.to_le_bytes());
        h.store(136, &1u32.to_le_bytes());
        h.store(160, &4194304u64.to_le_bytes());
        h.store(168, &0x84u32.to_le_bytes());
        let info = h.base + 176;
        let desc = h.base + 240;
        for (offset, word) in [
            (0, 3u32),
            (16, 128),
            (24, 128),
            (28, 0x10001),
            (32, 28),
            (36, 4),
            (48, 1),
        ] {
            h.store(240 + offset, &word.to_le_bytes());
        }
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(dev, 28, &[heap, heap_iid, out]).unwrap();
        let owner = memory::pointer(&h, out).unwrap();
        for (format, quality) in [(28u32, u32::MAX), (28, u32::MAX - 1), (27, u32::MAX)] {
            h.store(272, &format.to_le_bytes());
            h.store(280, &quality.to_le_bytes());
            h.store(284, &0u32.to_le_bytes());
            call!(dev, 25, &[info, 0, 1, desc]).unwrap();
            assert_eq!(u64::from_le_bytes(memory::read(&h, info).unwrap()), 4194304);
            for slot in [27, 29, 30] {
                if slot == 30 {
                    h.store(284, &2u32.to_le_bytes());
                    call!(dev, 30, &[desc, 0, 0, riid, out]).unwrap();
                } else {
                    let alloc = if slot == 27 { heap + 8 } else { owner };
                    call!(dev, slot, &[alloc, 0, desc, 0, 0, riid, out]).unwrap();
                }
                let texture = memory::pointer(&h, out).unwrap();
                call!(texture, 10, &[info]).unwrap();
                assert_eq!(
                    memory::read::<56>(&h, info).unwrap(),
                    memory::read::<56>(&h, desc).unwrap()
                );
                call!(texture, 2, &[]).unwrap();
            }
        }
        h.store(280, &1u32.to_le_bytes());
        h.store(284, &0u32.to_le_bytes());
        assert_eq!(
            call!(dev, 27, &[heap + 8, 0, desc, 0, 0, riid, out]),
            Err(Error::UNSUPPORTED)
        );
        call!(dev, 25, &[info, 0, 1, desc]).unwrap();
        assert_eq!(
            u64::from_le_bytes(memory::read(&h, info).unwrap()),
            u64::MAX
        );
    }
}

#[test]
fn feedback_resources_round_trip_both_descriptors_and_allocation_offsets() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let base = memory::pointer(&h, out).unwrap();
        let iid = h.store(80, &Interface::Device12_8.iid());
        let heap_iid = h.store(96, &Interface::Heap12.iid());
        let riid = h.store(112, &Interface::Resource12_2.iid());
        let heap = h.store(128, &131072u64.to_le_bytes());
        h.store(136, &1u32.to_le_bytes());
        h.store(168, &0x44u32.to_le_bytes());
        let info = h.base + 176;
        let desc = h.base + 240;
        let details = h.base + 384;
        macro_rules! call {
            ($obj:expr, $slot:expr, $args:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $obj, $slot, $args))
            };
        }
        call!(base, 0, &[iid, out]).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let read = |h: &Guest, addr| u64::from_le_bytes(memory::read(h, addr).unwrap());
        for (index, format) in [189, 190].into_iter().enumerate() {
            let words = [
                3u32, 0, 65536, 0, 15, 0, 15, 0x40002, format, 1, 0, 0, 4, 4, 4, 1,
            ];
            h.store(240 + index * 64, &words.map(u32::to_le_bytes).concat());
        }
        assert_eq!(call!(dev, 68, &[info, 0, 2, desc, details]), Ok(info));
        assert_eq!(read(&h, info), 131072);
        assert_eq!(
            [0, 8, 16, 24, 32, 40].map(|i| read(&h, details + i)),
            [0, 65536, 65536, 65536, 65536, 65536]
        );
        call!(dev, 28, &[heap, heap_iid, out]).unwrap();
        let owner = memory::pointer(&h, out).unwrap();
        call!(dev, 69, &[heap + 8, 0, desc, 8, 0, 0, riid, out]).unwrap();
        let committed = memory::pointer(&h, out).unwrap();
        call!(dev, 70, &[owner, 65536, desc + 64, 8, 0, riid, out]).unwrap();
        let placed = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(owner, 2, &[]), Ok(0));
        for (obj, address) in [(committed, desc), (placed, desc + 64)] {
            assert_eq!(call!(obj, 16, &[info]), Ok(info));
            assert_eq!(
                memory::read::<64>(&h, info),
                memory::read::<64>(&h, address)
            );
            assert_eq!(call!(obj, 10, &[info]), Ok(info));
            assert_eq!(
                memory::read::<52>(&h, info),
                memory::read::<52>(&h, address)
            );
            assert_eq!(memory::read::<4>(&h, info + 52).unwrap(), [0; 4]);
            assert_eq!(call!(obj, 11, &[]), Ok(0));
            assert_eq!(call!(obj, 14, &[info, info + 20]), Ok(0));
            assert_eq!(call!(obj, 2, &[]), Ok(0));
        }
        h.store(292, &6u32.to_le_bytes());
        assert_eq!(
            call!(dev, 69, &[heap + 8, 0, desc, 8, 0, 0, riid, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(dev, 68, &[info, 0, 2, desc, details]).unwrap();
        assert_eq!(read(&h, info), u64::MAX);
        assert_eq!(
            call!(dev, 27, &[heap + 8, 0, desc, 8, 0, riid, out]),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}
