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
    profile.d3d10 = Some(D3d10Profile {
        revision1,
        text_filter: Cell::default(),
        stream_output_offsets: Cell::default(),
        multithread: Cell::new(true),
        thread_owner: Cell::default(),
    });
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
