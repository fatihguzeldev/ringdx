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
