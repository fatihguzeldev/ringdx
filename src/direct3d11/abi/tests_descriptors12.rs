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
    for (width, unbounded) in [PointerWidth::Bits32, PointerWidth::Bits64]
        .into_iter()
        .flat_map(|w| [(w, false), (w, true)])
    {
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
        // Both signatures select u205 at table offset five in space 9.
        // In the second case neither root nor shader declares a length.
        #[rustfmt::skip]
        let (rts, code) = if unbounded {
            (part(*b"RTS0", &[1, 1, 24, 0, 0, 0, 0, 0, 36, 1, 44, 1, u32::MAX, 205, 9, 5]),
             part(*b"SHEX", &[
                0x0005_0051,35,
                0x0700_009e,0x0031_e000,91,205,u32::MAX,4,9,
                0x0200_005f,0x0002_0012,
                0x0200_0068,1,
                0x0400_009b,1,1,1,
                0x0400_0036,0x0010_0012,0,0x0002_000a,
                0x0d00_00a8,0x8621_e012,0x20001,91,205,0x0010_000a,0,0x4001,0,0x4001,0,0x4001,9,
                0x0100_003e,
            ]))
        } else {
            (part(*b"RTS0", &[1, 1, 24, 0, 0, 0, 0, 0, 36, 1, 44, 1, 6, 200, 9, 0]),
             part(*b"SHEX",&[
                0x0005_0051,24,
                0x0700_009e,0x0031_e000,91,200,205,4,9,
                0x0400_009b,1,1,1,
                0x0a00_00a8,0x0021_e012,91,205,0x4001,0,0x4001,0,0x4001,9,
                0x0100_003e,
            ]))
        };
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
        h.store(764, &128u32.to_le_bytes());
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
        if unbounded {
            // The visible heap has unrelated entries past the projected tail.
            // A live UAV there is not representable. Replacing it with a null
            // CBV must restore validity without re-recording the list.
            let distant = dst + 64 * step;
            call!(d, 24, &[1, distant, src, 0]).unwrap();
            assert_eq!(call!(q, 10, &[1, lists]), Err(Error::UNSUPPORTED));
            call!(d, 17, &[0, distant]).unwrap();
            call!(d, 24, &[1, dst, src, 0]).unwrap();
        } else {
            // A missing second source must leave the first destination uninitialized.
            let from = h.store(720, &src.to_le_bytes()[..w]);
            h.store(720 + w, &(src + step).to_le_bytes()[..w]);
            let to = h.store(736, &dst.to_le_bytes());
            let count = h.store(744, &2u32.to_le_bytes());
            let copy = [1, to, count, 2, from, 0, 0];
            assert_eq!(call!(d, 23, &copy), Err(Error::INVALID_ARGUMENT));
            assert_eq!(call!(q, 10, &[1, lists]), Err(Error::INVALID_ARGUMENT));
            // Repeated sources are valid, including across range boundaries.
            h.store(720 + w, &src.to_le_bytes()[..w]);
            call!(d, 23, &copy).unwrap();
        }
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

#[test]
fn guest_clear_matches_bound_uav_and_applies_mip_layer_and_element_offsets() {
    use crate::graphics::{
        Image, PixelFormat, Rect,
        modern::{Predicate, TextureSupport},
    };
    #[derive(Default)]
    struct Clears {
        buffers: u32,
        textures: u32,
    }
    impl Renderer for Clears {
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn modern_texture_support(&self, _: PixelFormat) -> TextureSupport {
            TextureSupport {
                texture_2d: true,
                typed_uav_store: true,
                mip: true,
                ..Default::default()
            }
        }
        fn clear_modern_buffer_pattern(
            &mut self,
            _: &BufferMemory,
            bytes: std::ops::Range<u32>,
            pattern: &[u32],
            _: Option<&Predicate>,
        ) -> std::result::Result<(), RenderError> {
            assert_eq!(bytes, 24..40);
            assert_eq!(pattern, [0xdeadbeef]);
            self.buffers += 1;
            Ok(())
        }
        fn clear_modern_texture_pattern_rects(
            &mut self,
            planes: &[Image],
            pattern: &[u32],
            _: Option<&Predicate>,
            rects: &[Rect],
        ) -> std::result::Result<(), RenderError> {
            assert_eq!(planes.len(), 2);
            assert_ne!(planes[0].id(), planes[1].id());
            assert_eq!((planes[0].width(), planes[0].height()), (4, 2));
            assert_eq!(pattern, [0xff00_80ff]);
            assert!(rects.is_empty());
            self.textures += 1;
            Ok(())
        }
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut gpu = Clears::default();
        let out = h.base + 64;
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let hiid = h.store(160, &Interface::DescriptorHeap12.iid());
        p.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! make {
            ($s:expr,$a:expr) => {{
                call!(d, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let queue = h.store(208, &2u32.to_le_bytes());
        let heap = h.store(224, &1u32.to_le_bytes());
        let q = make!(8, &[queue, qiid, out]);
        let alloc = make!(9, &[2, aiid, out]);
        let list = make!(12, &[0, 2, alloc, 0, liid, out]);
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
        let buffer = make!(27, &[heap, 0, desc, 8, 0, riid, out]);
        for (off, v) in [
            (0, 3u32),
            (16, 8),
            (24, 4),
            (28, 0x20003),
            (32, 28),
            (44, 0),
        ] {
            h.store(264 + off, &v.to_le_bytes());
        }
        let texture = make!(27, &[heap, 0, desc, 8, 0, riid, out]);
        let hd = h.store(328, [0u32, 2, 0, 0].map(u32::to_le_bytes).as_flattened());
        let staging = make!(14, &[hd, hiid, out]);
        h.store(336, &1u32.to_le_bytes());
        let visible = make!(14, &[hd, hiid, out]);
        call!(staging, 9, &[out]).unwrap();
        let cpu = memory::pointer(&h, out).unwrap();
        call!(visible, 9, &[out]).unwrap();
        let dst = memory::pointer(&h, out).unwrap();
        call!(visible, 10, &[out]).unwrap();
        let gpu_addr = u64::from_le_bytes(memory::read(&h, out).unwrap());
        let step = call!(d, 15, &[0]).unwrap();
        let b = h.store(
            352,
            [0u32, 1, 2, 0, 4, 8, 0, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let t = h.store(
            400,
            [28u32, 5, 1, 1, 2, 0, 0, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(d, 19, &[buffer, 0, b, cpu]).unwrap();
        call!(d, 19, &[texture, 0, t, cpu + step]).unwrap();
        call!(d, 24, &[2, dst, cpu, 0]).unwrap();
        let heaps = h.store(448, &visible.to_le_bytes());
        let lists = h.store(456, &list.to_le_bytes());
        let rect = h.store(464, [1u32, 0, 3, 1].map(u32::to_le_bytes).as_flattened());
        let floats = h.store(
            480,
            [1f32, 0.5, 0., 1.].map(f32::to_le_bytes).as_flattened(),
        );
        let ints = h.store(496, &0xdeadbeefu32.to_le_bytes());
        call!(list, 28, &[1, heaps]).unwrap();
        call!(list, 49, &[gpu_addr, cpu, buffer, ints, 1, rect]).unwrap();
        call!(
            list,
            50,
            &[gpu_addr + step, cpu + step, texture, floats, 0, 0]
        )
        .unwrap();
        let barrier = h.store(520, &2u32.to_le_bytes());
        h.store(528, &texture.to_le_bytes());
        call!(list, 26, &[1, barrier]).unwrap();
        call!(list, 9, &[]).unwrap();
        call!(q, 10, &[1, lists]).unwrap();
        assert_eq!((gpu.buffers, gpu.textures), (1, 1));
        for invalid in [
            [gpu_addr, cpu + step, buffer],
            [gpu_addr, dst, buffer],
            [gpu_addr, cpu, texture],
        ] {
            let list = make!(12, &[0, 2, alloc, 0, liid, out]);
            call!(list, 28, &[1, heaps]).unwrap();
            call!(list, 49, &[invalid[0], invalid[1], invalid[2], ints, 0, 0]).unwrap();
            assert_eq!(call!(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
    }
}
