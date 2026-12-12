use super::*;
#[test]
fn explicit_queue_and_fence_keep_parent_identity_and_full_width() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let mut process = Process::new(factory());
        let output = guest.base + 64;
        let dev_iid = guest.store(96, &Interface::Device12.iid());
        let queue_iid = guest.store(128, &Interface::CommandQueue12.iid());
        let fence_iid = guest.store(144, &Interface::Fence12.iid());
        let desc = guest.store(192, &[0; 16]);
        let f = frame(&mut guest, 800, &[0, 0xb000, dev_iid, output], None);
        assert_eq!(
            ready(process.invoke_export(&mut guest, &mut Backend, Export::D3D12CreateDevice, f))
                .unwrap()
                .value,
            ReturnValue::HResult(Error::UNSUPPORTED.0)
        );
        process
            .bind_d3d12_device(&mut guest, &Backend, 0, output)
            .unwrap();
        let device = memory::pointer(&guest, output).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut guest, &mut Backend, $o, $s, $a))
            };
        }
        call!(device, 8, &[desc, queue_iid, output]).unwrap();
        let queue = memory::pointer(&guest, output).unwrap();
        call!(queue, 7, &[dev_iid, output]).unwrap();
        let parent = memory::pointer(&guest, output).unwrap();
        assert_eq!(
            guest.interface(parent).unwrap(),
            guest.interface(device).unwrap()
        );
        call!(device, 36, &[0, 0, fence_iid, output]).unwrap();
        let fence = memory::pointer(&guest, output).unwrap();
        let high = (1u64 << 59) + 123;
        let words = if width == PointerWidth::Bits32 {
            vec![queue, fence, high as u32 as u64, high >> 32]
        } else {
            vec![queue, fence, high]
        };
        let f = frame(&mut guest, 800, &words, None);
        let complete = ready(process.invoke_frame(&mut guest, &mut Backend, 14, f)).unwrap();
        assert_eq!(complete.value, ReturnValue::HResult(0));
        assert_eq!(
            complete.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 16 } else { 0 }
        );
        assert_eq!(call!(fence, 8, &[]), Ok(high));
    }
}
