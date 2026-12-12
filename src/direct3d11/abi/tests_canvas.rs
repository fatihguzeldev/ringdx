use super::*;

#[test]
fn analyzer_frames_decode_the_full_placement_signature_and_stack_size() {
    let sig = Interface::WriteTextAnalyzer.signature(9).unwrap();
    assert_eq!(sig.args, 22);
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let len = memory::pointer_bytes(&host);
        let mut stack = vec![0; 23 * len];
        for i in 0..22 {
            stack[(i + 1) * len..][..len].copy_from_slice(&((i + 1) as u64).to_le_bytes()[..len]);
        }
        let base = host.store(512, &stack);
        let call = if width == PointerWidth::Bits32 {
            Frame::X86 {
                stack_pointer: base as u32,
            }
        } else {
            Frame::X64 {
                stack_pointer: base,
                integer: [1, 2, 3, 4],
                xmm_low_word: [0; 4],
            }
        };
        let words = call.args(&host, sig, Some(1)).unwrap();
        assert_eq!(&words[..], &(1u64..=22).collect::<Vec<_>>());
        assert_eq!(
            sig.complete(call, Ok(0)).unwrap().x86_stack_argument_bytes,
            if len == 4 { 88 } else { 0 }
        );
    }
}

#[test]
fn factory_exports_keep_shared_write_identity_and_reject_unavailable_revisions() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let out = host.base + 32;
        let iid = host.store(80, &Interface::WriteFactory.iid());
        let mut create = |kind| {
            let call = frame(&mut host, 512, &[kind, iid, out], None);
            let result = ready(process.invoke_export(
                &mut host,
                &mut Backend,
                Export::DWriteCreateFactory,
                call,
            ))
            .unwrap();
            assert_eq!(result.value, ReturnValue::HResult(0));
            let pointer = memory::pointer(&host, out).unwrap();
            host.interface(pointer).unwrap()
        };
        let a = create(0);
        assert_eq!(a, create(0));
        assert_ne!(a, create(1));
        let call = frame(&mut host, 512, &[0, iid, 0, out], None);
        let bad =
            ready(process.invoke_export(&mut host, &mut Backend, Export::D2D1CreateFactory, call))
                .unwrap();
        assert_eq!(bad.value, ReturnValue::HResult(NO_INTERFACE.0));
        assert_eq!(memory::pointer(&host, out).unwrap(), 0);
        let iid = host.store(80, &Interface::D2dFactory.iid());
        let call = frame(&mut host, 512, &[1, iid, 0, out], None);
        let result =
            ready(process.invoke_export(&mut host, &mut Backend, Export::D2D1CreateFactory, call))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let ptr = memory::pointer(&host, out).unwrap();
        ready(process.invoke(&mut host, &mut Backend, ptr, 4, &[out, out + 4])).unwrap();
        assert_eq!(
            memory::read::<8>(&host, out).unwrap(),
            [96f32; 2].map(f32::to_le_bytes).as_flattened()
        );
    }
}

fn writing(width: PointerWidth) -> (Guest, Process, u64) {
    use crate::directwrite::{Font, FontCollection, FontFace};
    let mut host = Guest::new(width);
    let mut process = Process::new(factory());
    let face = FontFace::from_bytes(font_test_data::NOTOSERIF_AUTOHINT_SHAPING, 0).unwrap();
    process.refresh_system_fonts(
        FontCollection::new(vec![Font::new("Sample", face).unwrap()]).unwrap(),
    );
    let iid = host.store(96, &Interface::WriteFactory.iid());
    let out = host.base + 64;
    let call = frame(&mut host, 512, &[0, iid, out], None);
    let completion =
        ready(process.invoke_export(&mut host, &mut Backend, Export::DWriteCreateFactory, call))
            .unwrap();
    assert_eq!(completion.value, ReturnValue::HResult(0));
    let factory = memory::pointer(&host, out).unwrap();
    (host, process, factory)
}

fn wide(host: &mut Guest, offset: usize, s: &str) -> u64 {
    host.store(
        offset,
        &s.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

#[test]
fn font_collection_snapshot_survives_refresh_and_localized_lengths_exclude_the_nul() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 3, &[out, 0]).unwrap();
        let collection = memory::pointer(&h, out).unwrap();
        p.refresh_system_fonts(Default::default());
        assert_eq!(call!(collection, 3, &[]), Ok(1));
        call!(collection, 5, &[name, out, out + 4]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap(),
            [0, 0, 0, 0, 1, 0, 0, 0]
        );
        call!(collection, 4, &[0, out]).unwrap();
        let family = memory::pointer(&h, out).unwrap();
        call!(family, 6, &[out]).unwrap();
        let strings = memory::pointer(&h, out).unwrap();
        call!(strings, 7, &[0, out]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 6);
        assert_eq!(
            call!(strings, 8, &[0, out, 6]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        call!(strings, 8, &[0, out, 7]).unwrap();
        assert_eq!(
            memory::read::<14>(&h, out).unwrap(),
            memory::read::<14>(&h, name).unwrap()
        );
        call!(family, 7, &[400, 5, 0, out]).unwrap();
        let font = memory::pointer(&h, out).unwrap();
        call!(font, 13, &[out]).unwrap();
        let face = memory::pointer(&h, out).unwrap();
        let chars = h.store(180, &u32::from('H').to_le_bytes());
        call!(face, 11, &[chars, 1, out]).unwrap();
        assert_ne!(u16::from_le_bytes(memory::read(&h, out).unwrap()), 0);
    }
}

pub(super) struct Capture<'a>(pub(super) u64, pub(super) &'a mut Vec<(u64, Vec<u16>)>);
impl crate::directwrite::TextRenderer for Capture<'_> {
    fn draw_glyph_run(
        &mut self,
        _: [f32; 2],
        _: &crate::directwrite::GlyphRun,
        desc: &crate::directwrite::RunDescription<'_>,
    ) -> crate::directwrite::Result<()> {
        self.1.push((self.0, desc.text.to_vec()));
        Ok(())
    }
}

#[test]
fn guest_layout_passes_utf16_runs_checks_ranges_and_publishes_complete_metrics() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, f) = writing(width);
        let out = h.base + 64;
        let name = wide(&mut h, 128, "Sample");
        let locale = wide(&mut h, 160, "en-US");
        let text = wide(&mut h, 192, "Hfi");
        let bits = |x: f32| u64::from(x.to_bits());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        call!(f, 15, &[name, 0, 400, 0, 5, bits(16.), locale, out]).unwrap();
        let format = memory::pointer(&h, out).unwrap();
        call!(f, 18, &[text, 3, format, bits(100.), bits(40.), out]).unwrap();
        let layout = memory::pointer(&h, out).unwrap();
        call!(layout, 60, &[out]).unwrap();
        let metrics = memory::read::<36>(&h, out).unwrap();
        assert_eq!(memory::at_u32(&metrics, 20), 100f32.to_bits());
        assert_eq!(memory::at_u32(&metrics, 32), 1);
        assert!(f32::from_bits(memory::at_u32(&metrics, 8)) > 0.);
        assert_eq!(
            call!(layout, 59, &[0, 0, out]),
            Err(crate::directwrite::Error::INSUFFICIENT_BUFFER.into())
        );
        assert_eq!(memory::at_u32(&memory::read::<4>(&h, out).unwrap(), 0), 1);
        call!(layout, 58, &[name, 53, bits(0.), bits(0.)]).unwrap();
        assert_eq!(h.text_runs, [(name, "Hfi".encode_utf16().collect())]);
        assert_eq!(
            call!(layout, 36, &[1, u64::MAX]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(layout, 36, &[1, 1 | (2u64 << 32)]).unwrap();
        call!(layout, 51, &[2, out, out + 4]).unwrap();
        assert_eq!(
            memory::read::<12>(&h, out).unwrap(),
            [1u32, 1, 2].map(u32::to_le_bytes).as_flattened()
        );
        call!(layout, 65, &[1, 0, out, out + 4, out + 8]).unwrap();
        assert_eq!(
            memory::at_u32(&memory::read::<36>(&h, out + 8).unwrap(), 4),
            2
        );
    }
}
