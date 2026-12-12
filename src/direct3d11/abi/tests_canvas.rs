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
