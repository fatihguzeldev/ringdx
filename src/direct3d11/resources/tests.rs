use super::*;
use crate::{
    dxgi,
    graphics::{Clear, Draw, RenderError, Renderer},
};

struct Cpu;

impl Renderer for Cpu {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn device() -> Device {
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    Device::new(factory.enum_adapter(0).unwrap(), &Cpu)
}

#[test]
fn unordered_access_buffer_allocation_requires_a_compute_profile() {
    use crate::{direct3d11::creation::Profile, graphics::TypedFormat};

    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    let read_only = BufferDesc {
        byte_width: 16,
        bind: BufferBind::SHADER_RESOURCE,
        usage: BufferUsage::Default,
    };
    let unordered = BufferDesc {
        bind: BufferBind::SHADER_RESOURCE | BufferBind::UNORDERED_ACCESS,
        ..read_only
    };
    for level in [
        FeatureLevel::Level10_0,
        FeatureLevel::Level10_1,
        FeatureLevel::Level11_0,
    ] {
        let profile = Profile::for_renderer(&Cpu, Default::default(), Some(level));
        let device = Device::with_profile(factory.enum_adapter(0).unwrap(), &Cpu, profile);
        let below_compute = level < FeatureLevel::Level11_0;
        let unsupported = below_compute.then_some(Error::UNSUPPORTED);
        let typed = device.create_buffer(read_only, None).unwrap();
        assert!(
            device
                .create_typed_buffer_shader_resource_view(&typed, TypedFormat::R32Uint, 0..4)
                .is_ok()
        );
        assert_eq!(device.create_buffer(unordered, None).err(), unsupported);
        for layout in [BufferLayout::Raw, BufferLayout::Structured { stride: 4 }] {
            let read = device
                .create_storage_buffer(read_only, layout, None)
                .unwrap();
            assert!(
                device
                    .create_buffer_shader_resource_view(&read, 0..4)
                    .is_ok()
            );
            assert_eq!(
                device
                    .create_buffer_unordered_access_view(&read, 0..4)
                    .err(),
                Some(if below_compute {
                    Error::UNSUPPORTED
                } else {
                    Error::INVALID_ARGUMENT
                })
            );
            let writable = device.create_storage_buffer(unordered, layout, None);
            assert_eq!(writable.as_ref().err().copied(), unsupported);
            if let Ok(buffer) = writable {
                assert!(
                    device
                        .create_buffer_unordered_access_view(&buffer, 0..4)
                        .is_ok()
                );
            }
        }
    }
}

#[test]
fn default_storage_keeps_implicit_zeros_until_host_copy() {
    let device = device();
    let context = device.immediate_context();
    let desc = BufferDesc {
        byte_width: 16,
        bind: BufferBind::UNORDERED_ACCESS,
        usage: BufferUsage::Default,
    };
    let source = device
        .create_storage_buffer(desc, BufferLayout::Raw, None)
        .unwrap();
    let staging = device
        .create_buffer(
            BufferDesc {
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
                ..desc
            },
            None,
        )
        .unwrap();
    assert!(source.1.memory.is_initial_zero());
    assert!(source.1.memory.cpu_contents().is_none());
    assert!(matches!(
        context.map_buffer(&source, MapMode::Read),
        Err(Error::INVALID_ARGUMENT)
    ));
    context.copy_buffer(&staging, &source).unwrap();
    let read = context.map_buffer(&staging, MapMode::Read).unwrap();
    assert_eq!(read.bytes().unwrap(), &[0u8; 16]);
    read.unmap().unwrap();
    assert!(source.1.memory.cpu_contents().is_none());

    let initial = [0x5au8; 16];
    let initialized = device
        .create_storage_buffer(desc, BufferLayout::Raw, Some(&initial))
        .unwrap();
    assert!(!initialized.1.memory.is_initial_zero());
    assert_eq!(&*initialized.1.snapshot().unwrap(), &initial);
    context.update_buffer(&source, &initial).unwrap();
    assert!(!source.1.memory.is_initial_zero());
    assert_eq!(&*source.1.snapshot().unwrap(), &initial);
}

#[test]
fn dynamic_map_is_exclusive_and_publishes_an_immutable_snapshot_on_unmap() {
    let device = device();
    let context = device.immediate_context();
    let dynamic = device
        .create_buffer(
            BufferDesc {
                byte_width: 4,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Dynamic,
            },
            Some(&[1, 2, 3, 4]),
        )
        .unwrap();
    let staging = device
        .create_buffer(
            BufferDesc {
                byte_width: 4,
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
            },
            None,
        )
        .unwrap();
    let previous = dynamic.1.snapshot().unwrap();

    assert!(matches!(
        context.map_buffer(&dynamic, MapMode::Read),
        Err(Error::INVALID_ARGUMENT)
    ));
    let mut write = context
        .map_buffer(&dynamic, MapMode::WriteNoOverwrite)
        .unwrap();
    write.bytes_mut().unwrap()[2] = 9;
    assert!(write.bytes().is_none());
    assert!(matches!(
        context.map_buffer(&dynamic, MapMode::WriteDiscard),
        Err(Error::INVALID_CALL)
    ));
    assert_eq!(
        context.copy_buffer(&staging, &dynamic),
        Err(Error::INVALID_CALL)
    );
    write.unmap().unwrap();
    assert_eq!(&*previous, &[1, 2, 3, 4]);
    assert_eq!(&*dynamic.1.snapshot().unwrap(), &[1, 2, 9, 4]);

    context.copy_buffer(&staging, &dynamic).unwrap();
    let read = context.map_buffer(&staging, MapMode::Read).unwrap();
    assert_eq!(read.bytes().unwrap(), &[1, 2, 9, 4]);
    read.unmap().unwrap();

    let mut discarded = context.map_buffer(&dynamic, MapMode::WriteDiscard).unwrap();
    discarded.bytes_mut().unwrap().fill(11);
    drop(discarded);
    assert_eq!(&*dynamic.1.snapshot().unwrap(), &[1, 2, 9, 4]);
}

#[test]
fn staging_copy_regions_check_bounds_and_apply_only_to_the_destination() {
    let device = device();
    let context = device.immediate_context();
    let make = |bytes, access, initial| {
        device
            .create_buffer(
                BufferDesc {
                    byte_width: bytes,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(access),
                },
                initial,
            )
            .unwrap()
    };
    let src = make(4, CpuAccess::Read, Some(&[1, 2, 3, 4]));
    let dst = make(6, CpuAccess::ReadWrite, None);
    assert_eq!(
        context.copy_buffer_region(&dst, 5, &src, 1..3),
        Err(Error::INVALID_ARGUMENT)
    );
    context.copy_buffer_region(&dst, 2, &src, 1..4).unwrap();
    let map = context.map_buffer(&dst, MapMode::ReadWrite).unwrap();
    assert_eq!(map.bytes().unwrap(), &[0, 0, 2, 3, 4, 0]);
    map.unmap().unwrap();
    assert_eq!(&*src.1.snapshot().unwrap(), &[1, 2, 3, 4]);
}

#[test]
fn versioned_buffer_transfers_and_dynamic_mapping_preserve_unwritten_bytes() {
    let device = device();
    let context = device.immediate_context();
    let input: Vec<_> = (0u8..64).collect();
    let desc = BufferDesc {
        byte_width: 64,
        bind: BufferBind::CONSTANT,
        usage: BufferUsage::Default,
    };
    let buffer = device.create_buffer(desc, Some(&input)).unwrap();
    assert_eq!(
        buffer.capture_update_region(&device, 16, &[10; 16], false),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        buffer.capture_update_region(&device, 4, &[10; 16], true),
        Err(Error::INVALID_ARGUMENT)
    );
    let mut data = [10; 16];
    let captured = buffer
        .capture_update_region(&device, 16, &data, true)
        .unwrap();
    data[0] = 20;
    assert_eq!((captured[0], data[0]), (10, 20));
    assert_eq!(
        context.copy_buffer_region_with_renderer(&mut Cpu, &buffer, 16, &buffer, 0..32),
        Err(Error::INVALID_ARGUMENT)
    );
    context
        .copy_buffer_region_impl(&mut Cpu, &buffer, 16, &buffer, 0..32, true)
        .unwrap();
    let contents = buffer.1.snapshot().unwrap();
    assert_eq!(&contents[..16], &input[..16]);
    assert_eq!(&contents[16..48], &input[..32]);
    assert_eq!(&contents[48..], &input[48..]);

    for bind in [BufferBind::CONSTANT, BufferBind::SHADER_RESOURCE] {
        let dynamic = device
            .create_buffer(
                BufferDesc {
                    bind,
                    usage: BufferUsage::Dynamic,
                    ..desc
                },
                Some(&input),
            )
            .unwrap();
        let old = dynamic.1.snapshot().unwrap();
        let mut mapping = context
            .map_buffer(&dynamic, MapMode::WriteNoOverwrite)
            .unwrap();
        mapping.bytes_mut().unwrap()[16] = 123;
        mapping.unmap().unwrap();
        let latest = dynamic.1.snapshot().unwrap();
        assert_eq!(latest[16], 123);
        assert_eq!(old[16], 16);
        assert_eq!(&latest[..16], &input[..16]);
        assert_eq!(&latest[17..], &input[17..]);
    }
}

#[test]
fn dynamic_constant_and_srv_maps_match_each_advertised_no_overwrite_bit() {
    use crate::direct3d11::{creation::Profile, queries::FormatSupport};
    struct Views;
    impl Renderer for Views {
        fn supports_shader_buffer_views(&self) -> bool {
            true
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
    for (transfers, forced) in [(false, false), (false, true), (true, false), (true, true)] {
        let level = Some(FeatureLevel::Level11_0);
        let mut profile = Profile::for_renderer(&Views, FormatSupport::for_renderer(&Views), level);
        profile.versioned_transfers = transfers;
        profile.forced_sampling = forced;
        let options = profile.d3d11_options(level);
        assert_eq!(&options[8..10], &[transfers, transfers && forced]);
        let device = Device::with_profile(factory.enum_adapter(0).unwrap(), &Views, profile);
        let context = device.immediate_context();
        for (bind, allowed) in [
            (BufferBind::CONSTANT, options[8]),
            (BufferBind::SHADER_RESOURCE, options[9]),
            (BufferBind::VERTEX, true),
        ] {
            let initial = [0x33; 64];
            let buffer = device
                .create_buffer(
                    BufferDesc {
                        byte_width: 64,
                        bind,
                        usage: BufferUsage::Dynamic,
                    },
                    Some(&initial),
                )
                .unwrap();
            let old = buffer.1.snapshot().unwrap();
            let result = context.map_buffer(&buffer, MapMode::WriteNoOverwrite);
            if allowed {
                let mut mapped = result.unwrap();
                mapped.bytes_mut().unwrap()[16..32].fill(0x5a);
                mapped.unmap().unwrap();
            } else {
                assert!(
                    matches!(result, Err(Error::INVALID_ARGUMENT)),
                    "{bind:?} transfers={transfers} forced={forced}"
                );
            }
            let mut expected = initial;
            if allowed {
                expected[16..32].fill(0x5a);
            }
            assert_eq!(&*old, &initial);
            assert_eq!(&*buffer.1.snapshot().unwrap(), &expected);
            let mut discard = context.map_buffer(&buffer, MapMode::WriteDiscard).unwrap();
            discard.bytes_mut().unwrap().fill(0x77);
            discard.unmap().unwrap();
            assert_eq!(&*buffer.1.snapshot().unwrap(), &[0x77; 64]);
            assert_eq!(&*old, &initial);
        }
    }
}
