use super::*;
use crate::graphics::{
    PixelFormat,
    modern::{Predicate, TextureSupport},
};

#[derive(Default)]
struct Output(Vec<(std::ops::Range<u32>, Vec<u32>)>);

impl Renderer for Output {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
        TextureSupport {
            texture_2d: true,
            render_target: format == PixelFormat::Abgr8888,
            ..Default::default()
        }
    }
    fn clear_modern_buffer_pattern(
        &mut self,
        b: &BufferMemory,
        range: std::ops::Range<u32>,
        pattern: &[u32],
        predicate: Option<&Predicate>,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!(b.size(), 32);
        assert!(predicate.is_none());
        self.0.push((range, pattern.to_vec()));
        Ok(())
    }
}

#[test]
fn buffer_rtv_copy_keeps_layout_weak_and_recorded_clear_keeps_storage() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut gpu = Output::default();
        let out = h.base + 64;
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let hiid = h.store(160, &Interface::DescriptorHeap12.iid());
        let queue_desc = h.base + 176;
        let heap = h.store(192, &1u32.to_le_bytes());
        let rtv_desc = h.store(216, &2u32.to_le_bytes());
        h.store(220, &2u32.to_le_bytes());
        let desc = h.base + 240;
        for (off, value) in [
            (0, 1u32),
            (16, 32),
            (24, 1),
            (28, 0x10001),
            (36, 1),
            (44, 1),
            (48, 5),
        ] {
            h.store(240 + off, &value.to_le_bytes());
        }
        let view = h.store(320, &28u32.to_le_bytes());
        h.store(324, &1u32.to_le_bytes());
        h.store(328, &2u64.to_le_bytes());
        h.store(336, &4u32.to_le_bytes());
        let color = h.store(352, &1f32.to_le_bytes());
        h.store(364, &1f32.to_le_bytes());
        let rects = h.store(368, &1u32.to_le_bytes());
        h.store(376, &3u32.to_le_bytes());
        h.store(380, &1u32.to_le_bytes());
        // Second rectangle has nonempty X but zero height.
        h.store(392, &4u32.to_le_bytes());
        p.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! create {
            ($s:expr,$a:expr) => {{
                call!(device, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let queue = create!(8, &[queue_desc, qiid, out]);
        let allocator = create!(9, &[0, aiid, out]);
        let list = create!(12, &[0, 0, allocator, 0, liid, out]);
        let rtvs = create!(14, &[rtv_desc, hiid, out]);
        let buffer = create!(27, &[heap, 0, desc, 0, 0, riid, out]);
        let returned = h.base + 448;
        call!(buffer, 10, &[returned]).unwrap();
        assert_eq!(memory::at_u32(&h.memory, 448 + 48), 5);
        call!(rtvs, 9, &[out]).unwrap();
        let base = memory::pointer(&h, out).unwrap();
        let copy = base + call!(device, 15, &[2]).unwrap();
        h.resource12_lookups.set(0);
        call!(device, 20, &[buffer, view, base]).unwrap();
        assert_eq!(h.resource12_lookups.get(), 1);
        call!(device, 24, &[1, copy, base, 2]).unwrap();
        for invalid in [1u64 << 32, 5, u32::MAX.into()] {
            h.store(328, &invalid.to_le_bytes());
            assert_eq!(
                call!(device, 20, &[buffer, view, copy]),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        assert_eq!(p.render_target12(copy).unwrap().extent(), [4, 1]);
        let handles = h.store(512, &copy.to_le_bytes());
        call!(list, 46, &[1, handles, 1, 0]).unwrap();
        call!(list, 48, &[copy, color, 2, rects]).unwrap();
        call!(buffer, 2, &[]).unwrap();
        assert!(p.render_target12(base).is_err());
        assert!(p.render_target12(copy).is_err());
        call!(rtvs, 2, &[]).unwrap();
        call!(list, 9, &[]).unwrap();
        let lists = h.store(528, &list.to_le_bytes());
        call!(queue, 10, &[1, lists]).unwrap();
        assert_eq!(gpu.0, [(12..20, vec![0xff00_00ff])]);
    }
}
