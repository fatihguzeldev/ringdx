use super::*;
use crate::dxcore::{D3D11_GRAPHICS, GPU};

fn entry(luid: u64) -> dxgi::AdapterSnapshot {
    let mut meta = dxgi::AdapterMetadata::default();
    meta.supports_d3d11_graphics = true;
    dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(luid), vec![]).with_metadata(meta)
}

fn method(process: &mut Process, host: &mut Guest, slot: u32, words: &[u64]) -> ReturnValue {
    let frame = frame(host, 800, words, None);
    let completion = ready(process.invoke_frame(host, &mut Backend, slot, frame)).unwrap();
    if !matches!(completion.value, ReturnValue::NonContinuableException(_)) {
        let bytes = if host.width == PointerWidth::Bits32 {
            words.len() as u32 * 4
        } else {
            0
        };
        assert_eq!(completion.x86_stack_argument_bytes, bytes);
    }
    completion.value
}

fn create(process: &mut Process, host: &mut Guest) -> u64 {
    let iid = host.store(0, &Interface::DxCoreFactory.iid());
    let out = host.base + 64;
    let export = frame(host, 800, &[iid, out], None);
    let result = ready(process.invoke_export(
        host,
        &mut Backend,
        Export::DxCoreCreateAdapterFactory,
        export,
    ))
    .unwrap();
    assert_eq!(result.value, ReturnValue::HResult(0));
    memory::pointer(host, out).unwrap()
}

#[test]
fn dxcore_export_preserves_session_identity_and_windows_layouts_on_both_widths() {
    use ReturnValue::{HResult, Unsigned};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let registry = dxgi::AdapterRegistry::new(vec![entry(23)]).unwrap();
        let mut process = Process::new(registry.create_factory());
        let factory = create(&mut process, &mut guest);
        let factory_iid = guest.store(0, &Interface::DxCoreFactory1.iid());
        let adapter_iid = guest.store(16, &Interface::DxCoreAdapter.iid());
        let list_iid = guest.store(32, &Interface::DxCoreList.iid());
        let luid = guest.store(48, &23u64.to_le_bytes());
        let out = guest.base + 64;
        let attributes = guest.store(80, &D3D11_GRAPHICS);
        guest.store(96, &GPU);
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                3,
                &[factory, 2, attributes, list_iid, out]
            ),
            HResult(0)
        );
        let list = memory::pointer(&guest, out).unwrap();
        assert_eq!(method(&mut process, &mut guest, 4, &[list]), Unsigned(1));
        assert_eq!(
            method(&mut process, &mut guest, 3, &[list, 0, adapter_iid, out]),
            HResult(0)
        );
        let adapter = memory::pointer(&guest, out).unwrap();
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                4,
                &[factory, luid, adapter_iid, out]
            ),
            HResult(0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), adapter);
        assert_eq!(method(&mut process, &mut guest, 2, &[factory]), Unsigned(0));
        assert_eq!(
            method(&mut process, &mut guest, 12, &[adapter, factory_iid, out]),
            HResult(0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), factory);
        guest.store(64, &[0xcd; 16]);
        assert_eq!(
            method(&mut process, &mut guest, 7, &[adapter, 0, out]),
            HResult(0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), 8);
        assert_eq!(guest.memory[64 + memory::pointer_bytes(&guest)], 0xcd);
        assert_eq!(
            method(&mut process, &mut guest, 6, &[adapter, 0, 7, out]),
            HResult(Error::INVALID_ARGUMENT.0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), 8);
        assert_eq!(
            method(&mut process, &mut guest, 13, &[adapter, 0, 0, 0, 16, out]),
            HResult(0)
        );
        assert_eq!(&guest.memory[64..80], &23u128.to_le_bytes());
        let size = if width == PointerWidth::Bits32 {
            16u64
        } else {
            24
        };
        let name = guest.store(352, &[0xfa; 16]);
        let input = guest.store(320, &[0; 24]);
        guest.store(328, &8u32.to_le_bytes());
        guest.store(
            320 + size as usize - memory::pointer_bytes(&guest),
            &name.to_le_bytes()[..memory::pointer_bytes(&guest)],
        );
        for (len, capacity, hr) in [
            (0, 4, Error::INVALID_ARGUMENT),
            (size - 1, 4, Error::INVALID_ARGUMENT),
            (size + 1, 4, Error::INVALID_ARGUMENT),
            (size, 3, Error::INVALID_ARGUMENT),
            (size, 4, Error::UNSUPPORTED),
        ] {
            assert_eq!(
                method(
                    &mut process,
                    &mut guest,
                    13,
                    &[adapter, 17, len, input, capacity, out]
                ),
                HResult(hr.0)
            );
            assert_eq!(&guest.memory[64..80], &23u128.to_le_bytes());
            assert_eq!(&guest.memory[352..368], &[0xfa; 16]);
        }
        guest.store(320 + size as usize - memory::pointer_bytes(&guest), &[0; 8]);
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                13,
                &[adapter, 17, size, input, 4, out]
            ),
            HResult(POINTER.0)
        );
        let details = guest.store(160, &[0; 8]);
        let input = guest.store(168, &42u64.to_le_bytes());
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                11,
                &[adapter, 1, 8, details, 8, input]
            ),
            HResult(0)
        );
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                9,
                &[adapter, 1, 8, details, 36, out]
            ),
            HResult(0)
        );
        assert_eq!(&guest.memory[88..96], &42u64.to_le_bytes());
        assert_eq!(&guest.memory[96..100], &[0; 4]);
        assert_eq!(
            method(&mut process, &mut guest, 4, &[factory, luid, list_iid, out]),
            HResult(NO_INTERFACE.0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), 0);
        registry.publish(vec![entry(24)]).unwrap();
        assert_eq!(method(&mut process, &mut guest, 5, &[list]), Unsigned(1));
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                4,
                &[factory, luid, adapter_iid, out]
            ),
            HResult(Error::DEVICE_REMOVED.0)
        );
        assert_eq!(
            method(&mut process, &mut guest, 6, &[adapter, 0, 8, out]),
            HResult(0)
        );
        assert_eq!(&guest.memory[64..72], &23u64.to_le_bytes());
    }
}

#[test]
fn dxcore_notifications_publish_before_dispatch_and_do_not_outlive_the_guest() {
    use ReturnValue::{HResult, NonContinuableException, Unsigned};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let registry = dxgi::AdapterRegistry::new(vec![entry(23)]).unwrap();
        let mut process = Process::new(registry.create_factory());
        let factory = create(&mut process, &mut guest);
        let adapter_iid = guest.store(16, &Interface::DxCoreAdapter1.iid());
        let list_iid = guest.store(32, &Interface::DxCoreList.iid());
        let luid = guest.store(48, &23u64.to_le_bytes());
        let out = guest.base + 64;
        let cookie = guest.base + 512;
        let callback = guest.base + 600;
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                8,
                &[factory, 0, 1, 0, list_iid, out]
            ),
            HResult(0)
        );
        let list = memory::pointer(&guest, out).unwrap();
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                4,
                &[factory, luid, adapter_iid, out]
            ),
            HResult(0)
        );
        let adapter = memory::pointer(&guest, out).unwrap();
        let register = |process: &mut Process, guest: &mut Guest, object, kind, result| {
            assert_eq!(
                method(
                    process,
                    guest,
                    6,
                    &[factory, object, kind, callback, 99, cookie]
                ),
                HResult(result)
            );
            let id = u32::from_le_bytes(memory::read(guest, cookie).unwrap());
            assert_eq!(id != 0, result == 0);
            id
        };
        register(&mut process, &mut guest, list, 2, Error::INVALID_ARGUMENT.0);
        register(&mut process, &mut guest, adapter, 3, Error::INVALID_CALL.0);
        let budget = register(&mut process, &mut guest, adapter, 2, 0);
        assert_eq!(*guest.core_events.borrow(), [0, 0, budget, 2]);
        assert_eq!(
            method(&mut process, &mut guest, 2, &[adapter]),
            NonContinuableException(Error::INVALID_CALL.0)
        );
        let native = registry.adapter_with_luid(23).unwrap();
        native.set_memory_budget(512).unwrap();
        assert_eq!(
            method(&mut process, &mut guest, 7, &[factory, budget.into()]),
            HResult(0)
        );
        native.set_memory_budget(1024).unwrap();
        assert_eq!(*guest.core_events.borrow(), [0, 0, budget, 2, 2]);
        guest.core_events.borrow_mut().clear();
        let stale = register(&mut process, &mut guest, list, 0, 0);
        let removed = register(&mut process, &mut guest, adapter, 1, 0);
        registry.publish(vec![entry(24)]).unwrap();
        registry.publish(vec![entry(25)]).unwrap();
        let late = register(&mut process, &mut guest, list, 0, 0);
        assert_eq!(*guest.core_events.borrow(), [stale, removed, 0, 1, late, 0]);
        for id in [stale, removed, late] {
            assert_eq!(
                method(&mut process, &mut guest, 7, &[factory, id.into()]),
                HResult(0)
            );
        }
        assert_eq!(method(&mut process, &mut guest, 2, &[adapter]), Unsigned(0));
        guest.store(48, &25u64.to_le_bytes());
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                4,
                &[factory, luid, adapter_iid, out]
            ),
            HResult(0)
        );
        let live = memory::pointer(&guest, out).unwrap();
        register(&mut process, &mut guest, live, 2, 0);
        process.retire(&mut guest);
        guest.core_events.borrow_mut().clear();
        registry
            .adapter_with_luid(25)
            .unwrap()
            .set_memory_budget(128)
            .unwrap();
        assert!(guest.core_events.borrow().is_empty());
    }
}

#[test]
fn dxcore_exit_retires_reservations_but_keeps_live_backings_charged() {
    let registry = dxgi::AdapterRegistry::new(vec![entry(1)]).unwrap();
    let process = Process::new(registry.create_factory());
    registry.publish(vec![entry(2)]).unwrap();
    let adapter = registry.adapter_with_luid(2).unwrap();
    let id = process.process_id();
    adapter.set_video_memory_reservation(id, 0, 0, 100).unwrap();
    let _owned_elsewhere = adapter.charge(id, 64).unwrap();
    drop(process);
    let info = adapter.query_video_memory_info(id, 0, 0).unwrap();
    assert_eq!(info.current_usage, 64);
    assert_eq!(info.current_reservation, 0);
}

#[test]
fn dxcore_oversized_values_reuse_storage_without_partial_guest_writes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let registry = dxgi::AdapterRegistry::new(vec![entry(23)]).unwrap();
        let mut process = Process::new(registry.create_factory());
        let adapter = crate::dxcore::Factory::new(&process.factory)
            .adapter_by_luid(23)
            .unwrap();
        let out = host.base + 128;
        let query = |p: &mut Process, h: &mut Guest, n, out| {
            p.dxcore_call(
                h,
                Object::CoreAdapter(adapter.clone()),
                6,
                memory::Arguments::new(&[0, n, out]),
            )
        };
        let mut previous = None;
        for len in [384, 640, 385, 640, 384] {
            host.memory[128..769].fill(0xab);
            process.core_value.fill(0xaa);
            query(&mut process, &mut host, len, out).unwrap();
            assert_eq!(&host.memory[128..136], &23u64.to_le_bytes());
            assert!(host.memory[136..128 + len as usize].iter().all(|b| *b == 0));
            assert_eq!(host.memory[128 + len as usize], 0xab);
            if len > 384 {
                let allocation = (process.core_value.as_ptr(), process.core_value.capacity());
                assert_eq!(previous.get_or_insert(allocation), &allocation);
            }
        }
        let old = host.memory.clone();
        assert_eq!(
            query(&mut process, &mut host, 7, out),
            Err(Error::INVALID_ARGUMENT)
        );
        assert!(query(&mut process, &mut host, 640, out + 512).is_err());
        assert_eq!(host.memory, old);
    }
}

#[test]
fn dxcore_warm_property_queries_hold_scratch_capacity() {
    use std::time::Instant;
    for count in [1, 2, 8] {
        let mut host = Guest::new(PointerWidth::Bits64);
        let registry = dxgi::AdapterRegistry::new((1..=count).map(entry).collect()).unwrap();
        let mut process = Process::new(registry.create_factory());
        let factory = crate::dxcore::Factory::new(&process.factory);
        let adapters: Vec<_> = (1..=count)
            .map(|luid| factory.adapter_by_luid(luid).unwrap())
            .collect();
        let args = [0, 640, host.base + 128];
        let mut query = |index: usize| {
            process
                .dxcore_call(
                    &mut host,
                    Object::CoreAdapter(adapters[index % adapters.len()].clone()),
                    6,
                    memory::Arguments::new(&args),
                )
                .unwrap();
        };
        let cold = Instant::now();
        query(0);
        let cold = cold.elapsed();
        let mut samples = Vec::with_capacity(100_000);
        for index in 0..100_000 {
            let t = Instant::now();
            query(index);
            samples.push(t.elapsed());
        }
        samples.sort_unstable();
        eprintln!(
            "DXCore {count} adapters, cold {cold:?}, hot p95 {:?}",
            samples[94_999]
        );
        assert_eq!(process.core_value.len(), 640);
        assert_eq!(
            u64::from_le_bytes(host.memory[128..136].try_into().unwrap()),
            count
        );
    }
}

#[path = "tests_adapter_cost.rs"]
mod cost;

#[test]
fn retirement_during_a_budget_callback_cancels_already_queued_delivery() {
    use ReturnValue::{HResult, NonContinuableException, Unsigned};
    use std::process::Command;

    // Exercise the fatal contract in a separate process. The transport here
    // is the test Host, so no actual guest machine code runs in this test.
    const CHILD: &str = "RINGDX_DXCORE_CALLBACK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current().name().unwrap().to_owned();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("6 callback cases completed"), "{stdout}");
        print!("{stdout}");
        return;
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for retire_thread in [0, 1, 2] {
            let registry = dxgi::AdapterRegistry::new(vec![entry(23)]).unwrap();
            let native = registry.adapter_with_luid(23).unwrap();
            let mut p = Process::new(registry.create_factory());
            let mut h = Guest::new(width);
            h.guest_thread = 1;
            let f = create(&mut p, &mut h);
            let iid = h.store(16, &Interface::DxCoreAdapter.iid());
            let luid = h.store(48, &23u64.to_le_bytes());
            let out = h.base + 64;
            assert_eq!(method(&mut p, &mut h, 4, &[f, luid, iid, out]), HResult(0));
            let a = memory::pointer(&h, out).unwrap();
            let cookie = h.base + 512;
            let callback = h.base + 600;
            let parked = Rc::new(RefCell::<Option<(Process, Guest)>>::default());
            let parked_weak = Rc::downgrade(&parked);
            let signal = native.clone();
            h.core_handler = Some(Rc::new(move || {
                let cell = parked_weak.upgrade().unwrap();
                let mut state = cell.borrow_mut();
                let Some((p, h)) = state.as_mut() else {
                    // Initial delivery is synchronous with registration.
                    return;
                };
                assert_eq!(h.guest_thread, 1);
                // This signal arrives before the first invocation returns.
                signal.set_memory_budget(2048).unwrap();
                if retire_thread == 0 {
                    assert_eq!(
                        method(p, h, 2, &[a]),
                        NonContinuableException(Error::INVALID_CALL.0)
                    );
                    let (owned, mut guest) = state.take().unwrap();
                    owned.retire(&mut guest);
                } else {
                    h.guest_thread = retire_thread;
                    let id = u32::from_le_bytes(memory::read(h, cookie).unwrap());
                    assert_eq!(method(p, h, 7, &[f, id.into()]), HResult(0));
                    assert_eq!(
                        method(p, h, 7, &[f, id.into()]),
                        HResult(Error::INVALID_ARGUMENT.0)
                    );
                    h.guest_thread = 1;
                }
            }));
            assert_eq!(
                method(&mut p, &mut h, 6, &[f, a, 2, callback, 99, cookie]),
                HResult(0)
            );
            let id = u32::from_le_bytes(memory::read(&h, cookie).unwrap());
            assert_ne!(id, 0);
            assert_eq!(*h.core_events.borrow(), [id, 2]);
            let events = h.core_events.clone();
            parked.replace(Some((p, h)));
            native.set_memory_budget(1024).unwrap();
            native.set_memory_budget(4096).unwrap();
            assert_eq!(*events.borrow(), [id, 2, 2]);
            if retire_thread != 0 {
                let (mut p, mut h) = parked.take().unwrap();
                assert!(p.core_notifications.is_empty());
                assert_eq!(method(&mut p, &mut h, 2, &[a]), Unsigned(0));
            } else {
                assert!(parked.borrow().is_none());
            }
        }
    }
    println!("6 callback cases completed");
}

#[test]
fn one_headless_adapter_and_tied_preferences_keep_snapshot_order_and_identity() {
    let only = entry(1).with_preferences(true, true);
    let registry = dxgi::AdapterRegistry::new(vec![only.clone()]).unwrap();
    let first = registry.create_factory();
    let original = first.enum_adapter(0).unwrap();
    assert!(matches!(
        original.enum_output(0),
        Err(dxgi::Error::NOT_FOUND)
    ));
    let order = |factory: &dxgi::Factory, preference, expected: &[u64]| {
        for (i, &luid) in expected.iter().enumerate() {
            let adapter = factory
                .enum_adapter_by_gpu_preference(i as u32, preference)
                .unwrap();
            assert_eq!(adapter.desc().luid, luid);
            assert!(adapter.same_identity(&factory.adapter_with_luid(luid).unwrap()));
        }
        assert!(matches!(
            factory.enum_adapter_by_gpu_preference(expected.len() as u32, preference),
            Err(dxgi::Error::NOT_FOUND)
        ));
    };
    for p in 0..=2 {
        order(&first, p, &[1]);
    }
    let low = |id| entry(id).with_preferences(true, false);
    let high = |id| entry(id).with_preferences(false, true);
    registry
        .publish(vec![entry(1), high(4), low(3), high(5), low(2)])
        .unwrap();
    let second = registry.create_factory();
    order(&second, 0, &[1, 4, 3, 5, 2]);
    order(&second, 1, &[3, 2, 1, 4, 5]);
    order(&second, 2, &[4, 5, 1, 3, 2]);
    assert!(!first.is_current());
    assert!(second.enum_adapter(0).unwrap().same_identity(&original));
    let retired = second.enum_adapter(3).unwrap();
    registry.publish(vec![low(2), only, high(4)]).unwrap();
    let last = registry.create_factory();
    assert!(original.is_valid() && last.enum_adapter(1).unwrap().same_identity(&original));
    assert!(!retired.is_valid());
    order(&first, 2, &[1]);
    order(&second, 2, &[4, 5, 1, 3, 2]);
    order(&last, 2, &[1, 4, 2]);
}
