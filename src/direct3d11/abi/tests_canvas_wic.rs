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

#[test]
fn image_source_retains_the_host_identity_and_matches_reclaim_to_resident_content() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, _) = drawable(width);
        let out = h.base + 64;
        let area = h.store(240, [3u32, 1, 6, 4].map(u32::to_le_bytes).as_flattened());
        let source = Source::new([9, 7], PixelFormat::Argb8888);
        h.wic = Some(source.clone());
        macro_rules! create {
            ($flags:expr,$mode:expr) => {
                super::modern::drawing(&mut h, &mut p, &mut gpu, ctx, 98, &[43, $flags, $mode, out])
            };
        }
        macro_rules! call {
            ($address:expr,$slot:expr,$args:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $address, $slot, $args))
            };
        }
        assert_eq!(create!(3, 0), Err(Error::INVALID_ARGUMENT));
        assert_eq!(
            create!(0, 2),
            Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into())
        );
        create!(2, 0).unwrap();
        let lazy = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(lazy).unwrap().interface(),
            Interface::D2dImageSourceFromWic
        );
        assert!(source.reads.borrow().is_empty());
        assert_eq!(Rc::strong_count(&source), 3);
        call!(lazy, 8, &[out]).unwrap();
        assert_eq!(memory::pointer(&h, out).unwrap(), 43);
        call!(lazy, 6, &[area]).unwrap();
        call!(lazy, 6, &[area]).unwrap();
        assert_eq!(&*source.reads.borrow(), &[([3, 1, 6, 4], 12)]);
        call!(lazy, 4, &[]).unwrap();
        assert_eq!(call!(lazy, 5, &[u64::MAX]), Err(POINTER));
        assert_eq!(call!(lazy, 6, &[area]), Err(d2::Error::WRONG_STATE.into()));
        call!(lazy, 5, &[out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 1u32.to_le_bytes());
        call!(lazy, 6, &[area]).unwrap();
        call!(lazy, 7, &[0]).unwrap();
        call!(lazy, 6, &[area]).unwrap();
        assert_eq!(source.reads.borrow().len(), 3);
        call!(lazy, 2, &[]).unwrap();
        assert_eq!(Rc::strong_count(&source), 2);

        for flags in [0, 1] {
            create!(flags, 1).unwrap();
            let eager = memory::pointer(&h, out).unwrap();
            assert_eq!(source.reads.borrow().last(), Some(&([0, 0, 9, 7], 36)));
            assert_eq!(Rc::strong_count(&source), if flags == 0 { 3 } else { 2 });
            call!(eager, 8, &[out]).unwrap();
            assert_eq!(
                memory::pointer(&h, out).unwrap(),
                if flags == 0 { 43 } else { 0 }
            );
            assert_eq!(call!(eager, 7, &[0]), Err(d2::Error::UNSUPPORTED.into()));
            call!(eager, 4, &[]).unwrap();
            call!(eager, 5, &[out]).unwrap();
            assert_eq!(
                memory::read::<4>(&h, out).unwrap(),
                u32::from(flags == 0).to_le_bytes()
            );
            call!(eager, 2, &[]).unwrap();
            assert_eq!(Rc::strong_count(&source), 2);
        }
    }
}

#[test]
fn transformed_view_returns_its_original_source_and_maps_dpi_crop_and_draw_filter() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        let source = Source::new([9, 7], PixelFormat::Abgr8888);
        h.wic = Some(source.clone());
        macro_rules! call {
            ($address:expr,$slot:expr,$args:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $address, $slot, $args))
            };
        }
        super::modern::drawing(&mut h, &mut p, &mut gpu, ctx, 98, &[43, 2, 0, out]).unwrap();
        let original = memory::pointer(&h, out).unwrap();
        let identity = h.interface(original).unwrap().id;
        let fields = [8u32, 2f32.to_bits(), 3f32.to_bits(), 5, 1].map(u32::to_le_bytes);
        let properties = h.store(240, fields.as_flattened());
        super::modern::drawing(
            &mut h,
            &mut p,
            &mut gpu,
            ctx,
            105,
            &[original, properties, out],
        )
        .unwrap();
        let view = memory::pointer(&h, out).unwrap();
        call!(original, 2, &[]).unwrap();
        call!(view, 4, &[out]).unwrap();
        let returned = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(returned).unwrap().id, identity);
        call!(returned, 2, &[]).unwrap();
        call!(view, 5, &[out]).unwrap();
        assert_eq!(memory::read::<20>(&h, out).unwrap(), fields.as_flattened());
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 51, &[192f32.to_bits() as u64, 144f32.to_bits() as u64]).unwrap();
        call!(ctx, 70, &[view, out]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [0f32, 0., 7., 18.].map(f32::to_le_bytes).as_flattened()
        );
        assert!(source.reads.borrow().is_empty());
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[view, 0, 0, 0, 0]).unwrap();
        call!(view, 2, &[]).unwrap();
        assert_eq!(Rc::strong_count(&source), 2);
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(&*source.reads.borrow(), &[([0, 0, 4, 7], 16)]);
        assert_eq!(gpu.0[0].bounds, [0., 0., 14., 12.]);
        assert_eq!(gpu.0[0].params[2], 1.);
    }
}
