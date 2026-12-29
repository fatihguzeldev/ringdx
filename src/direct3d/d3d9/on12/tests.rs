use super::*;
use crate::{
    direct3d::programmed::{self as nine, PresentationParameters},
    graphics::{Clear, Draw, PixelFormat, RenderError},
};

#[derive(Default)]
struct Backend;
impl Renderer for Backend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        Ok(())
    }
}

fn params() -> PresentationParameters {
    PresentationParameters::windowed(4, 4, PixelFormat::Argb8888)
}

fn adapters() -> dxgi::Factory {
    dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap()
}

fn explicit(session: &Session<'_>) -> Override {
    let device = session
        .devices
        .create(
            session.process,
            session.adapters.enum_adapter(0).unwrap(),
            &Backend,
        )
        .unwrap();
    Override {
        enabled: true,
        device: Some(device),
        ..Default::default()
    }
}

#[test]
fn explicit_overrides_win_without_changing_ordinary_factory_semantics() {
    let s = Session {
        adapters: &adapters(),
        devices: &d3d12::Devices::default(),
        process: 7,
    };
    let mut selected = explicit(&s);
    let device = selected.device.clone().unwrap();
    let direct = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    selected.queue = Some(direct.clone());
    let create = |sdk, entries: &[Override]| {
        s.direct3d_create9_on12_ex(sdk, Default::default(), &Backend, entries)
    };
    let ordinary = create(32, &[])
        .unwrap()
        .create_device(1, 7, params())
        .unwrap();
    assert_eq!(ordinary.on12_queue().err(), Some(NO_INTERFACE));
    let fallback = Override {
        enabled: true,
        ..Default::default()
    };
    let factory = create(32, &[fallback.clone(), selected.clone()]).unwrap();
    assert_eq!(
        factory.create_device(1, 8, params()).err(),
        Some(Error::INVALID_CALL)
    );
    let mut bridge = factory.create_device(1, 7, params()).unwrap();
    assert!(bridge.get_d3d12_device().unwrap().same_object(&device));
    assert!(bridge.on12_queue().unwrap().same_object(&direct));
    bridge.reset(1, params()).unwrap();
    assert!(bridge.on12_queue().unwrap().same_object(&direct));
    let mut disabled = selected.clone();
    disabled.enabled = false;
    assert_eq!(
        create(32, &[disabled.clone(), selected.clone()]).err(),
        Some(Error::INVALID_CALL)
    );
    assert_eq!(
        create(32, &[fallback, disabled])
            .unwrap()
            .create_device(1, 7, params())
            .unwrap()
            .on12_queue()
            .err(),
        Some(NO_INTERFACE)
    );
    let classic = s
        .direct3d_create9_on12(32, Default::default(), &Backend, &[selected.clone()])
        .unwrap();
    assert_eq!(classic.version(), nine::Version::D3d9);
    assert!(
        classic
            .create_device(1, 7, params())
            .unwrap()
            .on12_queue()
            .unwrap()
            .same_object(&direct)
    );
    selected.queue = Some(device.create_command_queue(QueueType::Copy, 0, 0).unwrap());
    assert_eq!(
        create(32, &[selected.clone()]).err(),
        Some(Error::INVALID_CALL)
    );
    selected.queue = None;
    selected.node_mask = 2;
    assert_eq!(
        create(31, &[selected.clone()]).err(),
        Some(Error::NOT_AVAILABLE)
    );
    assert!(
        s.direct3d_create9_on12(32, Default::default(), &Backend, &[selected])
            .is_none()
    );
}

fn bridge() -> Device {
    let s = Session {
        adapters: &adapters(),
        devices: &d3d12::Devices::default(),
        process: 7,
    };
    s.direct3d_create9_on12_ex(32, Default::default(), &Backend, &[explicit(&s)])
        .unwrap()
        .create_device(1, 7, params())
        .unwrap()
}

#[test]
fn the_back_buffer_is_shared_and_return_waits_gate_future_access() {
    let mut device = bridge();
    let queue = device.on12_queue().unwrap().clone();
    let gpu = queue.device();
    let gate = gpu.create_fence(0, 0).unwrap();
    let back = device.back_buffer(0).unwrap();
    let resource = nine::ResourceRef::Surface(&back);
    let clear =
        |device: &Device| device.clear(&mut Backend, &[], Some([1., 0., 0., 1.]), None, None);
    clear(&device).unwrap();
    let Underlying::Texture(texture) = device
        .unwrap_underlying_resource(&mut Backend, resource, &queue)
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(texture.interop_image().id(), back.image.id());
    assert_eq!(texture.state(), d3d12::ResourceState::COMMON);
    assert_eq!(
        device
            .unwrap_underlying_resource(&mut Backend, resource, &queue)
            .err(),
        Some(Error::INVALID_CALL)
    );
    assert_eq!(clear(&device), Err(Error::INVALID_CALL));
    assert_eq!(
        device
            .present_with(Default::default(), |_, _, _| unreachable!())
            .err(),
        Some(Error::INVALID_CALL)
    );
    assert_eq!(device.reset(1, params()), Err(Error::INVALID_CALL));
    let foreign = bridge()
        .get_d3d12_device()
        .unwrap()
        .create_fence(0, 0)
        .unwrap();
    assert_eq!(
        device.return_underlying_resource(&mut Backend, resource, &[(&gate, 2), (&foreign, 1)]),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(clear(&device), Err(Error::INVALID_CALL));
    device
        .return_underlying_resource(&mut Backend, resource, &[(&gate, 1)])
        .unwrap();
    assert_eq!(clear(&device), Err(Error::WAS_STILL_DRAWING));
    assert_eq!(
        device
            .unwrap_underlying_resource(&mut Backend, resource, &queue)
            .err(),
        Some(Error::WAS_STILL_DRAWING)
    );
    gate.signal(1).unwrap();
    // No intervening Clear or explicit submit is needed to drain the wait.
    let Underlying::Texture(next) = device
        .unwrap_underlying_resource(&mut Backend, resource, &queue)
        .unwrap()
    else {
        panic!()
    };
    assert!(next.same_object(&texture));
    drop((next, texture));
    assert_eq!(clear(&device), Err(Error::INVALID_CALL));
    device
        .return_underlying_resource(&mut Backend, resource, &[])
        .unwrap();
    assert_eq!(
        device.return_underlying_resource(&mut Backend, resource, &[]),
        Err(Error::INVALID_CALL)
    );
    let frame = device
        .present_with(Default::default(), |_, _, _| Ok(None))
        .unwrap();
    assert_eq!(frame.image.id(), back.image.id());
}

#[test]
fn checked_out_buffers_block_maps_and_pinned_buffers_block_checkout() {
    let mut device = bridge();
    for kind in [nine::BufferKind::Vertex, nine::BufferKind::Index16] {
        let buffer = device
            .create_buffer(kind, 16, nine::Usage(0), nine::Pool::Default)
            .unwrap();
        let queue = device.on12_queue().unwrap();
        let resource = nine::ResourceRef::Buffer(&buffer);
        let checkout = || device.unwrap_underlying_resource(&mut Backend, resource, queue);
        let lock = buffer.lock(0, 16, nine::LockFlags(0)).unwrap();
        assert_eq!(checkout().err(), Some(Error::INVALID_CALL));
        drop(lock);
        let Underlying::Buffer(first) = checkout().unwrap() else {
            panic!()
        };
        assert_eq!(
            buffer.lock(0, 16, nine::LockFlags(0)).err(),
            Some(Error::INVALID_CALL)
        );
        device
            .return_underlying_resource(&mut Backend, resource, &[])
            .unwrap();
        let Underlying::Buffer(next) = checkout().unwrap() else {
            panic!()
        };
        assert!(first.same_object(&next));
        device
            .return_underlying_resource(&mut Backend, resource, &[])
            .unwrap();
        buffer.lock(0, 16, nine::LockFlags(0)).unwrap();
    }
}

#[test]
fn retained_explicit_views_have_access_only_during_a_live_checkout() {
    use d3d12::{ResourceState as S, Transition};
    let device = bridge();
    let queue = device.on12_queue().unwrap();
    let gpu = queue.device();
    let back = device.back_buffer(0).unwrap();
    let resource = nine::ResourceRef::Surface(&back);
    let checkout = || {
        device
            .unwrap_underlying_resource(&mut Backend, resource, queue)
            .unwrap()
    };
    let Underlying::Texture(retained) = checkout() else {
        panic!()
    };
    let allocator = gpu.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = gpu.create_command_list(0, &allocator).unwrap();
    list.transition_texture(&retained, S::COMMON, S::RENDER_TARGET, Transition::Full);
    list.clear_render_target(&retained, [0., 1., 0., 1.]);
    list.transition_texture(&retained, S::RENDER_TARGET, S::COMMON, Transition::Full);
    list.close().unwrap();
    let submit = || {
        queue.execute_command_lists(&[&list])?;
        gpu.submit(&mut Backend)
    };
    submit().unwrap();
    device
        .return_underlying_resource(&mut Backend, resource, &[])
        .unwrap();
    assert_eq!(submit(), Err(d3d12::Error::INVALID_ARGUMENT));
    // Unrelated work already parked on the destination lane cannot block
    // rollback of a failed guest COM publication.
    let other = gpu.create_command_queue(QueueType::Direct, 0, 0).unwrap();
    let gate = gpu.create_fence(0, 0).unwrap();
    let mut empty = gpu.create_command_list(0, &allocator).unwrap();
    empty.close().unwrap();
    other.wait(&gate, 1).unwrap();
    other.execute_command_lists(&[&empty]).unwrap();
    drop(
        device
            .unwrap_underlying_resource(&mut Backend, resource, &other)
            .unwrap(),
    );
    device.cancel_9on12(resource);
    assert_eq!(submit(), Err(d3d12::Error::INVALID_ARGUMENT));
    gate.signal(1).unwrap();
    drop(checkout());
    submit().unwrap();
    device
        .return_underlying_resource(&mut Backend, resource, &[])
        .unwrap();
}

#[test]
fn opaque_geometry_waits_for_return_and_rebinds_after_a_second_writer() {
    use crate::graphics::programmable as gp;
    #[derive(Default)]
    struct Capture(Vec<(u64, u64, u64)>);
    impl gp::Backend for Capture {
        fn draw(&mut self, d: &gp::Draw) -> std::result::Result<(), RenderError> {
            let stream = &d.streams[0];
            let gp::BufferData::Device(vb) = &stream.data else {
                panic!("stale vertex snapshot")
            };
            assert_eq!((stream.byte_offset, stream.stride), (4, 24));
            let ib = d.indices.unwrap();
            let gp::BufferData::Device(ib) = &ib.data else {
                panic!("stale index snapshot")
            };
            assert_eq!((d.range.clone(), d.base_vertex), (0..6, 0));
            self.0.push((vb.id(), vb.revision(), ib.id()));
            Ok(())
        }
        fn gather(
            &mut self,
            source: &gp::BufferMemory,
            op: gp::Gather,
        ) -> std::result::Result<gp::BufferMemory, RenderError> {
            assert!(source.cpu_contents().is_none());
            let gp::Gather::Indices {
                first,
                count,
                format,
                valid,
                base,
                fan,
            } = op
            else {
                panic!()
            };
            assert_eq!(
                (first, count, format, valid, base, fan),
                (1, 4, gp::IndexWidth::U16, 1..5, -1, true)
            );
            Ok(gp::BufferMemory::zeroed(24))
        }
    }
    let mut device = bridge();
    let queue = device.on12_queue().unwrap().clone();
    let gate = queue.device().create_fence(0, 0).unwrap();
    let vb = device
        .create_buffer(
            nine::BufferKind::Vertex,
            100,
            nine::Usage(0),
            nine::Pool::Default,
        )
        .unwrap();
    let ib = device
        .create_buffer(
            nine::BufferKind::Index16,
            10,
            nine::Usage(0),
            nine::Pool::Default,
        )
        .unwrap();
    device.set_fvf(0x44).unwrap();
    device.set_stream(0, Some(&vb), 4, 24).unwrap();
    device.set_indices(Some(&ib), 0).unwrap();
    device.begin_scene().unwrap();
    let mut capture = Capture::default();
    let draw = |d: &mut Device, c: &mut Capture| {
        d.draw_indexed_primitive(
            c,
            nine::Primitive::TriangleFan,
            nine::IndexedRange {
                base_vertex: -1,
                min_vertex: 1,
                vertex_count: 4,
                start_index: 1,
            },
            2,
        )
    };
    for revision in [1, 2] {
        for b in [&vb, &ib] {
            let resource = nine::ResourceRef::Buffer(b);
            device
                .unwrap_underlying_resource(&mut Backend, resource, &queue)
                .unwrap();
            assert_eq!(draw(&mut device, &mut capture), Err(Error::INVALID_CALL));
            b.life().interop_memory().unwrap().mark_gpu_write();
            device
                .return_underlying_resource(&mut Backend, resource, &[])
                .unwrap();
        }
        let alias = vb.clone();
        let resource = nine::ResourceRef::Buffer(&alias);
        device
            .unwrap_underlying_resource(&mut Backend, resource, &queue)
            .unwrap();
        device
            .return_underlying_resource(&mut Backend, resource, &[(&gate, revision)])
            .unwrap();
        assert_eq!(
            draw(&mut device, &mut capture),
            Err(Error::WAS_STILL_DRAWING)
        );
        gate.signal(revision).unwrap();
        device.prepare_9on12(&mut Backend).unwrap();
        draw(&mut device, &mut capture).unwrap();
        assert_eq!(
            alias.lock(0, 4, nine::LockFlags(0)).err(),
            Some(Error::WAS_STILL_DRAWING)
        );
    }
    assert_eq!(capture.0.len(), 2);
    assert_eq!(capture.0[0].0, capture.0[1].0);
    assert_ne!(capture.0[0].1, capture.0[1].1);
    assert_ne!(capture.0[0].2, capture.0[1].2);
}

#[test]
fn reset_keeps_the_selected_queue_and_lost_pending_returns_cannot_reach_the_next_generation() {
    for ex in [false, true] {
        let s = Session {
            adapters: &adapters(),
            devices: &d3d12::Devices::default(),
            process: 9,
        };
        let create = || {
            s.devices
                .create(9, s.adapters.enum_adapter(0).unwrap(), &Backend)
        };
        let old_id = {
            let mut selected = explicit(&s);
            let native = selected.device.clone().unwrap();
            let queue = native
                .create_command_queue(QueueType::Direct, 0, 0)
                .unwrap();
            selected.queue = Some(queue.clone());
            let factory = if ex {
                s.direct3d_create9_on12_ex(32, Default::default(), &Backend, &[selected])
                    .unwrap()
            } else {
                s.direct3d_create9_on12(32, Default::default(), &Backend, &[selected])
                    .unwrap()
            };
            let mut d = factory.create_device(1, 9, params()).unwrap();
            d.reset(1, params()).unwrap();
            assert!(d.on12_queue().unwrap().same_object(&queue));
            assert!(d.get_d3d12_device().unwrap().same_object(&native));
            let back = d.back_buffer(0).unwrap();
            let resource = nine::ResourceRef::Surface(&back);
            let gate = native.create_fence(0, 0).unwrap();
            let Underlying::Texture(texture) = d
                .unwrap_underlying_resource(&mut Backend, resource, &queue)
                .unwrap()
            else {
                panic!()
            };
            d.return_underlying_resource(&mut Backend, resource, &[(&gate, 1)])
                .unwrap();
            assert_eq!(
                d.unwrap_underlying_resource(&mut Backend, resource, &queue)
                    .err(),
                Some(Error::WAS_STILL_DRAWING)
            );
            native.remove();
            assert_eq!(create().err(), Some(d3d12::Error::DEVICE_REMOVED));
            assert_eq!(gate.signal(1), Err(d3d12::Error::DEVICE_REMOVED));
            assert_eq!(
                d.unwrap_underlying_resource(&mut Backend, resource, &queue)
                    .err(),
                Some(if ex {
                    Error::DEVICE_REMOVED
                } else {
                    Error::DEVICE_LOST
                })
            );
            texture.interop_image().id()
        };
        let next = create().unwrap();
        let factory = s
            .direct3d_create9_on12_ex(
                32,
                Default::default(),
                &Backend,
                &[Override {
                    device: Some(next.clone()),
                    enabled: true,
                    ..Default::default()
                }],
            )
            .unwrap();
        let d = factory.create_device(1, 9, params()).unwrap();
        let back = d.back_buffer(0).unwrap();
        assert_ne!(back.image.id(), old_id);
        d.clear(&mut Backend, &[], Some([0., 1., 0., 1.]), None, None)
            .unwrap();
        next.check_live().unwrap();
    }
}
