use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
#[derive(Default)]
struct WakeCount(AtomicU32);
impl std::task::Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}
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
        // A live device held by the embedding host must not pin parked guest calls after retirement.
        host.guest_thread = 1;
        call!(lock, 3, &[]).unwrap();
        host.guest_thread = 2;
        let mut parked = pin!(
            process
                .prepare_device_call(&host, slot, blocked)
                .unwrap()
                .unwrap()
                .wait()
        );
        assert!(parked.as_mut().poll(&mut cx).is_pending());
        process.retire(&mut host);
        assert!(matches!(ready(parked), Err(Error::DEVICE_REMOVED)));
        assert!(device.2.thread_state.protected());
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

fn wide_frame(host: &mut Guest, mut args: Vec<u64>, wide: usize) -> Frame {
    if host.width == PointerWidth::Bits32 {
        args.insert(wide + 1, args[wide] >> 32);
    }
    frame(host, 512, &args, None)
}

#[test]
fn device5_and_context4_share_com_identity_and_full_width_fence_values() {
    use crate::graphics::fence::GENERIC_ALL;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let device = Device::new_for_process(
            factory.enum_adapter(0).unwrap(),
            &Backend,
            process.process_id(),
        )
        .unwrap();
        let loss = device.dxgi_device().loss().clone();
        let output = host.base + 64;
        let sentinel = host.store(80, &[0xaa; 8]);
        let iid = host.store(112, &Interface::Fence.iid());
        let incompatible = host.store(128, &Interface::Device.iid());
        let d5 = host.store(144, &Interface::Device5.iid());
        let c4 = host.store(160, &Interface::DeviceContext4.iid());
        process
            .output(&mut host, output, Object::Device(device), Interface::Device)
            .unwrap();
        let base = memory::pointer(&host, output).unwrap();
        macro_rules! call {
            ($receiver:expr, $slot:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut Backend, $receiver, $slot, $args))
            };
        }
        call!(base, 0, &[d5, output]).unwrap();
        let device = memory::pointer(&host, output).unwrap();
        assert_eq!(
            host.interface(base).unwrap().id,
            host.interface(device).unwrap().id
        );
        for size in [0, 3, 5, 8, 4] {
            host.store(80, &[0xaa; 8]);
            let result = call!(
                device,
                DeviceMethod::CheckFeatureSupport as u32,
                &[17, sentinel, size]
            );
            if size == 4 {
                assert_eq!(result, Ok(0));
                assert_eq!(&host.memory[80..88], &[0, 0, 0, 0, 0xaa, 0xaa, 0xaa, 0xaa]);
            } else {
                assert_eq!(result, Err(Error::INVALID_ARGUMENT));
                assert_eq!(&host.memory[80..88], &[0xaa; 8]);
            }
        }
        host.store(80, &[0xaa; 8]);
        call!(device, 61, &[output]).unwrap();
        let immediate = memory::pointer(&host, output).unwrap();
        call!(immediate, 0, &[c4, output]).unwrap();
        let context = memory::pointer(&host, output).unwrap();
        assert_eq!(
            host.interface(context).unwrap().id,
            host.interface(immediate).unwrap().id
        );
        call!(device, 62, &[0, output]).unwrap();
        let deferred = memory::pointer(&host, output).unwrap();
        call!(deferred, 0, &[c4, output]).unwrap();
        let deferred = memory::pointer(&host, output).unwrap();
        let high = 0xfedc_ba98_7654_3210u64;
        let create = wide_frame(&mut host, vec![device, high, 1, iid, output], 1);
        let created = ready(process.invoke_frame(&mut host, &mut Backend, 68, create)).unwrap();
        assert_eq!(created.value, ReturnValue::HResult(0));
        assert_eq!(
            created.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 24 } else { 0 }
        );
        let fence = memory::pointer(&host, output).unwrap();
        let read = frame(&mut host, 512, &[fence], None);
        let completed = ready(process.invoke_frame(&mut host, &mut Backend, 8, read)).unwrap();
        assert_eq!(completed.value, ReturnValue::Unsigned64(high));
        for flags in [2, 3, 8, u32::MAX] {
            assert_eq!(
                call!(device, 68, &[0, flags.into(), iid, sentinel]),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        assert_eq!(
            call!(device, 68, &[0, 1, incompatible, sentinel]),
            Err(NO_INTERFACE)
        );
        assert_eq!(call!(device, 68, &[0, 1, iid, 0]), Ok(1));
        assert_eq!(
            call!(device, 67, &[0xdeadbeef, iid, sentinel]),
            Err(Error(0x80070006))
        );
        assert_eq!(
            call!(fence, 7, &[0, 0, 0, sentinel]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<8>(&host, sentinel).unwrap(), [0xaa; 8]);
        assert_eq!(
            call!(deferred, 147, &[fence, high]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(deferred, 148, &[fence, high]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            call!(context, 148, &[base, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(fence, 3, &[output]).unwrap();
        assert_eq!(memory::pointer(&host, output).unwrap(), base);
        call!(fence, 7, &[0, GENERIC_ALL.into(), 0, output]).unwrap();
        let handle = memory::pointer(&host, output).unwrap();
        call!(fence, 2, &[]).unwrap();
        call!(device, 67, &[handle, iid, output]).unwrap();
        let fence = memory::pointer(&host, output).unwrap();
        process.close_shared_fence_handle(handle).unwrap();
        assert_eq!(
            call!(device, 67, &[handle, iid, sentinel]),
            Err(Error(0x80070006))
        );
        assert_eq!(call!(fence, 8, &[]), Ok(high));
        let count = Arc::new(AtomicU32::new(0));
        let tally = count.clone();
        host.event = Some(Arc::new(move || {
            tally.fetch_add(1, Ordering::Relaxed);
        }));
        let watch = wide_frame(&mut host, vec![fence, high + 1, 75], 1);
        assert_eq!(
            ready(process.invoke_frame(&mut host, &mut Backend, 9, watch))
                .unwrap()
                .value,
            ReturnValue::HResult(0)
        );
        assert_eq!(count.load(Ordering::Relaxed), 0);
        let signal = wide_frame(&mut host, vec![context, fence, high + 1], 2);
        assert_eq!(
            ready(process.invoke_frame(&mut host, &mut Backend, 147, signal))
                .unwrap()
                .value,
            ReturnValue::HResult(0)
        );
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert_eq!(call!(fence, 8, &[]), Ok(high + 1));
        call!(context, 147, &[fence, 1]).unwrap();
        assert_eq!(call!(fence, 8, &[]), Ok(1));
        assert_eq!(count.load(Ordering::Relaxed), 1);
        loss.report();
        assert_eq!(call!(fence, 8, &[]), Ok(u64::MAX));
        assert_eq!(call!(context, 147, &[fence, 0]), Err(Error::DEVICE_REMOVED));
    }
}

#[test]
fn parked_queue_work_and_null_event_wait_release_the_renderer_and_cancel_on_retire() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let device = Device::new_for_process(
            factory.enum_adapter(0).unwrap(),
            &Backend,
            process.process_id(),
        )
        .unwrap();
        let fence = device.create_fence(0, 1).unwrap();
        let handle = fence
            .create_shared_handle(process.fence_broker(), crate::graphics::fence::GENERIC_ALL)
            .unwrap();
        let signal = process
            .fence_broker()
            .open(
                handle.token(),
                process.process_id(),
                crate::graphics::fence::GENERIC_ALL,
                device.dxgi_device().loss().clone(),
                device.dxgi_device().adapter().desc().luid,
            )
            .unwrap();
        let output = host.base + 64;
        process
            .output(
                &mut host,
                output,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext4,
            )
            .unwrap();
        let context = memory::pointer(&host, output).unwrap();
        process
            .output(&mut host, output, Object::Fence(fence), Interface::Fence)
            .unwrap();
        let fence = memory::pointer(&host, output).unwrap();
        let high = (1u64 << 59) + 9;
        // A parked signal cannot be redirected by recycling its guest fence address.
        let state = &device.2.thread_state;
        state.set_protected(true);
        state.enter(9).unwrap();
        let blocked = wide_frame(&mut host, vec![context, fence, high], 2);
        let parked = process
            .prepare_device_call(&host, 147, blocked)
            .unwrap()
            .unwrap();
        host.event = Some(std::sync::Arc::new(|| panic!("stale event")));
        let flush1 = frame(&mut host, 384, &[context, 0, 75], None);
        let parked_flush = process
            .prepare_device_call(&host, 144, flush1)
            .unwrap()
            .unwrap();
        state.leave(9).unwrap();
        host.event = Some(std::sync::Arc::new(|| panic!("replacement event")));
        let parked_flush = ready(parked_flush.wait()).unwrap();
        assert_eq!(
            ready(parked_flush.resume(&mut process, &mut host, &mut Backend)),
            Err(Error::INVALID_ARGUMENT)
        );
        let parked = ready(parked.wait()).unwrap();
        let replacement = device.create_fence(0, 0).unwrap();
        let other = process
            .export(Object::Fence(replacement.clone()), Interface::Fence)
            .unwrap();
        let original = host.interfaces.insert(fence, other).unwrap();
        assert_eq!(
            ready(parked.resume(&mut process, &mut host, &mut Backend)),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(replacement.completed_value(), 0);
        process.release(other).unwrap();
        host.interfaces.insert(fence, original);
        assert!(state.set_protected(false));
        let wait = wide_frame(&mut host, vec![context, fence, high], 2);
        let enqueued = ready(process.invoke_frame(&mut host, &mut Backend, 148, wait)).unwrap();
        assert_eq!(enqueued.value, ReturnValue::HResult(0));
        // DXGI queue events observe the same Wait. A nonblocking Map must never be parked.
        process
            .output(
                &mut host,
                output,
                Object::Device(device.clone()),
                Interface::DxgiDevice4,
            )
            .unwrap();
        let dxgi = memory::pointer(&host, output).unwrap();
        let enqueue = frame(&mut host, 384, &[dxgi, 75], None);
        let event_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wake = event_ready.clone();
        host.event = Some(std::sync::Arc::new(move || {
            wake.store(true, std::sync::atomic::Ordering::Release)
        }));
        assert!(
            process
                .prepare_device_call(&host, 16, enqueue)
                .unwrap()
                .is_none()
        );
        let queued = ready(process.invoke_frame(&mut host, &mut Backend, 16, enqueue)).unwrap();
        assert_eq!(queued.value, ReturnValue::HResult(0));
        // Closing or recycling the numeric handle must not redirect the queued event.
        host.event = None;
        assert!(!event_ready.load(std::sync::atomic::Ordering::Acquire));
        let map = frame(&mut host, 384, &[context, 0, 0, 1, 0x10_0000, 0], None);
        assert!(
            process
                .prepare_device_call(&host, ContextMethod::Map as u32, map)
                .unwrap()
                .is_none()
        );
        let flush = frame(&mut host, 384, &[context], None);
        let mut flush = pin!(
            process
                .prepare_device_call(&host, ContextMethod::Flush as u32, flush)
                .unwrap()
                .unwrap()
                .wait()
        );
        let event = wide_frame(&mut host, vec![fence, high, 0], 1);
        let mut parked = pin!(process.prepare_fence_wait(&host, event).unwrap().wait());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(parked.as_mut().poll(&mut cx).is_pending());
        assert!(flush.as_mut().poll(&mut cx).is_pending());
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, fence, 8, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut Backend,
                context,
                ContextMethod::GetType as u32,
                &[]
            )),
            Ok(0)
        );
        signal.signal(high).unwrap();
        signal.signal(0).unwrap();
        let done = ready(parked).unwrap();
        assert_eq!(done.value, ReturnValue::HResult(0));
        assert_eq!(
            done.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 16 } else { 0 }
        );
        assert!(event_ready.load(std::sync::atomic::Ordering::Acquire));
        let work = ready(flush).unwrap();
        assert_eq!(
            ready(work.resume(&mut process, &mut host, &mut Backend))
                .unwrap()
                .value,
            ReturnValue::Void
        );
        let wakes = Arc::new(WakeCount::default());
        let wake = Waker::from(wakes.clone());
        let mut canceled = pin!(process.prepare_fence_wait(&host, event).unwrap().wait());
        assert!(
            canceled
                .as_mut()
                .poll(&mut Context::from_waker(&wake))
                .is_pending()
        );
        signal.signal(high).unwrap();
        signal.signal(0).unwrap();
        process.retire(&mut host);
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
        assert_eq!(
            ready(canceled).unwrap().value,
            ReturnValue::HResult(Error::DEVICE_REMOVED.0)
        );
        assert_eq!(signal.completed_value(), 0);
    }
}

#[test]
fn guest_fences_share_both_directions_across_11_and_12_and_outlive_closed_tokens() {
    use crate::graphics::fence::GENERIC_ALL;
    struct SharedBackend(crate::graphics::DeviceLoss);
    impl Renderer for SharedBackend {
        fn device_loss(&self) -> Option<crate::graphics::DeviceLoss> {
            Some(self.0.clone())
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    let mut gpu = SharedBackend(Default::default());
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for from11 in [true, false] {
            let mut host = Guest::new(width);
            let mut process = Process::new(factory());
            let out = host.base + 64;
            let sentinel = host.store(88, &[0xaa; 8]);
            let iid11 = host.store(112, &Interface::Fence.iid());
            let iid12 = host.store(128, &Interface::Fence12.iid());
            let queue_iid = host.store(144, &Interface::CommandQueue12.iid());
            let desc = host.store(160, &[0; 16]);
            process.bind_d3d12_device(&mut host, &gpu, 0, out).unwrap();
            let native = memory::pointer(&host, out).unwrap();
            macro_rules! call {
                ($receiver:expr,$slot:expr,$args:expr) => {
                    ready(process.invoke(&mut host, &mut gpu, $receiver, $slot, $args))
                };
            }
            call!(native, 8, &[desc, queue_iid, out]).unwrap();
            let queue = memory::pointer(&host, out).unwrap();
            process
                .bind_d3d11_on12_device(&mut host, &gpu, native, &[queue], 1, out)
                .unwrap();
            let wrapper = memory::pointer(&host, out).unwrap();
            let iid5 = host.store(192, &Interface::Device5.iid());
            call!(wrapper, 0, &[iid5, out]).unwrap();
            let device = memory::pointer(&host, out).unwrap();
            let (creator, create, source_iid, opener, open, dest_iid) = if from11 {
                (device, 68, iid11, native, 32, iid12)
            } else {
                (native, 36, iid12, device, 67, iid11)
            };
            call!(creator, create, &[7, 1, source_iid, out]).unwrap();
            let source = memory::pointer(&host, out).unwrap();
            for access in [0, GENERIC_ALL] {
                let target = if access == 0 { sentinel } else { out };
                let result = if from11 {
                    call!(source, 7, &[0, access.into(), 0, target])
                } else {
                    call!(native, 31, &[source, 0, access.into(), 0, target])
                };
                assert_eq!(
                    result,
                    if access == 0 {
                        Err(Error::INVALID_ARGUMENT)
                    } else {
                        Ok(0)
                    }
                );
            }
            let token = memory::pointer(&host, out).unwrap();
            call!(opener, open, &[token, dest_iid, out]).unwrap();
            let dest = memory::pointer(&host, out).unwrap();
            let (fence11, fence12) = if from11 {
                (source, dest)
            } else {
                (dest, source)
            };
            assert_eq!(call!(dest, 8, &[]), Ok(7));
            process.close_shared_fence_handle(token).unwrap();
            assert_eq!(
                call!(opener, open, &[token, dest_iid, sentinel]),
                Err(Error(0x80070006))
            );
            assert_eq!(&host.memory[88..96], &[0xaa; 8]);
            call!(queue, 14, &[fence12, 17]).unwrap();
            assert_eq!(call!(fence11, 8, &[]), Ok(17));
            call!(fence11, 2, &[]).unwrap();
            call!(queue, 14, &[fence12, 19]).unwrap();
            assert_eq!(call!(fence12, 8, &[]), Ok(19));
            call!(fence12, 2, &[]).unwrap();
        }
    }
}

#[test]
fn guest_map_waiting_for_last_writer_cancels_on_loss_without_publishing_or_late_unmap() {
    use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess};
    use crate::graphics::{DeviceLoss, modern::BufferMemory};
    struct Pending(DeviceLoss);
    impl Renderer for Pending {
        fn device_loss(&self) -> Option<DeviceLoss> {
            Some(self.0.clone())
        }
        async fn synchronize_modern_buffer(
            &mut self,
            memory: &BufferMemory,
        ) -> std::result::Result<(), RenderError> {
            assert!(memory.cpu_contents().is_none());
            self.0.while_live(std::future::pending()).await
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let loss = DeviceLoss::default();
        let mut gpu = Pending(loss.clone());
        let device = Device::new(factory().enum_adapter(0).unwrap(), &gpu);
        let source = device
            .create_buffer(
                BufferDesc {
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    byte_width: 16,
                },
                Some(&[0x45; 16]),
            )
            .unwrap();
        source.1.memory.mark_gpu_write();
        let out = h.base + 64;
        p.output(
            &mut h,
            out,
            Object::Immediate(device.immediate_context()),
            Interface::DeviceContext,
        )
        .unwrap();
        let context = memory::pointer(&h, out).unwrap();
        p.output(&mut h, out, Object::Buffer(source), Interface::Buffer)
            .unwrap();
        let buffer = memory::pointer(&h, out).unwrap();
        h.store(64, &[0xcd; 16]);
        let args = [buffer, 0, 1, 0, out];
        {
            let mut map =
                pin!(p.invoke(&mut h, &mut gpu, context, ContextMethod::Map as u32, &args));
            let wakes = Arc::new(WakeCount::default());
            let wake = Waker::from(wakes.clone());
            let mut cx = Context::from_waker(&wake);
            assert!(map.as_mut().poll(&mut cx).is_pending());
            assert_eq!(wakes.0.load(Ordering::Relaxed), 0);
            loss.report();
            assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
            assert_eq!(
                map.as_mut().poll(&mut cx),
                Poll::Ready(Err(Error::DEVICE_REMOVED))
            );
        }
        assert_eq!(
            ready(p.invoke(
                &mut h,
                &mut gpu,
                context,
                ContextMethod::Unmap as u32,
                &[buffer, 0]
            )),
            Err(Error::INVALID_CALL)
        );
        assert!(!h.mapped);
        assert_eq!(&h.memory[64..80], &[0xcd; 16]);
    }
}
