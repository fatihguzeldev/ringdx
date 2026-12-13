use super::*;
use crate::directwrite::FontFace;

// Replace a disposable table in a small, otherwise valid font. Keep the
// directory sorted, as required for binary-searching OpenType readers.
fn face_with_table(old: [u8; 4], tag: [u8; 4], words: &[u16]) -> FontFace {
    let mut bytes = font_test_data::NOTOSERIF_AUTOHINT_SHAPING.to_vec();
    let n = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let offset = bytes.len();
    let records = bytes[12..12 + 16 * n].as_chunks_mut::<16>().0;
    let record = records.iter_mut().find(|r| r[..4] == old).unwrap();
    record[..4].copy_from_slice(&tag);
    record[8..12].copy_from_slice(&(offset as u32).to_be_bytes());
    record[12..].copy_from_slice(&(2 * words.len() as u32).to_be_bytes());
    records.sort_by(|a, b| a[..4].cmp(&b[..4]));
    bytes.extend(words.iter().flat_map(|v| v.to_be_bytes()));
    FontFace::from_bytes(bytes, 0).unwrap()
}

fn publish_face(h: &mut Guest, p: &mut Process, font: FontFace) -> u64 {
    let out = h.base + 32;
    p.output(
        h,
        out,
        Object::Canvas(Rc::new(super::super::super::canvas::Canvas::Face(font))),
        Interface::WriteFontFace1,
    )
    .unwrap();
    memory::pointer(h, out).unwrap()
}

#[test]
fn legacy_kerning_accumulates_horizontal_pairs_and_respects_override_and_output_length() {
    let mut kern = vec![0, 5];
    for (flags, left, right, adjustment) in [
        (1, 1, 2, -30i16),
        (1, 1, 2, -10),
        (0, 1, 2, 90),
        (1, 2, 1, 16),
        (9, 2, 1, -8),
    ] {
        kern.extend([0, 20, flags, 1, 6, 0, 0, left, right, adjustment as u16]);
    }
    let font = face_with_table(*b"name", *b"kern", &kern);
    let ids = [1u16, 2, 1, 3];
    let mut short = [123i32; 3];
    assert_eq!(
        font.kerning_pair_adjustments(&ids, &mut short),
        Err(crate::directwrite::Error::INSUFFICIENT_BUFFER)
    );
    assert_eq!(short, [123; 3]);
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _) = writing(width);
        let face = publish_face(&mut h, &mut p, font.clone());
        let plain = publish_face(
            &mut h,
            &mut p,
            FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap(),
        );
        let input = h.store(128, ids.map(u16::to_le_bytes).as_flattened());
        let out = h.store(160, &[0xac; 20]);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        assert_eq!(call!(face, 26, &[]), Ok(1));
        assert_eq!(call!(plain, 26, &[]), Ok(0));
        call!(face, 25, &[0, 0, 0]).unwrap();
        call!(face, 25, &[4, input, out]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [-40i32, -8, 0, 0].map(i32::to_le_bytes).as_flattened()
        );
        assert_eq!(memory::read::<4>(&h, out + 16).unwrap(), [0xac; 4]);
        assert_eq!(call!(face, 25, &[2, 0, out]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::read::<8>(&h, out).unwrap(), [0; 8]);
        call!(plain, 25, &[4, input, input]).unwrap();
        assert_eq!(memory::read::<16>(&h, input).unwrap(), [0; 16]);
    }
}
