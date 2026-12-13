use super::*;

#[derive(Default)]
struct Queries {
    copies: Vec<(u32, Vec<u8>)>,
    tick: u64,
}

impl Renderer for Queries {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn supports_counted_occlusion(&self) -> bool {
        true
    }
    fn supports_occlusion_predicates(&self) -> bool {
        true
    }
    fn supports_pipeline_statistics(&self) -> bool {
        true
    }
    fn timestamp_frequency(&self) -> Option<u64> {
        Some(1_000_000_000)
    }
    fn timestamp(&mut self) -> std::result::Result<crate::graphics::GpuTimestamp, RenderError> {
        let stamp = crate::graphics::GpuTimestamp::default();
        self.tick += 1;
        stamp.finish(Ok(self.tick));
        Ok(stamp)
    }
    fn copy_modern_buffer(
        &mut self,
        source: &BufferMemory,
        at: u32,
        dest: &BufferMemory,
        to: u32,
        size: u32,
    ) -> std::result::Result<(), RenderError> {
        let bytes = source.cpu_contents().unwrap();
        let range = &bytes[at as usize..(at + size) as usize];
        self.copies.push((to, range.to_vec()));
        dest.write_upload(to as usize, range)?;
        Ok(())
    }
}

#[test]
fn guest_queries_validate_pairs_resolve_and_reissue_timestamp_generations() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let mut gpu = Queries::default();
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let hiid = h.store(160, &Interface::QueryHeap12.iid());
        let queue_desc = h.base + 176;
        let heap = h.store(192, &3u32.to_le_bytes());
        let desc = h.base + 216;
        for (off, v) in [
            (0, 1u32),
            (16, 256),
            (24, 1),
            (28, 0x10001),
            (36, 1),
            (44, 1),
        ] {
            h.store(216 + off, &v.to_le_bytes());
        }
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
        let q = make!(8, &[queue_desc, qiid, out]);
        call!(q, 16, &[out]).unwrap();
        assert_eq!(
            u64::from_le_bytes(memory::read(&h, out).unwrap()),
            1_000_000_000
        );
        let allocator = make!(9, &[0, aiid, out]);
        let list = make!(12, &[0, 0, allocator, 0, liid, out]);
        let b = make!(27, &[heap, 0, desc, 0x400, 0, riid, out]);
        let query_desc = h.base + 288;
        h.store(292, &2u32.to_le_bytes());
        let occlusion = make!(39, &[query_desc, hiid, out]);
        h.store(288, &1u32.to_le_bytes());
        let timing = make!(39, &[query_desc, hiid, out]);
        call!(list, 52, &[occlusion, 0, 0]).unwrap();
        call!(list, 52, &[occlusion, 1, 1]).unwrap();
        call!(list, 11, &[0]).unwrap();
        call!(list, 53, &[occlusion, 0, 0]).unwrap();
        call!(list, 53, &[occlusion, 1, 1]).unwrap();
        call!(list, 54, &[occlusion, 0, 0, 1, b, 0]).unwrap();
        call!(list, 54, &[occlusion, 1, 1, 1, b, 8]).unwrap();
        for i in 0..2 {
            call!(list, 53, &[timing, 2, i]).unwrap();
        }
        call!(list, 54, &[timing, 2, 0, 2, b, 16]).unwrap();
        call!(list, 9, &[]).unwrap();
        let lists = h.store(320, &list.to_le_bytes());
        call!(q, 10, &[1, lists]).unwrap();
        assert_eq!(
            gpu.copies,
            [
                (0, vec![0; 8]),
                (8, vec![0; 4]),
                (12, vec![0; 4]),
                (16, 1u64.to_le_bytes().to_vec()),
                (24, 2u64.to_le_bytes().to_vec())
            ]
        );
        call!(q, 10, &[1, lists]).unwrap();
        assert_eq!(gpu.tick, 4);
        call!(list, 10, &[allocator, 0]).unwrap();
        call!(list, 52, &[occlusion, 0, 0]).unwrap();
        call!(list, 53, &[occlusion, 1, 0]).unwrap();
        assert_eq!(call!(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
    }
}
