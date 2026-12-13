use super::*;
use crate::graphics::{
    BufferImageCopy, Image, PixelFormat, Rect,
    modern::{TextureAspect, TextureSupport},
};

#[derive(Default)]
struct Transfers {
    rows: Vec<(u64, BufferImageCopy)>,
    copies: Vec<(u64, u64)>,
    planes: Vec<(TextureAspect, u32, bool)>,
    buffers: Vec<[u32; 3]>,
    fills: Vec<(std::ops::Range<u32>, Vec<u32>)>,
}

impl Renderer for Transfers {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn modern_texture_support(&self, _: PixelFormat) -> TextureSupport {
        TextureSupport {
            texture_2d: true,
            texture_3d: true,
            depth_stencil: true,
            mip: true,
            ..Default::default()
        }
    }
    fn supports_depth_plane_copy(&self) -> bool {
        true
    }
    fn copy_depth_plane(
        &mut self,
        _: &BufferMemory,
        image: &Image,
        layout: BufferImageCopy,
        aspect: TextureAspect,
    ) -> std::result::Result<(), RenderError> {
        self.planes.push((
            aspect,
            layout.plane_byte_len(image, aspect).unwrap(),
            layout.to_image,
        ));
        Ok(())
    }
    fn supports_pattern_clear(&self) -> bool {
        true
    }
    fn clear_modern_buffer_pattern(
        &mut self,
        _: &BufferMemory,
        range: std::ops::Range<u32>,
        words: &[u32],
        _: Option<&crate::graphics::modern::Predicate>,
    ) -> std::result::Result<(), RenderError> {
        self.fills.push((range, words.to_vec()));
        Ok(())
    }
    fn copy_modern_buffer(
        &mut self,
        _: &BufferMemory,
        from: u32,
        _: &BufferMemory,
        to: u32,
        size: u32,
    ) -> std::result::Result<(), RenderError> {
        self.buffers.push([from, to, size]);
        Ok(())
    }
    fn copy_buffer_image(
        &mut self,
        _: &BufferMemory,
        image: &Image,
        layout: BufferImageCopy,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!((image.width(), image.height()), (8, 8));
        self.rows.push((image.id(), layout));
        Ok(())
    }
    fn copy_rect(
        &mut self,
        src: &Image,
        region: Rect,
        dst: &Image,
        x: u32,
        y: u32,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!(
            region,
            Rect {
                left: 2,
                top: 3,
                right: 6,
                bottom: 6
            }
        );
        assert_eq!([x, y], [1, 2]);
        assert_eq!(
            src.format(),
            PixelFormat::Typed(crate::graphics::TypedFormat::Rgba8Uint)
        );
        assert_eq!(src.format(), dst.format());
        self.copies.push((src.id(), dst.id()));
        Ok(())
    }
}

fn words(h: &mut Guest, start: usize, values: &[u32]) -> u64 {
    h.store(
        start,
        &values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    )
}

#[test]
fn guest_volume_copies_select_mip_and_slices_with_full_footprint_pitch() {
    for (width, batch) in [PointerWidth::Bits32, PointerWidth::Bits64]
        .into_iter()
        .flat_map(|w| [(w, false), (w, true)])
    {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut gpu = Transfers::default();
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let qiid = h.store(96, &Interface::CommandQueue12.iid());
        let aiid = h.store(112, &Interface::CommandAllocator12.iid());
        let liid = h.store(128, &Interface::GraphicsCommandList12_12.iid());
        let riid = h.store(144, &Interface::Resource12.iid());
        let queue_desc = h.base + 160;
        let default = words(&mut h, 176, &[1]);
        let upload = words(&mut h, 200, &[2]);
        let readback = words(&mut h, 224, &[3]);
        let buffer = words(&mut h, 248, &[1, 0, 0, 0, 6428, 0, 1, 0x10001, 0, 1, 0, 1]);
        let texture = words(&mut h, 304, &[4, 0, 0, 0, 16, 0, 16, 0x20008, 28, 1, 0, 0]);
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
        let queue = make!(8, &[queue_desc, qiid, out]);
        let allocator = make!(9, &[0, aiid, out]);
        let list = make!(12, &[0, 0, allocator, 0, liid, out]);
        let input = make!(27, &[upload, 0, buffer, 0xac3, 0, riid, out]);
        let output = make!(27, &[readback, 0, buffer, 0x400, 0, riid, out]);
        // UNORM footprint -> TYPELESS source -> UINT destination -> UNORM footprint.
        words(&mut h, 336, &[27]);
        let src = make!(27, &[default, 0, texture, 0x400, 0, riid, out]);
        words(&mut h, 336, &[30]);
        let dst = make!(27, &[default, 0, texture, 0x400, 0, riid, out]);
        let n = memory::pointer_bytes(&h);
        let mut location = |start: usize, resource: u64, is_linear: bool| {
            let address = h.store(start, &resource.to_le_bytes()[..n]);
            words(&mut h, start + n, &[u32::from(is_linear)]);
            if is_linear {
                words(&mut h, start + 2 * n, &[512, 0, 28, 7, 6, 4, 256]);
            } else {
                words(&mut h, start + 2 * n, &[1]);
            }
            address
        };
        let from = location(368, input, true);
        let to = location(416, output, true);
        let a = location(464, src, false);
        let b = location(512, dst, false);
        let src_box = words(&mut h, 560, &[1, 1, 1, 5, 4, 3]);
        let middle_box = words(&mut h, 584, &[2, 3, 2, 6, 6, 4]);
        let dst_box = words(&mut h, 608, &[1, 2, 1, 5, 5, 3]);
        let barrier = h.base + 632;
        words(&mut h, 640 + n, &[1, 0x400, 0x800]);
        // Exercise the same subresources and boxes through all three
        // D3D12_TEXTURE_COPY_DESC layouts. Overwrite guest arrays each time.
        macro_rules! region {
            ($kind:expr,$d:expr,$s:expr,$texture:expr,$buffer:expr,$xyz:expr,$box:expr) => {{
                let [x, y, z] = $xyz;
                if batch {
                    let desc = words(&mut h, 720, &[$kind, 1]);
                    let regions = words(&mut h, 800, &[x, y, z]);
                    h.store(728, &regions.to_le_bytes()[..n]);
                    h.store(800 + 12usize.next_multiple_of(n), &$box.to_le_bytes()[..n]);
                    if $kind == 0 {
                        h.store(736, &dst.to_le_bytes()[..n]);
                        words(&mut h, 736 + n, &[1]);
                        h.store(736 + 2 * n, &src.to_le_bytes()[..n]);
                        words(&mut h, 736 + 3 * n, &[1]);
                    } else {
                        h.store(736, &$buffer.to_le_bytes()[..n]);
                        h.store(736 + n, &$texture.to_le_bytes()[..n]);
                        words(&mut h, 736 + 2 * n, &[1]);
                        words(
                            &mut h,
                            736 + (2 * n + 4).next_multiple_of(8),
                            &[512, 0, 28, 7, 6, 4, 256],
                        );
                    }
                    call!(list, 89, &[1, desc]).unwrap();
                } else {
                    call!(list, 16, &[$d, x.into(), y.into(), z.into(), $s, $box]).unwrap();
                }
            }};
        }
        region!(1, a, from, src, input, [2, 3, 2], src_box);
        h.store(640, &src.to_le_bytes()[..n]);
        call!(list, 26, &[1, barrier]).unwrap();
        region!(0, b, a, src, input, [1, 2, 1], middle_box);
        h.store(640, &dst.to_le_bytes()[..n]);
        call!(list, 26, &[1, barrier]).unwrap();
        region!(2, to, b, dst, output, [1, 2, 1], dst_box);
        call!(list, 9, &[]).unwrap();
        let lists = h.store(680, &list.to_le_bytes()[..n]);
        call!(queue, 10, &[1, lists]).unwrap();
        assert_eq!(
            gpu.rows
                .iter()
                .map(|(_, l)| (l.offset, l.pitch, l.to_image))
                .collect::<Vec<_>>(),
            [
                (2308, 256, true),
                (3844, 256, true),
                (2564, 256, false),
                (4100, 256, false)
            ]
        );
        assert_eq!(
            gpu.copies,
            [
                (gpu.rows[0].0, gpu.rows[2].0),
                (gpu.rows[1].0, gpu.rows[3].0)
            ]
        );
        assert_ne!(gpu.rows[0].0, gpu.rows[1].0);
        if batch {
            let image = make!(27, &[default, 0, texture, 0x400, 0, riid, out]);
            let clear = h.store(720, &image.to_le_bytes()[..n]);
            words(&mut h, 720 + n, &[u32::MAX, 255, 0, 0, 255, 0]);
            h.store(744 + n, &middle_box.to_le_bytes()[..n]);
            let invalid = make!(12, &[0, 0, allocator, 0, liid, out]);
            call!(invalid, 96, &[1, clear]).unwrap();
            assert_eq!(call!(invalid, 9, &[]), Err(Error::INVALID_ARGUMENT));
            words(&mut h, 720 + n, &[1]);
            let clear_list = make!(12, &[0, 0, allocator, 0, liid, out]);
            call!(clear_list, 96, &[1, clear]).unwrap();
            call!(clear_list, 9, &[]).unwrap();
            h.store(720, &[0; 48]);
            h.store(680, &clear_list.to_le_bytes()[..n]);
            call!(queue, 10, &[1, lists]).unwrap();
            assert_eq!(
                gpu.fills,
                [(0..768, vec![0xff0000ff]), (0..768, vec![0xff0000ff])]
            );
            assert_eq!(gpu.rows.len(), 6);
            for (_, row) in &gpu.rows[4..] {
                assert_eq!(
                    row.region,
                    Rect {
                        left: 2,
                        top: 3,
                        right: 6,
                        bottom: 6
                    }
                );
            }
        }
        let unrelated = make!(12, &[0, 0, allocator, 0, liid, out]);
        words(&mut h, 368 + 2 * n + 8, &[87]);
        call!(unrelated, 16, &[a, 2, 3, 2, from, src_box]).unwrap();
        assert_eq!(call!(unrelated, 9, &[]), Err(Error::INVALID_ARGUMENT));
        words(&mut h, 368 + 2 * n + 8, &[28]);
        let invalid = make!(12, &[0, 0, allocator, 0, liid, out]);
        call!(invalid, 16, &[a, 2, 3, 3, from, src_box]).unwrap();
        assert_eq!(call!(invalid, 9, &[]), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn guest_depth_planes_obey_footprint_formats_and_final_row_lengths() {
    use TextureAspect::{Depth, Stencil};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut gpu = Transfers::default();
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let n = memory::pointer_bytes(&h);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! make {
            ($iid:ident,$s:expr,$($arg:expr),*) => {{
                let iid = h.store(96, &Interface::$iid.iid());
                call!(d, $s, &[$($arg,)*iid,out]).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let queue_desc = h.base + 160;
        let queue = make!(CommandQueue12, 8, queue_desc);
        let allocator = make!(CommandAllocator12, 9, 0);
        let list = make!(GraphicsCommandList12, 12, 0, 0, allocator, 0);
        let default = words(&mut h, 176, &[1]);
        let upload = words(&mut h, 200, &[2]);
        let readback = words(&mut h, 224, &[3]);
        let buffer = words(&mut h, 248, &[1, 0, 0, 0, 1539, 0, 1, 0x10001, 0, 1, 0, 1]);
        let texture = words(&mut h, 304, &[3, 0, 0, 0, 3, 0, 2, 0x10001, 44, 1, 0, 0, 2]);
        let input = make!(Resource12, 27, upload, 0, buffer, 0xac3, 0);
        let output = make!(Resource12, 27, readback, 0, buffer, 0x400, 0);
        let target = make!(Resource12, 27, default, 0, texture, 0x10, 0);
        let surface = h.store(368, &target.to_le_bytes()[..n]);
        let barrier = h.base + 520;
        h.store(528, &target.to_le_bytes()[..n]);
        // Validate both nullable whole-resource discard and the pointer-width
        // dependent rectangle/subresource structure before either upload.
        call!(list, 51, &[target, 0]).unwrap();
        let rect = words(&mut h, 688, &[0, 0, 2, 2]);
        let discard = words(&mut h, 640, &[1]);
        h.store(640 + n, &rect.to_le_bytes()[..n]);
        words(&mut h, 640 + 2 * n, &[1, 1]);
        call!(list, 51, &[target, discard]).unwrap();
        words(&mut h, 528 + n, &[u32::MAX, 0x10, 0x400]);
        call!(list, 26, &[1, barrier]).unwrap();
        // The depth plane becomes a source before stencil has been uploaded.
        for (handle, upload) in [(input, true), (output, false)] {
            let linear = h.store(416, &handle.to_le_bytes()[..n]);
            words(&mut h, 416 + n, &[1]);
            for (plane, format) in [(0, 39), (1, 60)] {
                words(&mut h, 368 + 2 * n, &[plane]);
                words(
                    &mut h,
                    416 + 2 * n,
                    &[1024 * plane, 0, format, 3, 2, 1, 512],
                );
                let (dst, src) = if upload {
                    (surface, linear)
                } else {
                    (linear, surface)
                };
                call!(list, 16, &[dst, 0, 0, 0, src, 0]).unwrap();
                if upload {
                    words(&mut h, 528 + n, &[plane, 0x400, 0x800]);
                    call!(list, 26, &[1, barrier]).unwrap();
                }
            }
        }
        call!(list, 9, &[]).unwrap();
        let lists = h.store(576, &list.to_le_bytes()[..n]);
        call!(queue, 10, &[1, lists]).unwrap();
        assert_eq!(
            gpu.planes,
            [
                (Depth, 524, true),
                (Stencil, 515, true),
                (Depth, 524, false),
                (Stencil, 515, false)
            ]
        );
        let linear = h.base + 416;
        for (first, right) in [(2, 2), (1, 4)] {
            let bad = make!(GraphicsCommandList12, 12, 0, 0, allocator, 0);
            words(&mut h, 640 + 2 * n, &[first, 1]);
            words(&mut h, 696, &[right]);
            call!(bad, 51, &[target, discard]).unwrap();
            assert_eq!(call!(bad, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
        let full = words(&mut h, 592, &[0, 0, 0, 3, 2, 1]);
        for (format, offset, src_box) in [(39, 0, 0), (60, 0, full), (60, 1024, 0)] {
            let bad = make!(GraphicsCommandList12, 12, 0, 0, allocator, 0);
            words(
                &mut h,
                416 + 2 * n,
                &[
                    offset,
                    0,
                    format,
                    3,
                    2,
                    1,
                    if offset == 0 { 512 } else { 768 },
                ],
            );
            call!(bad, 16, &[linear, 0, 0, 0, surface, src_box]).unwrap();
            assert_eq!(call!(bad, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
    }
}

#[test]
fn batched_copies_snapshot_wide_arrays_and_reject_interdependent_writes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut gpu = Transfers::default();
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &gpu, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let n = memory::pointer_bytes(&h);
        let queue_desc = h.base + 128;
        let upload = words(&mut h, 160, &[2]);
        let readback = words(&mut h, 192, &[3]);
        let desc = words(&mut h, 224, &[1, 0, 0, 0, 64, 0, 1, 0x10001, 0, 1, 0, 1]);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        macro_rules! make{
            ($iid:ident,$s:expr,$($a:expr),*)=>{{
                let iid=h.store(96,&Interface::$iid.iid());
                call!(d,$s,&[$($a,)*iid,out]).unwrap();
                memory::pointer(&h,out).unwrap()
            }};
        }
        let q = make!(CommandQueue12, 8, queue_desc);
        let a = make!(CommandAllocator12, 9, 0);
        let src = make!(Resource12, 27, upload, 0, desc, 0xac3, 0);
        let dst = make!(Resource12, 27, readback, 0, desc, 0x400, 0);
        let inputs = h.store(320, &src.to_le_bytes()[..n].repeat(2));
        let outputs = h.store(336, &dst.to_le_bytes()[..n].repeat(2));
        let x = words(&mut h, 352, &[0, 0, 16, 0]);
        let y = words(&mut h, 368, &[4, 0, 4, 0]);
        let len = words(&mut h, 384, &[16, 0, 16, 0]);
        for (second, high, alias) in [(8, 0, false), (16, 1, false), (16, 0, true)] {
            let list = make!(GraphicsCommandList12_12, 12, 0, 0, a, 0);
            words(&mut h, 360, &[second, high]);
            call!(
                list,
                88,
                &[2, outputs, x, if alias { outputs } else { inputs }, y, len]
            )
            .unwrap();
            assert_eq!(call!(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
        let list = make!(GraphicsCommandList12_12, 12, 0, 0, a, 0);
        call!(list, 88, &[2, outputs, x, inputs, y, len]).unwrap();
        call!(list, 90, &[1, outputs, inputs]).unwrap();
        h.store(320, &[0xff; 80]);
        call!(list, 9, &[]).unwrap();
        let lists = h.store(400, &list.to_le_bytes()[..n]);
        call!(q, 10, &[1, lists]).unwrap();
        assert_eq!(gpu.buffers, [[4, 0, 16], [4, 16, 16], [0, 0, 64]]);
        let fills = h.store(448, &dst.to_le_bytes()[..n]);
        words(&mut h, 456, &[2, 0, 0x1234, 0, 0, 0, 0, 2, 3]);
        h.store(496, &dst.to_le_bytes()[..n]);
        words(&mut h, 504, &[48, 0, 1, 2, 3, 4, 0, 12, u32::MAX]);
        for (offset, format, width, count) in [
            (48, 66, 0, 0),
            (50, 0, 12, 1),
            (48, 0, 3, 1),
            (48, 42, 4, 1),
        ] {
            words(&mut h, 504, &[offset]);
            words(&mut h, 528, &[format, width, count]);
            let bad = make!(GraphicsCommandList12_12, 12, 0, 0, a, 0);
            call!(bad, 97, &[2, fills]).unwrap();
            assert_eq!(call!(bad, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
        words(&mut h, 528, &[7, 0, u32::MAX]);
        let fill = make!(GraphicsCommandList12_12, 12, 0, 0, a, 0);
        call!(fill, 97, &[2, fills]).unwrap();
        h.store(448, &[0; 96]);
        call!(fill, 9, &[]).unwrap();
        h.store(400, &fill.to_le_bytes()[..n]);
        call!(q, 10, &[1, lists]).unwrap();
        assert_eq!(
            gpu.fills,
            [(2..8, vec![0x12341234]), (48..60, vec![1, 2, 3])]
        );
    }
}
