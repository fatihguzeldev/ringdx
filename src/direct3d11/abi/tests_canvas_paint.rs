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

#[test]
fn recommended_modes_project_the_em_size_and_keep_grid_overrides_independent() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, factory) = writing(width);
        let out = h.base + 32;
        let face = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
        p.output(
            &mut h,
            out,
            Object::Canvas(Rc::new(super::super::super::canvas::Canvas::Face(face))),
            Interface::WriteFontFace3,
        )
        .unwrap();
        let face = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        let f = |v: f32| u64::from(v.to_bits());
        let get = |h: &Guest| memory::read::<8>(h, out).unwrap();
        let expect = |m: u32, g: u32| [m, g].map(u32::to_le_bytes);
        let m = h.store(
            160,
            [0f32, 2., -2., 0., 14., 0.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        let query = |params| [f(30.), f(192.), f(96.), m, 1, 0, 2, params, out, out + 4];
        call!(face, 44, &query(0)).unwrap();
        assert_eq!(get(&h), expect(6, 1).as_flattened());
        let mut aliased = query(0);
        aliased[5] = 1;
        call!(face, 34, &aliased).unwrap();
        assert_eq!(get(&h), expect(3, 2).as_flattened());
        aliased[9] = out;
        assert_eq!(call!(face, 44, &aliased), Err(Error::INVALID_ARGUMENT));
        assert_eq!(get(&h), expect(3, 2).as_flattened());
        call!(face, 27, &[f(24.), f(96.), f(96.), 0, 0, 0, 0, out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 5u32.to_le_bytes());
        call!(factory, 32, &[f(2.2), f(1.), f(1.), f(1.), 1, 7, 2, out]).unwrap();
        let params = memory::pointer(&h, out).unwrap();
        call!(face, 44, &query(params)).unwrap();
        assert_eq!(get(&h), expect(7, 2).as_flattened());
        call!(face, 34, &query(params)).unwrap();
        assert_eq!(get(&h), expect(5, 2).as_flattened());
        call!(face, 15, &[f(12.), f(1.), 1, params, out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), 5u32.to_le_bytes());
        assert_eq!(
            call!(face, 15, &[f(12.), f(1.), 1, 0, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<4>(&h, out).unwrap(), [0; 4]);
    }
}

#[test]
fn context7_draws_paint_glyphs_directly_and_through_a_retained_command_list() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable_profile(width, true, true);
        let n = memory::pointer_bytes(&h);
        let out = h.base + 32;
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
        let mut header = face.to_le_bytes()[..n].to_vec();
        header.extend(10f32.to_le_bytes());
        header.extend(1u32.to_le_bytes());
        header.extend(&ids.to_le_bytes()[..n]);
        header.resize(4 * n + 16, 0);
        let run = h.store(256, &header);
        let origin = u64::from(1f32.to_bits()) | (u64::from(10f32.to_bits()) << 32);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        assert_eq!(call!(ctx, 120, &[]), Ok(2));
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 121, &[origin, run, 0, 0, 0]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        call!(ctx, 67, &[out]).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[list]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 122, &[origin, run, 0, 0, 0, 0, 0, 1]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        call!(list, 5, &[]).unwrap();
        call!(face, 2, &[]).unwrap();
        h.store(128, &0u16.to_le_bytes());
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[list, 0, 0, 1, 0]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 2);
        assert_eq!(gpu.0[0].bounds, gpu.0[1].bounds);
    }
}
