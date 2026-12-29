use super::*;
use crate::direct3d11::{
    FeatureLevel,
    creation::{D3d10Profile, Profile},
    queries::FormatSupport,
};
use std::cell::Cell;

fn store_words(host: &mut Guest, offset: usize, words: &[u32]) -> u64 {
    host.store(
        offset,
        &words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<_>>(),
    )
}

fn device10(process: &mut Process, host: &mut Guest, revision1: bool) -> u64 {
    let mut profile = Profile::for_renderer(
        &Backend,
        FormatSupport::for_renderer(&Backend),
        Some(if revision1 {
            FeatureLevel::Level10_1
        } else {
            FeatureLevel::Level10_0
        }),
    );
    profile.occlusion_predicates = true;
    profile.counted_occlusion = true;
    profile.d3d10 = Some(D3d10Profile {
        revision1,
        stream_output_offsets: Cell::default(),
    });
    profile.thread_state.set_protected(true);
    let device = Device::with_profile(factory().enum_adapter(0).unwrap(), &Backend, profile);
    let address = host.base + 8;
    process
        .output(host, address, Object::Device(device), Interface::Unknown)
        .unwrap();
    memory::pointer(host, address).unwrap()
}

#[test]
fn canonical_d3d10_handles_do_not_publish_d3d11_interfaces() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for revision1 in [false, true] {
            let mut host = Guest::new(width);
            let mut process = Process::new(factory());
            let device = device10(&mut process, &mut host, revision1);
            let addr = host.base + 16;
            let iid = host.store(48, &Interface::D3d10Device.iid());
            ready(process.invoke(&mut host, &mut Backend, device, 0, &[iid, addr])).unwrap();
            assert_eq!(memory::pointer(&host, addr).unwrap(), device);
            let expected = if revision1 {
                Interface::D3d10Device1
            } else {
                Interface::D3d10Device
            };
            assert_eq!(host.interface(device).unwrap().interface(), expected);
            let iid = host.store(48, &Interface::Device.iid());
            assert_eq!(
                ready(process.invoke(&mut host, &mut Backend, device, 0, &[iid, addr])),
                Err(NO_INTERFACE)
            );
            assert_eq!(memory::pointer(&host, addr).unwrap(), 0);
            if revision1 {
                assert_eq!(
                    ready(process.invoke(&mut host, &mut Backend, device, 100, &[])),
                    Ok(0xa100)
                );
            } else {
                assert_eq!(
                    ready(process.invoke(&mut host, &mut Backend, device, 100, &[])),
                    Err(NO_INTERFACE)
                );
            }

            let desc = store_words(&mut host, 128, &[16, 0, 4, 0, 0]);
            let buffer_out = host.base + 192;
            ready(process.invoke(&mut host, &mut Backend, device, 71, &[desc, 0, buffer_out]))
                .unwrap();
            let buffer = memory::pointer(&host, buffer_out).unwrap();
            let add = |process: &mut Process, host: &mut Guest| {
                ready(process.invoke(host, &mut Backend, buffer, 1, &[])).unwrap()
            };
            let release = |process: &mut Process, host: &mut Guest| {
                ready(process.invoke(host, &mut Backend, buffer, 2, &[])).unwrap()
            };
            assert_eq!(add(&mut process, &mut host), 2);
            assert_eq!(release(&mut process, &mut host), 1);
            ready(process.invoke(&mut host, &mut Backend, device, 3, &[0, 1, buffer_out])).unwrap();
            assert_eq!(add(&mut process, &mut host), 2);
            assert_eq!(release(&mut process, &mut host), 1);
            ready(process.invoke(&mut host, &mut Backend, device, 39, &[0, 1, addr])).unwrap();
            assert_eq!(memory::pointer(&host, addr).unwrap(), buffer);
            assert_eq!(release(&mut process, &mut host), 1);

            let desc_out = host.base + 224;
            host.store(224, &[0xee; 24]);
            ready(process.invoke(&mut host, &mut Backend, buffer, 12, &[desc_out])).unwrap();
            assert_eq!(&host.memory[244..248], &[0xee; 4]);
            assert_eq!(
                u32::from_le_bytes(host.memory[224..228].try_into().unwrap()),
                16
            );
            assert_eq!(
                host.interface(buffer).unwrap().interface(),
                Interface::D3d10Buffer
            );
            ready(process.invoke(&mut host, &mut Backend, buffer, 3, &[addr])).unwrap();
            assert_eq!(memory::pointer(&host, addr).unwrap(), device);
        }
    }
}

#[test]
fn direct3d10_exports_reject_bad_sdk_or_level_before_writing_outputs() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let output = host.base + 480;
        host.store(480, &[0xaa; 16]);
        let cases: [(Export, &[u64]); 3] = [
            (Export::D3D10CreateDevice, &[0, 0, 0, 0, 7, output]),
            (
                Export::D3D10CreateDevice1,
                &[0, 0, 0, 0, 0xb000, 32, output],
            ),
            (
                Export::D3D10CreateDeviceAndSwapChain1,
                &[0, 0, 0, 0, 0xa100, 29, 0, 0, output],
            ),
        ];
        for (export, words) in cases {
            let frame = if width == PointerWidth::Bits32 {
                let data = words
                    .iter()
                    .flat_map(|word| (*word as u32).to_le_bytes())
                    .collect::<Vec<_>>();
                host.store(132, &data);
                Frame::X86 {
                    stack_pointer: u32::try_from(host.base + 128).unwrap(),
                }
            } else {
                let integer = words[..4].try_into().unwrap();
                let data = words[4..]
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect::<Vec<_>>();
                host.store(168, &data);
                Frame::X64 {
                    stack_pointer: host.base + 128,
                    integer,
                    xmm_low_word: [0; 4],
                }
            };
            let result =
                ready(process.invoke_export(&mut host, &mut Backend, export, frame)).unwrap();
            assert_eq!(
                result.value,
                ReturnValue::HResult(Error::INVALID_ARGUMENT.0)
            );
            assert_eq!(&host.memory[480..496], &[0xaa; 16]);
        }
    }
}

#[test]
fn d3d10_query_creation_publishes_predicate_identity_and_excludes_numbered_streams() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let device = device10(&mut process, &mut host, false);
        let output = host.base + 64;
        let desc = store_words(&mut host, 128, &[5, 0]);

        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, device, 87, &[desc, 0])),
            Ok(1)
        );
        ready(process.invoke(&mut host, &mut Backend, device, 87, &[desc, output])).unwrap();
        let predicate = memory::pointer(&host, output).unwrap();
        assert_eq!(
            host.interface(predicate).unwrap().interface(),
            Interface::D3d10Predicate
        );
        let iid = host.store(144, &Interface::D3d10Query.iid());
        ready(process.invoke(&mut host, &mut Backend, predicate, 0, &[iid, output])).unwrap();
        assert_eq!(memory::pointer(&host, output).unwrap(), predicate);

        store_words(&mut host, 128, &[8, 0]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, device, 87, &[desc, output])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::pointer(&host, output).unwrap(), predicate);
    }
}

#[test]
fn d3d10_critical_section_parks_foreign_calls_and_releases_only_at_the_outer_leave() {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::Wake,
    };

    #[derive(Default)]
    struct Wakes(AtomicUsize);
    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let device = device10(&mut process, &mut host, false);
        let out = host.base + 64;
        let iid = host.store(192, &Interface::D3d10Multithread.iid());
        ready(process.invoke(&mut host, &mut Backend, device, 0, &[iid, out])).unwrap();
        let multithread = memory::pointer(&host, out).unwrap();
        let desc = store_words(&mut host, 128, &[16, 0, 4, 0, 0]);
        ready(process.invoke(&mut host, &mut Backend, device, 71, &[desc, 0, out])).unwrap();
        let child = memory::pointer(&host, out).unwrap();
        let desc_out = host.store(256, &[0xaa; 20]);

        host.guest_thread = 1;
        for _ in 0..2 {
            ready(process.invoke(&mut host, &mut Backend, multithread, 3, &[])).unwrap();
        }
        host.guest_thread = 2;
        let blocked_device = frame(&mut host, 384, &[device], None);
        let blocked_enter = frame(&mut host, 512, &[multithread], None);
        let blocked_child = frame(&mut host, 640, &[child, desc_out], None);
        let mut enter_wait = pin!(
            process
                .prepare_d3d10_call(&host, 3, blocked_enter)
                .unwrap()
                .unwrap()
                .wait()
        );
        let mut child_wait = pin!(
            process
                .prepare_d3d10_call(&host, 12, blocked_child)
                .unwrap()
                .unwrap()
                .wait()
        );
        let wakes = Arc::new(Wakes::default());
        let waker = Waker::from(wakes.clone());
        let mut context = Context::from_waker(&waker);
        assert!(enter_wait.as_mut().poll(&mut context).is_pending());
        assert!(child_wait.as_mut().poll(&mut context).is_pending());
        assert!(
            process
                .prepare_d3d10_call(&host, 94, blocked_device)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            ready(process.invoke_frame(&mut host, &mut Backend, 12, blocked_child)),
            Err(Error::WAS_STILL_DRAWING)
        );
        assert_eq!(memory::read::<20>(&host, desc_out).unwrap(), [0xaa; 20]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, multithread, 4, &[])),
            Err(Error::INVALID_CALL)
        );

        host.guest_thread = 1;
        ready(process.invoke(&mut host, &mut Backend, multithread, 4, &[])).unwrap();
        assert_eq!(wakes.0.load(Ordering::Relaxed), 0);
        assert!(enter_wait.as_mut().poll(&mut context).is_pending());
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, multithread, 5, &[0])),
            Ok(1)
        );

        host.guest_thread = 2;
        assert!(
            process
                .prepare_d3d10_call(&host, 94, blocked_device)
                .unwrap()
                .is_none()
        );
        assert!(enter_wait.as_mut().poll(&mut context).is_pending());
        assert!(child_wait.as_mut().poll(&mut context).is_pending());
        let before_leave = wakes.0.load(Ordering::Relaxed);
        host.guest_thread = 1;
        ready(process.invoke(&mut host, &mut Backend, multithread, 4, &[])).unwrap();
        assert_eq!(wakes.0.load(Ordering::Relaxed), before_leave + 2);

        host.guest_thread = 2;
        let Poll::Ready(Ok(child_frame)) = child_wait.as_mut().poll(&mut context) else {
            panic!("outer Leave did not release the device-child call");
        };
        // Rewriting another thread's x86 stack does not alter the parked arguments.
        let untouched = host.store(288, &[0xbb; 20]);
        frame(&mut host, 640, &[child, untouched], None);
        ready(child_frame.resume(&mut process, &mut host, &mut Backend)).unwrap();
        assert_eq!(
            memory::read::<4>(&host, desc_out).unwrap(),
            16u32.to_le_bytes()
        );
        assert_eq!(memory::read::<20>(&host, untouched).unwrap(), [0xbb; 20]);
        let Poll::Ready(Ok(enter_frame)) = enter_wait.as_mut().poll(&mut context) else {
            panic!("outer Leave did not release the competing Enter");
        };
        ready(enter_frame.resume(&mut process, &mut host, &mut Backend)).unwrap();

        host.guest_thread = 1;
        let teardown_frame = frame(&mut host, 512, &[multithread], None);
        let mut retired = pin!(
            process
                .prepare_d3d10_call(&host, 3, teardown_frame)
                .unwrap()
                .unwrap()
                .wait()
        );
        assert!(retired.as_mut().poll(&mut context).is_pending());
        let before_retire = wakes.0.load(Ordering::Relaxed);
        process.retire(&mut host);
        assert_eq!(wakes.0.load(Ordering::Relaxed), before_retire + 1);
        assert!(matches!(
            retired.as_mut().poll(&mut context),
            Poll::Ready(Err(Error::DEVICE_REMOVED))
        ));
    }
}

#[test]
fn d3d10_reserved_text_filter_slots_have_no_state_or_output_effect() {
    let mut host = Guest::new(PointerWidth::Bits32);
    let mut process = Process::new(factory());
    let device = device10(&mut process, &mut host, true);
    let width = host.store(128, &[0xaa; 4]);
    let height = host.store(132, &[0xbb; 4]);
    let set = frame(&mut host, 512, &[device, 12, 4], None);
    let get = frame(&mut host, 640, &[device, width, height], None);
    for (slot, frame) in [(96, set), (97, get)] {
        let done = ready(process.invoke_frame(&mut host, &mut Backend, slot, frame)).unwrap();
        assert_eq!(done.value, ReturnValue::Void);
        assert_eq!(done.x86_stack_argument_bytes, 12);
    }
    assert_eq!(
        memory::read::<8>(&host, width).unwrap(),
        [0xaa, 0xaa, 0xaa, 0xaa, 0xbb, 0xbb, 0xbb, 0xbb]
    );
}

#[test]
fn d3d10_query_readiness_probes_observe_native_interval_and_hint_rules() {
    let mut host = Guest::new(PointerWidth::Bits64);
    let mut process = Process::new(factory());
    let device = device10(&mut process, &mut host, false);
    let output = host.base + 64;
    let data = host.store(96, &[0xaa; 8]);
    let mut renderer = Backend;
    let desc = store_words(&mut host, 128, &[1, 0]);
    ready(process.invoke(&mut host, &mut renderer, device, 87, &[desc, output])).unwrap();
    let query = memory::pointer(&host, output).unwrap();
    for slot in [8, 7, 7] {
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, query, slot, &[])),
            Ok(0)
        );
    }
    assert_eq!(
        ready(process.invoke(&mut host, &mut renderer, query, 9, &[data, 0, 1])),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(memory::read::<8>(&host, data).unwrap(), [0xaa; 8]);

    let hint = store_words(&mut host, 128, &[5, 1]);
    ready(process.invoke(&mut host, &mut renderer, device, 88, &[hint, output])).unwrap();
    let predicate = memory::pointer(&host, output).unwrap();
    assert_eq!(
        ready(process.invoke(&mut host, &mut renderer, predicate, 9, &[0, 0, 1])),
        Err(Error::INVALID_CALL)
    );
}

#[test]
fn d3d10_stream_output_accepts_null_offsets_and_retains_getter_references() {
    let mut host = Guest::new(PointerWidth::Bits32);
    let mut process = Process::new(factory());
    let device = device10(&mut process, &mut host, false);
    let output = host.base + 64;
    let recovered = host.base + 72;
    let offset = host.store(96, &[0xff; 4]);
    let desc = store_words(&mut host, 128, &[16, 0, 0x10, 0, 0]);
    let mut renderer = Backend;

    ready(process.invoke(&mut host, &mut renderer, device, 71, &[desc, 0, output])).unwrap();
    let buffer = memory::pointer(&host, output).unwrap();
    ready(process.invoke(&mut host, &mut renderer, device, 27, &[1, output, 0])).unwrap();
    ready(process.invoke(
        &mut host,
        &mut renderer,
        device,
        59,
        &[1, recovered, offset],
    ))
    .unwrap();
    assert_eq!(memory::pointer(&host, recovered).unwrap(), buffer);
    assert_eq!(memory::read::<4>(&host, offset).unwrap(), [0; 4]);
    assert_eq!(
        ready(process.invoke(&mut host, &mut renderer, buffer, 2, &[])),
        Ok(1)
    );
    ready(process.invoke(&mut host, &mut renderer, device, 27, &[1, 0, 0])).unwrap();
    ready(process.invoke(
        &mut host,
        &mut renderer,
        device,
        59,
        &[1, recovered, offset],
    ))
    .unwrap();
    assert_eq!(memory::pointer(&host, recovered).unwrap(), 0);
}

#[test]
fn d3d10_clear_state_releases_private_com_references_on_retired_children() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = Backend;
        let mut process = Process::new(factory());
        let device = device10(&mut process, &mut host, false);
        let out = host.base + 64;
        let bound_out = host.base + 72;
        let desc = store_words(&mut host, 120, &[16, 0, 4, 0, 0]);
        let guid = host.store(152, &[7; 16]);
        ready(process.invoke(&mut host, &mut renderer, device, 71, &[desc, 0, out])).unwrap();
        ready(process.invoke(&mut host, &mut renderer, device, 71, &[desc, 0, bound_out])).unwrap();
        let dependent = memory::pointer(&host, out).unwrap();
        let bound = memory::pointer(&host, bound_out).unwrap();
        ready(process.invoke(&mut host, &mut renderer, bound, 6, &[guid, dependent])).unwrap();
        ready(process.invoke(&mut host, &mut renderer, device, 3, &[0, 1, bound_out])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, bound, 2, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, dependent, 1, &[])),
            Ok(3)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, dependent, 2, &[])),
            Ok(2)
        );
        ready(process.invoke(&mut host, &mut renderer, device, 69, &[])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, dependent, 1, &[])),
            Ok(2)
        );
    }
}

#[test]
fn d3d10_initial_data_stops_at_last_texel_and_preserves_failed_outputs() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let device = device10(&mut process, &mut host, false);
        let size = memory::pointer_bytes(&host);
        let out = host.base + 64;
        let initial = host.base + 256;
        // Last subresource of two 1D layers (2 texels), then last 2x2x2
        // volume mip with padded rows and slices. Final padding is not required.
        for (method, desc, levels, bytes) in [
            (72, vec![4, 2, 2, 45, 3, 0, 0x20000, 0], 4, 8),
            (74, vec![4, 4, 4, 2, 28, 0, 0x20, 0, 0], 2, 96 + 20 + 8),
        ] {
            let desc = store_words(&mut host, 128, &desc);
            let mut record = 256;
            for _ in 0..levels {
                let ptr = host.base + 384;
                host.store(record, &ptr.to_le_bytes()[..size]);
                store_words(&mut host, record + size, &[20, 96]);
                record += size + 8;
            }
            let last = record - (size + 8);
            let start = host.base + host.memory.len() as u64 - bytes;
            host.store(last, &(start + 1).to_le_bytes()[..size]);
            host.store(64, &[0xcd; 12]);
            assert!(
                ready(process.invoke(
                    &mut host,
                    &mut Backend,
                    device,
                    method,
                    &[desc, initial, out]
                ))
                .is_err()
            );
            assert_eq!(&host.memory[64..76], &[0xcd; 12]);
            host.store(last, &start.to_le_bytes()[..size]);
            ready(process.invoke(
                &mut host,
                &mut Backend,
                device,
                method,
                &[desc, initial, out],
            ))
            .unwrap();
            let texture = memory::pointer(&host, out).unwrap();
            assert_ne!(texture, 0);
            host.store(64, &[0xcd; 12]);
            assert_eq!(
                ready(process.invoke(&mut host, &mut Backend, device, 75, &[texture, 0, out])),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(&host.memory[64..76], &[0xcd; 12]);
        }
    }
}

#[test]
fn d3d10_accepts_compiler_blobs_and_checks_lod_opcode_and_profile_independently() {
    use crate::direct3d11::test_dxbc::lod_pixel_shader;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for revision in [false, true] {
            let mut host = Guest::new(width);
            host.memory.resize(4096, 0);
            let mut process = Process::new(factory());
            let device = device10(&mut process, &mut host, revision);
            let out = host.base + 64;
            for (method, blob, valid) in [
                (
                    79,
                    include_bytes!("../../../tests/support/dxbc_level9/vertex_9_1.dxbc").as_slice(),
                    true,
                ),
                (
                    82,
                    include_bytes!("../../../tests/support/dxbc_level9/color_9_1.dxbc").as_slice(),
                    true,
                ),
                (82, &lod_pixel_shader(0x40, 3), false),
                (82, &lod_pixel_shader(0x41, 3), revision),
            ] {
                let input = host.store(128, blob);
                host.store(64, &[0xcd; 12]);
                let result = ready(process.invoke(
                    &mut host,
                    &mut Backend,
                    device,
                    method,
                    &[input, blob.len() as u64, out],
                ));
                if valid {
                    result.unwrap();
                    assert_ne!(memory::pointer(&host, out).unwrap(), 0);
                } else {
                    assert_eq!(
                        result,
                        Err(if blob == lod_pixel_shader(0x40, 3) {
                            Error::INVALID_ARGUMENT
                        } else {
                            Error::UNSUPPORTED
                        })
                    );
                    assert_eq!(&host.memory[64..76], &[0xcd; 12]);
                }
            }
        }
    }
}

#[test]
fn d3d10_removal_is_observable_without_publishing_a_late_buffer() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let object = device10(&mut process, &mut host, false);
        let desc = store_words(&mut host, 48, &[16, 0, 1, 0, 0]);
        let out = host.store(128, &[0xcd; 8]);
        let Object::Device(device) = process.get(&host, object, Interface::D3d10Device).unwrap()
        else {
            unreachable!()
        };
        let loss = device.dxgi_device().loss().clone();
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, object, 63, &[])),
            Ok(0)
        );
        loss.report();
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, object, 63, &[])),
            Ok(u64::from(Error::DEVICE_REMOVED.0))
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut Backend, object, 71, &[desc, 0, out])),
            Err(Error::DEVICE_REMOVED)
        );
        assert_eq!(&host.memory[128..136], &[0xcd; 8]);
    }
}
