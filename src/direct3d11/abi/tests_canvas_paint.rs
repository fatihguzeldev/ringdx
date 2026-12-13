use super::*;
use crate::directwrite::{FontFace, paint::COLR_PAINT_TREE};

#[test]
fn face7_paint_reader_publishes_fixed_size_records_and_commits_only_successful_moves() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _) = writing(width);
        let out = h.base + 32;
        let font = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
        let em = font.metrics().units_per_em as f32;
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::super::canvas::Canvas::Face(font))),
            Interface::WriteFontFace,
        )
        .unwrap();
        let base = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let iid = h.store(96, &Interface::WriteFontFace7.iid());
        call!(base, 0, &[iid, out]).unwrap();
        let face = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(base).unwrap().id, h.interface(face).unwrap().id);
        let format = u64::from(COLR_PAINT_TREE);
        assert_eq!(call!(face, 60, &[format]), Ok(2));
        assert_eq!(call!(face, 60, &[4]), Ok(0));
        assert_eq!(
            call!(face, 61, &[format, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(face, 61, &[format, 2, out]).unwrap();
        let reader = memory::pointer(&h, out).unwrap();
        call!(base, 2, &[]).unwrap();
        assert_eq!(call!(face, 2, &[]), Ok(0));
        let element = h.store(128, &[0xab; 40]);
        let clip = h.base + 176;
        let flags = h.base + 192;
        call!(reader, 3, &[148, element, 36, clip, flags]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, element).unwrap(),
            [7, 0, 0, 0, 148, 0, 0, 0]
        );
        assert_eq!(memory::read::<4>(&h, element + 36).unwrap(), [0xab; 4]);
        assert_eq!(
            memory::read::<16>(&h, clip).unwrap(),
            [100., -950., 900., -250.]
                .map(|v| (v / em).to_le_bytes())
                .as_flattened()
        );
        assert_eq!(memory::read::<4>(&h, flags).unwrap(), 3u32.to_le_bytes());
        assert_eq!(
            call!(reader, 3, &[168, element, 36, element + 4, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(reader, 7, &[element, 32]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(call!(reader, 7, &[0, 36]), Err(POINTER));
        call!(reader, 7, &[element, 36]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, element).unwrap(),
            [4u32, 0, 3].map(u32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            call!(reader, 8, &[element, 36]),
            Err(Error::INVALID_ARGUMENT)
        );
        let rgba = [0.25f32, 0.5, 0.75, 1.].map(f32::to_le_bytes);
        let color = h.store(224, rgba.as_flattened());
        call!(reader, 4, &[color]).unwrap();
        let stops = h.base + 256;
        call!(reader, 10, &[1, 1, stops]).unwrap();
        assert_eq!(memory::read::<4>(&h, stops).unwrap(), 0.5f32.to_le_bytes());
        assert_eq!(
            memory::read::<16>(&h, stops + 4).unwrap(),
            rgba.as_flattened()
        );
        call!(reader, 11, &[0, 3, stops]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, stops + 28).unwrap(),
            rgba.as_flattened()
        );
        assert_eq!(
            memory::read::<12>(&h, stops + 44).unwrap(),
            [65535, 1f32.to_bits(), 2]
                .map(u32::to_le_bytes)
                .as_flattened()
        );
        assert_eq!(
            call!(reader, 10, &[1, u32::MAX.into(), stops]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(reader, 9, &[]).unwrap();
        assert_eq!(call!(reader, 9, &[]), Err(Error::INVALID_ARGUMENT));
        call!(reader, 3, &[0, element, 36, clip, 0]).unwrap();
        assert_eq!(memory::read::<36>(&h, element).unwrap(), [0; 36]);
        assert_eq!(call!(reader, 2, &[]), Ok(0));
    }
}
