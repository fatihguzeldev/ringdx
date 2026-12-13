use super::*;
use crate::{direct2d as d2, graphics::PixelFormat};
use std::cell::Cell;

struct Source {
    info: d2::WicDescription,
    reads: RefCell<Vec<([u32; 4], u32)>>,
    generation: Cell<u64>,
    stale: Cell<bool>,
}
impl Source {
    fn new(size: [u32; 2], format: PixelFormat) -> Rc<Self> {
        Rc::new(Self {
            info: d2::WicDescription {
                size,
                format,
                alpha: d2::AlphaMode::Premultiplied,
            },
            reads: RefCell::default(),
            generation: Cell::default(),
            stale: Cell::default(),
        })
    }
}
impl d2::WicSource for Source {
    fn description(&self) -> d2::Result<d2::WicDescription> {
        Ok(self.info)
    }
    fn generation(&self) -> u64 {
        self.generation.get()
    }
    fn copy_pixels(&self, rect: [u32; 4], pitch: u32, output: &mut [u8]) -> d2::Result<()> {
        self.reads.borrow_mut().push((rect, pitch));
        let [l, t, r, b] = rect;
        let bytes = self.info.format.bytes_per_pixel();
        assert!(l < r && t < b && r <= self.info.size[0] && b <= self.info.size[1]);
        assert!(pitch >= (r - l) * bytes);
        assert_eq!(output.len(), (pitch * (b - t)) as usize);
        for y in t..b {
            for x in l..r {
                let i = ((y - t) * pitch + (x - l) * bytes) as usize;
                output[i..i + bytes as usize]
                    .copy_from_slice(&[(x + 4 * y) as u8, 0, 0, 255][..bytes as usize]);
            }
        }
        if self.stale.get() {
            self.generation.set(self.generation.get() + 1);
        }
        Ok(())
    }
}

#[test]
fn both_wic_bitmap_overloads_copy_bounded_rows_and_release_the_application_source() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        let props = h.store(
            240,
            [87u32, 1, 0, 0, 6, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        macro_rules! call {
            ($slot:expr,$args:expr) => {
                ready(p.invoke(&mut h, &mut gpu, ctx, $slot, $args))
            };
        }
        assert_eq!(call!(5, &[43, 0, out]), Err(NOT_IMPLEMENTED));
        let source = Source::new([3, 2], PixelFormat::A8Unorm);
        h.wic = Some(source.clone());
        assert_eq!(
            call!(58, &[43, props, out]),
            Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into())
        );
        assert!(source.reads.borrow().is_empty());
        h.store(
            240,
            [0u32, 0, 192f32.to_bits(), 144f32.to_bits()]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        let mut copies = Vec::new();
        for slot in [5, 58] {
            call!(slot, &[43, if slot == 5 { 0 } else { props }, out]).unwrap();
            let address = memory::pointer(&h, out).unwrap();
            let Object::Canvas(value) = p.object(h.interface(address).unwrap()).unwrap() else {
                panic!()
            };
            let super::super::super::canvas::Canvas::Bitmap { bitmap, .. } = value.as_ref() else {
                panic!()
            };
            assert_eq!(bitmap.pixel_format(), PixelFormat::A8Unorm);
            assert_eq!(bitmap.options(), if slot == 5 { 0 } else { 6 });
            assert_eq!(
                bitmap.dpi(),
                if slot == 5 { [96.; 2] } else { [192., 144.] }
            );
            copies.push((address, bitmap.storage_id()));
        }
        assert_eq!(&*source.reads.borrow(), &[([0, 0, 3, 2], 4); 2]);
        source.stale.set(true);
        assert_eq!(call!(5, &[43, 0, out]), Err(d2::Error::WRONG_STATE.into()));
        h.wic = None;
        assert_eq!(Rc::strong_count(&source), 1);
        drop(source);
        assert_ne!(copies[0].1, copies[1].1);
        assert_ne!(
            h.interface(copies[0].0).unwrap().id,
            h.interface(copies[1].0).unwrap().id
        );
        for (address, _) in copies {
            let Object::Canvas(value) = p.object(h.interface(address).unwrap()).unwrap() else {
                panic!()
            };
            let super::super::super::canvas::Canvas::Bitmap { bitmap, .. } = value.as_ref() else {
                panic!()
            };
            assert_eq!(
                ready(bitmap.read_pixels(&mut gpu)).unwrap(),
                [0, 1, 2, 0, 4, 5, 6, 0]
            );
            ready(p.invoke(&mut h, &mut gpu, address, 2, &[])).unwrap();
        }
    }
}
