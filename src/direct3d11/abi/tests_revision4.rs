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

#[test]
fn removal_event_cookie_is_published_before_notification_and_retires_with_device() {
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &Backend);
        let loss = device.dxgi_device().loss().clone();
        let retired = Device::new(factory.enum_adapter(0).unwrap(), &Backend);
        let dropped = retired.dxgi_device().loss().clone();
        let mut process = Process::new(factory);
        let output = host.base + 64;
        let counts = Arc::new(AtomicU32::new(0));
        let tally = counts.clone();
        let event = Arc::new(move || {
            tally.fetch_add(1, Ordering::Relaxed);
        });
        host.event = Some(event.clone());
        retired
            .register_device_removed_event(event.clone())
            .unwrap();
        drop(retired);
        dropped.report();
        assert_eq!(counts.load(Ordering::Relaxed), 0);
        assert_eq!(Arc::strong_count(&event), 2);
        process
            .output(
                &mut host,
                output,
                Object::Device(device.clone()),
                Interface::Device4,
            )
            .unwrap();
        let base = memory::pointer(&host, output).unwrap();
        let options = host.store(100, &[0xaa; 8]);
        macro_rules! call {
            ($slot:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut Backend, base, $slot, $args))
            };
        }
        assert_eq!(
            call!(DeviceMethod::CheckFeatureSupport as u32, &[17, options, 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(DeviceMethod::CheckFeatureSupport as u32, &[17, options, 4]).unwrap();
        assert_eq!(
            memory::read::<8>(&host, options).unwrap(),
            [0, 0, 0, 0, 0xaa, 0xaa, 0xaa, 0xaa]
        );
        let key = host.store(128, &[0xbb; 16]);
        call!(35, &[key, 4, options]).unwrap();
        let size = host.store(144, &4u32.to_le_bytes());
        call!(34, &[key, size, output]).unwrap();
        assert_eq!(memory::read::<4>(&host, output).unwrap(), [0; 4]);
        assert_eq!(call!(65, &[76, output]), Err(Error::INVALID_ARGUMENT));
        assert_eq!(call!(65, &[75, 0]), Err(POINTER));
        assert_eq!(
            device.publish_removal_event(event.clone(), |_| Err(POINTER)),
            Err(POINTER)
        );
        call!(65, &[75, output]).unwrap();
        let cookie = u32::from_le_bytes(memory::read(&host, output).unwrap());
        call!(66, &[u64::from(cookie)]).unwrap();
        call!(65, &[75, output]).unwrap();
        call!(66, &[u64::from(cookie)]).unwrap();
        assert_eq!(counts.load(Ordering::Relaxed), 0);
        device
            .publish_removal_event(event.clone(), |_| {
                loss.report();
                assert_eq!(counts.load(Ordering::Relaxed), 1);
                Ok(())
            })
            .unwrap();
        loss.report();
        assert_eq!(counts.load(Ordering::Relaxed), 2);
        call!(65, &[75, output]).unwrap();
        assert_eq!(counts.load(Ordering::Relaxed), 3);
        assert_eq!(Arc::strong_count(&event), 2);
    }
}
