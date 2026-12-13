use super::*;

#[test]
fn sets_keep_overrides_snapshots_and_face_identity_through_collection_roundtrips() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let n = memory::pointer_bytes(&h);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        macro_rules! object {
            ($o:expr,$s:expr,$a:expr) => {{
                call!($o, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let system = object!(f, 35, &[out]);
        assert_eq!(object!(f, 35, &[out]), system);
        let original = object!(system, 4, &[0, out]);
        let face = object!(original, 3, &[out]);
        assert_eq!(call!(face, 43, &['H' as u64]), Ok(1));
        call!(system, 6, &[face, out, out + 8]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 0);
        assert_eq!(u32::from_le_bytes(memory::read(&h, out + 8).unwrap()), 1);
        let builder = object!(f, 36, &[out]);
        let property = wide(&mut h, 112, "Alternate family");
        let locale = wide(&mut h, 180, "tr-TR");
        let props = h.store(232, &1u32.to_le_bytes());
        h.store(232 + n, &property.to_le_bytes()[..n]);
        h.store(232 + 2 * n, &locale.to_le_bytes()[..n]);
        call!(builder, 3, &[original, props, 1]).unwrap();
        let set = object!(builder, 6, &[out]);
        call!(builder, 5, &[system]).unwrap();
        let later = object!(builder, 6, &[out]);
        p.refresh_system_fonts(Default::default());
        assert_eq!(call!(later, 3, &[]), Ok(2));
        assert_eq!(call!(set, 3, &[]), Ok(1));
        let empty = object!(f, 35, &[out]);
        assert_eq!(call!(empty, 3, &[]), Ok(0));
        let values = object!(set, 8, &[1, locale, out]);
        assert_eq!(call!(values, 3, &[]), Ok(1));
        call!(values, 7, &[0, out, 24]).unwrap();
        assert_eq!(
            memory::read::<34>(&h, out).unwrap(),
            memory::read::<34>(&h, property).unwrap()
        );
        call!(set, 10, &[props, out]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 1);
        let subset = object!(later, 12, &[props, 1, out]);
        assert_eq!(call!(subset, 3, &[]), Ok(1));
        let collection = object!(f, 37, &[set, out]);
        assert_eq!(object!(collection, 7, &[out]), set);
        let family = object!(collection, 8, &[0, out]);
        assert_eq!(call!(family, 9, &[0]), Ok(2));
        let font = object!(family, 10, &[0, out]);
        assert_eq!(call!(font, 23, &[]), Ok(2));
        let reference = object!(font, 21, &[out]);
        assert_eq!(call!(reference, 5, &[original]), Ok(1));
        assert_eq!(
            call!(reference, 9, &[]),
            Ok(font_test_data::NOTOSERIF_AUTOHINT_SHAPING.len() as u64)
        );
        let same = object!(face, 35, &[out]);
        assert_eq!(call!(reference, 5, &[same]), Ok(1));
        let strings = object!(set, 9, &[0, 1, out + 8, out]);
        assert_eq!(u32::from_le_bytes(memory::read(&h, out + 8).unwrap()), 1);
        assert_eq!(call!(strings, 3, &[]), Ok(1));
        assert_eq!(object!(set, 9, &[0, 9, out + 8, out]), 0);
        assert_eq!(u32::from_le_bytes(memory::read(&h, out + 8).unwrap()), 0);
    }
}

#[test]
fn factory3_uses_file_and_path_overloads_and_retains_local_queue_listeners() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let path = wide(&mut h, 180, "local.ttf");
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 34, &[path, 0, 0, 0, out]).unwrap();
        let first = memory::pointer(&h, out).unwrap();
        call!(first, 8, &[out]).unwrap();
        let file = memory::pointer(&h, out).unwrap();
        call!(f, 33, &[file, 0, 0, out]).unwrap();
        let other = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(first, 5, &[other]), Ok(1));
        assert_eq!(call!(first, 12, &[]), Ok(2));
        assert_eq!(call!(first, 16, &[0, 1]), Ok(0));
        assert_eq!(
            call!(first, 16, &[u64::MAX, 2]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(f, 39, &[out]).unwrap();
        let queue = memory::pointer(&h, out).unwrap();
        let listener = h.base + 740;
        call!(queue, 3, &[listener, out]).unwrap();
        let token = u32::from_le_bytes(memory::read(&h, out).unwrap()) as u64;
        assert_eq!(h.text_refs.get(), 1);
        assert_eq!(call!(queue, 5, &[]), Ok(1));
        assert_eq!(call!(queue, 6, &[listener]), Ok(1));
        assert_eq!(call!(queue, 8, &[]), Ok(1));
        assert_eq!(h.text_refs.get(), 1);
        call!(queue, 4, &[token]).unwrap();
        assert_eq!(h.text_refs.get(), 0);
        assert_eq!(call!(queue, 4, &[token]), Err(Error::INVALID_ARGUMENT));
        let one = 1f32.to_bits() as u64;
        call!(f, 32, &[one, one, one, one, 1, 7, 2, out]).unwrap();
        let params = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(params, 7, &[]), Ok(5));
        assert_eq!(call!(params, 10, &[]), Ok(7));
        assert_eq!(call!(params, 9, &[]), Ok(2));
    }
}

#[test]
fn font_set_axis_overloads_report_counts_before_writing_and_allow_repeated_indices() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 32;
        let count = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        macro_rules! object {
            ($o:expr,$s:expr,$a:expr) => {{
                call!($o, $s, $a).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let system = object!(f, 35, &[out]);
        let reference = object!(system, 22, &[0, out]);
        let file = object!(reference, 8, &[out]);
        let builder = object!(f, 36, &[out]);
        let range = [*b"wght", 300f32.to_le_bytes(), 500f32.to_le_bytes()];
        let input = h.store(124, range.as_flattened());
        call!(builder, 8, &[file, 0, 0, 0, 0, input, 1, 0, 0]).unwrap();
        let set = object!(builder, 6, &[out]);
        let pair = h.store(160, &[0; 8]);
        let repeated = object!(set, 15, &[pair, 2, out]);
        assert_eq!(call!(repeated, 3, &[]), Ok(2));
        let distinct = object!(repeated, 14, &[out]);
        assert_eq!(call!(distinct, 3, &[]), Ok(1));
        let values = h.store(208, &[0xaa; 12]);
        assert_eq!(
            call!(repeated, 21, &[0, 0, count]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(memory::read::<4>(&h, count).unwrap(), 1u32.to_le_bytes());
        call!(repeated, 20, &[1, values, 1, count]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, values).unwrap(),
            range.as_flattened()
        );
        assert_eq!(
            call!(repeated, 18, &[input, 1, 0, values, 1, count]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(memory::read::<4>(&h, count).unwrap(), 2u32.to_le_bytes());
        assert_eq!(
            memory::read::<12>(&h, values).unwrap(),
            range.as_flattened()
        );
        call!(repeated, 18, &[input, 1, 0, values, 2, count]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, values).unwrap(),
            [0, 0, 0, 0, 1, 0, 0, 0]
        );
        let matches = object!(repeated, 13, &[0, input, 1, out]);
        let face = object!(matches, 24, &[0, out]);
        let resource = object!(matches, 23, &[0, out]);
        assert_eq!(call!(face, 53, &[]), call!(resource, 5, &[]));
        assert_eq!(call!(matches, 25, &[0]), Ok(2));
        h.store(128, &999f32.to_le_bytes());
        assert_eq!(
            call!(builder, 8, &[file, 0, 0, 0, 0, input, 1, 0, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        let later = object!(builder, 6, &[out]);
        assert_eq!(call!(later, 3, &[]), Ok(1));
    }
}
