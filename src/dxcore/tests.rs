use super::*;
use dxgi::{AdapterDesc, AdapterMetadata, AdapterRegistry, AdapterSnapshot};

fn entry(luid: u64, d3d11: bool, d3d12: bool) -> AdapterSnapshot {
    let mut meta = AdapterMetadata::default().with_description("GPU Δ\0tail");
    meta.supports_d3d11_graphics = d3d11;
    meta.supports_d3d12_graphics = d3d12;
    meta.supports_d3d12_compute = d3d12;
    if d3d12 {
        meta.class = AdapterClass::Hardware;
    }
    AdapterSnapshot::new(AdapterDesc::new(luid), vec![])
        .with_metadata(meta)
        .with_preferences(luid == 1, luid == 2)
}

#[test]
fn filters_freeze_order_and_only_matching_changes_make_a_list_stale() {
    let a = entry(1, true, false);
    let b = entry(2, true, true);
    let c = entry(3, false, true);
    let registry = AdapterRegistry::new(vec![a.clone(), b.clone()]).unwrap();
    let factory = Factory::new(&registry.create_factory());
    assert!(factory.same_object(&Factory::new(&registry.create_factory())));
    let list = factory.create_adapter_list(&[D3D11_GRAPHICS, GPU]).unwrap();
    assert_eq!(list.adapter_count(), 2);
    let first = || list.adapter(0).unwrap().0.desc().luid;
    assert_eq!(first(), 1);
    assert_eq!(list.sort(&[]), Err(Error::INVALID_ARGUMENT));
    list.sort(&[88, 0, 1]).unwrap();
    assert_eq!(first(), 2);
    list.sort(&[88]).unwrap();
    assert_eq!(first(), 2);
    list.sort(&[1, 2]).unwrap();
    assert_eq!(first(), 1);
    assert_eq!(
        factory
            .create_adapter_list(&[[0; 16]])
            .unwrap()
            .adapter_count(),
        0
    );
    assert_eq!(
        factory
            .create_adapter_list(&[D3D11_GRAPHICS, D3D12_GRAPHICS])
            .unwrap()
            .adapter_count(),
        1
    );
    assert!(factory.create_adapter_list(&[]).is_err());
    assert!(factory.create_adapter_list_by_workload(0, 4, 0).is_err());
    assert_eq!(
        factory
            .create_adapter_list_by_workload(1, 3, 1)
            .unwrap()
            .adapter_count(),
        1
    );
    assert_eq!(
        factory
            .create_adapter_list_by_workload(2, 0, 0)
            .unwrap()
            .adapter_count(),
        0
    );
    registry
        .publish(vec![b.clone(), a.clone(), c.clone()])
        .unwrap();
    assert!(!list.is_stale());
    assert_eq!(first(), 1);
    registry
        .publish(vec![b.clone(), a.clone(), c.clone(), entry(4, true, false)])
        .unwrap();
    assert!(list.is_stale());
    assert_eq!(list.adapter_count(), 2);
    assert_eq!(
        factory
            .create_adapter_list_by_workload(0, 0, 0)
            .unwrap()
            .adapter_count(),
        4
    );
    let old = factory.adapter_by_luid(1).unwrap();
    registry.publish(vec![b, c]).unwrap();
    assert_eq!(list.adapter(0).err(), Some(Error::DEVICE_REMOVED));
    assert_eq!(list.adapter(2).err(), Some(Error::INVALID_ARGUMENT));
    assert_eq!(
        factory.adapter_by_luid(1).err(),
        Some(Error::DEVICE_REMOVED)
    );
    assert_eq!(
        factory.adapter_by_luid(99).err(),
        Some(Error::INVALID_ARGUMENT)
    );
    assert!(!old.is_valid());
    assert!(old.is_attribute_supported(&D3D11_GRAPHICS));
    let mut data = [0xff; 12];
    old.property(2, &mut data).unwrap();
    assert_eq!(&data[..7], "GPU Δ\0".as_bytes());
    assert_eq!(data[7..], [0; 5]);
    assert_eq!(
        old.query_state(0, 0, &[], &mut data),
        Err(Error::DEVICE_REMOVED)
    );
}

#[test]
fn budget_and_property_writes_are_atomic_and_share_the_live_ledger() {
    let registry = AdapterRegistry::new(vec![entry(1, true, false)]).unwrap();
    let dxgi = registry.create_factory();
    let native = dxgi.adapter_with_luid(1).unwrap();
    let adapter = Factory::new(&dxgi).adapter_by_luid(1).unwrap();
    let mut data = [0x55; 36];
    assert_eq!(
        adapter.property(0, &mut data[..4]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(adapter.property(11, &mut data), Err(Error::UNSUPPORTED));
    assert_eq!(adapter.property(18, &mut data), Err(Error::INVALID_CALL));
    assert_eq!(
        adapter.query_state(5, 1, &[0; 4], &mut data),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(data, [0x55; 36]);
    let storage = Rc::new(native.charge(5, 100).unwrap());
    let alias = Rc::clone(&storage);
    adapter
        .set_state(5, 1, &[0; 8], &80u64.to_le_bytes())
        .unwrap();
    assert_eq!(
        native
            .query_video_memory_info(5, 0, 0)
            .unwrap()
            .current_reservation,
        80
    );
    drop(storage);
    adapter.query_state(5, 1, &[0; 8], &mut data).unwrap();
    assert_eq!(&data[8..16], &100u64.to_le_bytes());
    assert_eq!(&data[24..32], &80u64.to_le_bytes());
    assert_eq!(&data[32..], &[0; 4]);
    drop(alias);
    assert_eq!(
        native
            .query_video_memory_info(5, 0, 0)
            .unwrap()
            .current_usage,
        0
    );
}

#[test]
fn reentrant_publication_cannot_hide_a_transient_matching_arrival() {
    let existing = entry(1, true, false);
    let registry = AdapterRegistry::new(vec![existing.clone()]).unwrap();
    let _earlier = registry
        .observe_adapters({
            let registry = registry.clone();
            let existing = existing.clone();
            move || {
                if registry.adapter_with_luid(2).is_ok() {
                    registry.publish(vec![existing.clone()]).unwrap();
                }
            }
        })
        .unwrap();
    let list = Factory::new(&registry.create_factory())
        .create_adapter_list(&[GPU])
        .unwrap();
    registry
        .publish(vec![existing, entry(2, true, false)])
        .unwrap();
    assert!(list.is_stale());
    assert!(list.adapter(0).unwrap().is_valid());
}

#[test]
fn budget_dispatch_serializes_reentry_and_checks_validity_before_replay() {
    let registry = AdapterRegistry::new(vec![entry(1, true, false)]).unwrap();
    let adapter = Factory::new(&registry.create_factory())
        .adapter_by_luid(1)
        .unwrap();
    let calls = Rc::new(Cell::new(0));
    let notification = Notification::budget(
        &adapter,
        Rc::new({
            let calls = calls.clone();
            let adapter = adapter.clone();
            move || {
                calls.set(calls.get() + 1);
                match calls.get() {
                    1 => {
                        adapter.dxgi_adapter().set_memory_budget(10).unwrap();
                        assert_eq!(calls.get(), 1);
                    }
                    2 => {
                        adapter.dxgi_adapter().set_memory_budget(20).unwrap();
                        registry.publish(vec![entry(2, true, false)]).unwrap();
                    }
                    _ => panic!("delivered a queued event after withdrawal"),
                }
            }
        }),
    )
    .unwrap();
    notification.activate();
    assert_eq!(calls.get(), 2);
}
