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

#[test]
fn factory8_selects_only_supported_paint_levels_and_keeps_older_translation_unchanged() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, base) = writing(width);
        let n = memory::pointer_bytes(&h);
        let out = h.base + 32;
        let iid = h.store(96, &Interface::WriteFactory8.iid());
        let f = frame(&mut h, 512, &[0, iid, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut Backend, Export::DWriteCreateFactory, f)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let factory = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(factory).unwrap().id,
            h.interface(base).unwrap().id
        );
        let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace7,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let ids = h.store(128, &148u16.to_le_bytes());
        let mut run = face.to_le_bytes()[..n].to_vec();
        run.extend(18f32.to_le_bytes());
        run.extend(1u32.to_le_bytes());
        run.extend(&ids.to_le_bytes()[..n]);
        run.resize(4 * n + 16, 0);
        let run = h.store(192, &run);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let format = u64::from(COLR_PAINT_TREE);
        let no_color = Err(crate::directwrite::Error::NO_COLOR.into());
        assert_eq!(
            call!(factory, 40, &[0, run, 0, format, 0, 0, 0, out]),
            no_color
        );
        for level in [0, 1] {
            assert_eq!(
                call!(factory, 57, &[0, run, 0, format, level, 0, 0, 0, out]),
                no_color
            );
            assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        }
        let baseline = u64::from(4f32.to_bits()) | (u64::from(9f32.to_bits()) << 32);
        call!(factory, 57, &[baseline, run, 0, format, 2, 1, 0, 0, out]).unwrap();
        let e = memory::pointer(&h, out).unwrap();
        call!(e, 3, &[out]).unwrap();
        call!(e, 5, &[out]).unwrap();
        let current = memory::pointer(&h, out).unwrap();
        let glyph = memory::pointer(&h, current + n as u64 + 8).unwrap();
        assert_eq!(memory::read::<2>(&h, glyph).unwrap(), 148u16.to_le_bytes());
        let position = current + (5 * n + 16) as u64;
        assert_eq!(
            memory::read::<8>(&h, position).unwrap(),
            baseline.to_le_bytes()
        );
        let ext = (position + 26).next_multiple_of(n as u64);
        assert_eq!(
            memory::read::<8>(&h, ext).unwrap(),
            [COLR_PAINT_TREE, 1].map(u32::to_le_bytes).as_flattened()
        );
        call!(e, 2, &[]).unwrap();
    }
}
