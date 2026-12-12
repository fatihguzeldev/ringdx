use super::*;

#[test]
fn immediate_context_reuses_the_multithread_iid_and_parks_competing_threads() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &Backend);
        let mut process = Process::new(factory);
        let output = host.base + 64;
        let iid = host.store(96, &Interface::D3d10Multithread.iid());
        process
            .output(
                &mut host,
                output,
                Object::Device(device.clone()),
                Interface::Device3,
            )
            .unwrap();
        let base = memory::pointer(&host, output).unwrap();
        macro_rules! call {
            ($receiver:expr, $slot:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut Backend, $receiver, $slot, $args))
            };
        }
        assert_eq!(call!(base, 0, &[iid, output]), Err(NO_INTERFACE));
        call!(base, 62, &[0, output]).unwrap();
        let deferred = memory::pointer(&host, output).unwrap();
        assert_eq!(call!(deferred, 0, &[iid, output]), Err(NO_INTERFACE));
        call!(base, 61, &[output]).unwrap();
        let context = memory::pointer(&host, output).unwrap();
        call!(context, 0, &[iid, output]).unwrap();
        let lock = memory::pointer(&host, output).unwrap();
        assert_eq!(
            host.interface(lock).unwrap().id,
            host.interface(context).unwrap().id
        );
        assert_eq!(call!(lock, 6, &[]), Ok(0));
        assert_eq!(call!(lock, 5, &[1]), Ok(0));
        assert_eq!(call!(lock, 6, &[]), Ok(1));
        host.guest_thread = 1;
        call!(lock, 3, &[]).unwrap();
        call!(lock, 3, &[]).unwrap();
        host.guest_thread = 2;
        assert_eq!(call!(lock, 4, &[]), Err(Error::INVALID_CALL));
        let blocked = frame(&mut host, 384, &[context], None);
        let slot = ContextMethod::ClearState as u32;
        let mut wait = pin!(
            process
                .prepare_device_call(&host, slot, blocked)
                .unwrap()
                .unwrap()
                .wait()
        );
        let mut cx = Context::from_waker(Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        assert_eq!(call!(context, slot, &[]), Err(Error::WAS_STILL_DRAWING));
        call!(deferred, slot, &[]).unwrap();
        host.guest_thread = 1;
        call!(lock, 4, &[]).unwrap();
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        call!(lock, 4, &[]).unwrap();
        host.guest_thread = 2;
        let resumed = ready(wait).unwrap();
        assert_eq!(
            ready(resumed.resume(&mut process, &mut host, &mut Backend))
                .unwrap()
                .value,
            ReturnValue::Void
        );
        assert_eq!(call!(lock, 5, &[0]), Ok(1));
    }
}
