//! Native adapter workloads. The measured operations use frozen registry
//! records and guest storage. No renderer is available to any of them.
use super::*;
use crate::{dxcore, test_alloc};
use std::{hint::black_box, time::Instant};

fn once<T>(operation: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let (result, alloc) = test_alloc::measure(operation);
    println!("initial_ns={} {alloc:?}", start.elapsed().as_nanos());
    result
}

fn hot<T>(name: &str, mut op: impl FnMut(usize) -> T) {
    const CALLS: usize = 100_000;
    for i in 0..120 {
        black_box(op(i));
    }
    let mut times = vec![0u64; CALLS];
    let (_, stats) = test_alloc::measure(|| {
        for (i, t) in times.iter_mut().enumerate() {
            let start = Instant::now();
            black_box(op(black_box(i)));
            *t = start.elapsed().as_nanos() as u64;
        }
    });
    let groups: Vec<_> = times
        .chunks_exact(1000)
        .map(|g| g.iter().sum::<u64>())
        .collect();
    times.sort_unstable();
    println!(
        "{name} calls={CALLS} p50_ns={} p95_ns={} p99_ns={} worst_1000_ns={} {stats:?} gpu_calls=0 groups_ns={groups:?}",
        times[49_999],
        times[94_999],
        times[98_999],
        groups.iter().max().unwrap()
    );
    assert_eq!(stats, test_alloc::Stats::default());
}

#[test]
#[ignore = "native property, state, ordinal and list profile"]
fn property_state_and_ordinal_reads_use_only_cached_records() {
    for count in [1, 2, 8] {
        println!("DXCore adapters={count} cold registry+list");
        let (registry, mut process, list) = once(|| {
            let registry = dxgi::AdapterRegistry::new((1..=count).map(entry).collect()).unwrap();
            let process = Process::new(registry.create_factory());
            let list = dxcore::Factory::new(&process.factory)
                .create_adapter_list(&[D3D11_GRAPHICS])
                .unwrap();
            (registry, process, list)
        });
        assert_eq!(list.adapter_count() as u64, count);
        let mut guest = Guest::new(PointerWidth::Bits64);
        let out = guest.base + 128;
        let details = guest.store(96, &[0; 8]);
        let size = count as usize;
        let adapters: Vec<_> = (0..count as u32)
            .map(|i| list.adapter(i).unwrap())
            .collect();
        for (label, slot, args) in [
            ("property", 6, &[0, 640, out][..]),
            ("budget", 9, &[1, 8, details, 32, out][..]),
        ] {
            hot(label, |i| {
                process
                    .dxcore_call(
                        &mut guest,
                        Object::CoreAdapter(adapters[i % size].clone()),
                        slot,
                        memory::Arguments::new(args),
                    )
                    .unwrap()
            });
            let value = u64::from_le_bytes(memory::read(&guest, out).unwrap());
            if slot == 6 {
                assert_eq!(value, count);
            } else {
                assert_eq!(
                    value,
                    adapters[size - 1]
                        .dxgi_adapter()
                        .query_video_memory_info(process.process_id(), 0, 0)
                        .unwrap()
                        .budget
                );
            }
        }
        hot("ordinal", |i| list.adapter((i % size) as u32).unwrap());
        println!("DXCore adapters={count} first replacement");
        let replacement = once(|| {
            registry
                .publish((1..=count).map(|i| entry(count + i)).collect())
                .unwrap();
            list.factory()
                .create_adapter_list(&[D3D11_GRAPHICS])
                .unwrap()
        });
        assert!(list.is_stale());
        assert_eq!(replacement.adapter_count(), list.adapter_count());
        assert!(!replacement.is_stale());
    }
}

#[test]
#[ignore = "native four-generation enumeration, budget and keyed transfers"]
fn two_factories_four_snapshots_and_uncontended_transfers() {
    use dxgi::{AdapterClass, KeyedOwner, KeyedState};
    let registry = once(|| dxgi::AdapterRegistry::new(vec![entry(1)]).unwrap());
    let mut last: Option<(dxgi::Factory, dxgi::Adapter)> = None;
    for generation in 1..=4 {
        println!("DXGI generation={generation}");
        if generation > 1 {
            let mut meta = dxgi::AdapterMetadata::default();
            meta.class = AdapterClass::Software;
            let fallback = dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(generation), vec![])
                .with_metadata(meta)
                .with_preferences(true, false);
            once(|| {
                registry
                    .publish(vec![entry(1).with_preferences(false, true), fallback])
                    .unwrap()
            });
        }
        let factories = [registry.create_factory(), registry.create_factory()];
        assert!(!factories[0].same_object(&factories[1]));
        let n = if generation == 1 { 1 } else { 2 };
        let held = factories[0].adapter_with_luid(1).unwrap();
        if let Some((old, previous)) = last.take() {
            assert!(!old.is_current());
            assert!(held.same_identity(&previous));
            if generation > 2 {
                assert!(!old.adapter_with_luid(generation - 1).unwrap().is_valid());
            }
        }
        for f in &factories {
            assert!(matches!(f.enum_adapter(n), Err(dxgi::Error::NOT_FOUND)));
            assert!(held.same_identity(&f.adapter_with_luid(1).unwrap()));
            assert!(f.enum_adapter(0).unwrap().parent().same_object(f));
        }
        hot("enum-parent", |i| {
            let f = &factories[i % 2];
            let a = f.enum_adapter((i / 2) as u32 % n).unwrap();
            assert!(a.parent().same_object(f));
            a.desc().luid
        });
        hot("preference", |i| {
            factories[i % 2]
                .enum_adapter_by_gpu_preference((i / 2) as u32 % n, (i % 3) as u32)
                .unwrap()
        });
        hot("descriptor", |_| *black_box(&held).desc1().description());
        hot("luid", |i| factories[i % 2].adapter_with_luid(1).unwrap());
        hot("budget", |_| held.query_video_memory_info(7, 0, 0).unwrap());
        last = Some((factories[0].clone(), held));
    }
    let state = Rc::new(KeyedState::new(None));
    let devices = [Rc::new(1u8), Rc::new(2u8)];
    let owners: [KeyedOwner; 2] =
        std::array::from_fn(|i| Rc::<u8>::downgrade(&devices[i]) as KeyedOwner);
    hot("uncontended", |i| {
        let owner = &owners[i % 2];
        let waiter = state.begin(owner, (i % 2) as u64).unwrap();
        assert!(waiter.is_none(), "synchronous acquisition created a wait");
        state
            .release(owner, ((i + 1) % 2) as u64, || Ok(()), || {})
            .unwrap();
    });
}

#[test]
fn texture_views_share_one_charge_in_both_adapter_apis() {
    use crate::direct3d11::{Texture2DDesc, TextureBind, TextureUsage};
    let registry = dxgi::AdapterRegistry::new(vec![entry(1)]).unwrap();
    let process = Process::new(registry.create_factory());
    let id = process.process_id();
    let dx = registry.adapter_with_luid(1).unwrap();
    let core = dxcore::Factory::new(&process.factory)
        .adapter_by_luid(1)
        .unwrap();
    let device = Device::new_for_process(dx.clone(), &Backend, id).unwrap();
    let usage = || {
        let mut info = [0; 32];
        core.query_state(id, 1, &[0; 8], &mut info).unwrap();
        let value = u64::from_le_bytes(info[8..16].try_into().unwrap());
        assert_eq!(
            dx.query_video_memory_info(id, 0, 0).unwrap().current_usage,
            value
        );
        value
    };
    let before = usage();
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 256,
                height: 128,
                mip_levels: 1,
                format: crate::graphics::PixelFormat::Abgr8888,
                usage: TextureUsage::Default,
                bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
            },
            None,
        )
        .unwrap();
    let charged = usage();
    assert_eq!(charged - before, 256 * 128 * 4);
    let first = device.create_render_target_view(&texture).unwrap();
    assert_eq!(usage(), charged);
    let (second, alloc) =
        test_alloc::measure(|| device.create_shader_resource_view(&texture, 0, 1).unwrap());
    assert!(alloc.bytes < charged - before);
    assert_eq!(usage(), charged);
    drop((texture, first));
    assert_eq!(usage(), charged);
    drop(second);
    assert_eq!(usage(), before);
    println!("charge={} second_view={alloc:?}", charged - before);
}
