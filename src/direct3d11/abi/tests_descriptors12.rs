use super::*;

fn part(tag: [u8; 4], words: &[u32]) -> Vec<u8> {
    let size = words.len() as u32 * 4;
    let mut header = vec![u32::from_le_bytes(*b"DXBC"), 0, 0, 0, 0, 1];
    if &tag == b"SHEX" {
        header.extend([
            size + 84,
            3,
            44,
            60,
            76,
            u32::from_le_bytes(*b"ISGN"),
            8,
            0,
            8,
            u32::from_le_bytes(*b"OSGN"),
            8,
            0,
            8,
        ]);
    } else {
        header.extend([size + 44, 1, 36]);
    }
    header.extend([u32::from_le_bytes(tag), size]);
    header
        .into_iter()
        .chain(words.iter().copied())
        .flat_map(u32::to_le_bytes)
        .collect()
}

#[test]
fn sm51_guest_tables_resolve_gpu_handles_only_at_each_submission() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let mut gpu = ComputePackets::default();
        let out = h.base + 64;
        let w = memory::pointer_bytes(&h);
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let root_iid = h.store(160, &Interface::RootSignature12.iid());
        let pso_iid = h.store(176, &Interface::PipelineState12.iid());
        let hiid = h.store(192, &Interface::DescriptorHeap12.iid());
        let queue_desc = h.store(208, &2u32.to_le_bytes());
        let heap = h.store(224, &1u32.to_le_bytes());
        let fiid = h.store(244, &Interface::Fence12.iid());
        let desc = h.base + 264;
        for (off, v) in [
            (0, 1u32),
            (16, 256),
            (24, 1),
            (28, 0x10001),
            (36, 1),
            (44, 1),
            (48, 4),
        ] {
            h.store(264 + off, &v.to_le_bytes());
        }
        // u200..205 in space 9. Range ID 91 is unrelated to the physical slot.
        let rts = part(
            *b"RTS0",
            &[1, 1, 24, 0, 0, 0, 0, 0, 36, 1, 44, 1, 6, 200, 9, 0],
        );
        #[rustfmt::skip]
        let code=part(*b"SHEX",&[
            0x0005_0051,24,
            0x0700_009e,0x0031_e000,91,200,205,4,9,
            0x0400_009b,1,1,1,
            0x0a00_00a8,0x0021_e012,91,205,0x4001,0,0x4001,0,0x4001,9,
            0x0100_003e,
        ]);
        let root_code = h.store(320, &rts);
        let shader = h.store(428, &code);
        process.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! make {
            ($s:expr,$a:expr) => {{
                call!(d, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let root = make!(16, &[0, root_code, rts.len() as u64, root_iid, out]);
        let pso_desc = h.base + 912;
        for (i, v) in [root, shader, code.len() as u64].into_iter().enumerate() {
            h.store(912 + w * i, &v.to_le_bytes()[..w]);
        }
        let pso = make!(11, &[pso_desc, pso_iid, out]);
        let q = make!(8, &[queue_desc, qiid, out]);
        let allocator = make!(9, &[2, aiid, out]);
        let list = make!(12, &[0, 2, allocator, pso, liid, out]);
        let fence = make!(36, &[0, 0, fiid, out]);
        let b = make!(27, &[heap, 0, desc, 0, 0, riid, out]);
        let heap_desc = h.base + 760;
        h.store(764, &8u32.to_le_bytes());
        let staging = make!(14, &[heap_desc, hiid, out]);
        h.store(768, &1u32.to_le_bytes());
        let visible = make!(14, &[heap_desc, hiid, out]);
        let step = call!(d, 15, &[0]).unwrap();
        call!(staging, 9, &[out]).unwrap();
        let src = memory::pointer(&h, out).unwrap();
        call!(visible, 9, &[out]).unwrap();
        let dst = memory::pointer(&h, out).unwrap() + 6 * step;
        call!(visible, 10, &[out]).unwrap();
        let handle = u64::from_le_bytes(memory::read(&h, out).unwrap()) + step;
        assert!(handle > u32::MAX.into());
        let uav = h.base + 656;
        for (off, v) in [(4, 1u32), (16, 4), (20, 4)] {
            h.store(656 + off, &v.to_le_bytes());
        }
        call!(d, 19, &[b, 0, uav, src]).unwrap();
        let heaps = h.store(704, &visible.to_le_bytes());
        let lists = h.store(712, &list.to_le_bytes());
        call!(list, 29, &[root]).unwrap();
        call!(list, 28, &[1, heaps]).unwrap();
        let words = if w == 4 {
            vec![list, 0, handle as u32 as u64, handle >> 32]
        } else {
            vec![list, 0, handle]
        };
        let f = frame(&mut h, 800, &words, None);
        let result = ready(process.invoke_frame(&mut h, &mut gpu, 31, f)).unwrap();
        assert_eq!(result.x86_stack_argument_bytes, if w == 4 { 16 } else { 0 });
        call!(list, 14, &[1, 1, 1]).unwrap();
        call!(list, 9, &[]).unwrap();
        // The uninitialized volatile range remains legal until execution.
        assert_eq!(call!(q, 10, &[1, lists]), Err(Error::INVALID_ARGUMENT));
        call!(d, 24, &[1, dst, src, 0]).unwrap();
        call!(q, 15, &[fence, 1]).unwrap();
        call!(q, 10, &[1, lists]).unwrap();
        assert!(gpu.0.is_empty());
        h.store(664, &4u64.to_le_bytes());
        call!(d, 19, &[b, 0, uav, src]).unwrap();
        let from = h.store(720, &src.to_le_bytes());
        let to = h.store(728, &dst.to_le_bytes());
        call!(d, 23, &[1, to, 0, 1, from, 0, 0]).unwrap();
        assert_eq!(
            call!(d, 24, &[1, src, dst, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(fence, 10, &[1]).unwrap();
        assert_eq!(gpu.0, [(0, 16, false)]);
        call!(q, 10, &[1, lists]).unwrap();
        assert_eq!(gpu.0, [(0, 16, false), (16, 16, false)]);
    }
}
