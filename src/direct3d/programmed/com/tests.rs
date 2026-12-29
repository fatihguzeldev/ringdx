use super::*;
use crate::graphics::{self as g, Image, PixelFormat};
use std::rc::Rc;

fn create(objects: &mut Objects, version: Version, width: PointerWidth) -> (ObjectId, ObjectId) {
    let factory = objects.export_factory(Factory::new(version)).unwrap();
    let mut bytes = [0u8; 68];
    let eight = version == Version::D3d8;
    let hwnd = if eight {
        24
    } else if width == PointerWidth::Bits32 {
        28
    } else {
        32
    };
    let tail = hwnd + if width == PointerWidth::Bits32 { 4 } else { 8 };
    bytes[8] = 21;
    bytes[if eight { 20 } else { 24 }] = 1;
    bytes[hwnd] = 12;
    bytes[tail] = 1;
    let span = abi::PresentLayout::new(version, width).size();
    bytes[span..].fill(0xad);
    let mut creation = DeviceCreation {
        adapter: 0,
        behavior: 0x40,
        device_type: 1,
        focus_window: 13,
    };
    let original = bytes;
    creation.adapter = 555;
    assert!(
        objects
            .create_device(factory, 9, creation, width, &mut bytes, [16, 16], None)
            .is_err()
    );
    assert_eq!(bytes, original);
    creation.adapter = 0;
    let device = objects
        .create_device(factory, 9, creation, width, &mut bytes, [16, 16], None)
        .unwrap();
    assert_eq!(&bytes[span..], &original[span..]);
    assert_eq!(&bytes[..4], &16u32.to_le_bytes());
    (factory, device)
}

#[test]
fn inherited_iids_and_queried_children_keep_exact_device_and_factory_alive() {
    for (v, width) in [
        (Version::D3d8, PointerWidth::Bits32),
        (Version::D3d9, PointerWidth::Bits64),
        (Version::D3d9Ex, PointerWidth::Bits32),
    ] {
        let mut objects = Objects::new(11);
        let (f, d) = create(&mut objects, v, width);
        assert_eq!(objects.query_interface(d, &Interface::Unknown.iid()), Ok(d));
        objects.release(d).unwrap();
        if v == Version::D3d9Ex {
            let sdk_device9 = [
                0x96, 0x3b, 0x22, 0xd0, 0x7a, 0xbf, 0xfd, 0x43, 0x92, 0xbd, 0xa4, 0x3b, 0x0d, 0x82,
                0xb9, 0xeb,
            ];
            assert_eq!(objects.query_interface(d, &sdk_device9), Ok(d));
            objects.release(d).unwrap();
        } else {
            assert_eq!(
                objects.query_interface(d, &Interface::Device9Ex.iid()),
                Err(NO_INTERFACE)
            );
        }
        let surface = objects.device_back_buffer(d, 0, 0).unwrap();
        let mut bytes = [0xadu8; 34];
        assert_eq!(
            objects.get_desc(surface, &mut bytes[..31]),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(bytes, [0xad; 34]);
        objects.get_desc(surface, &mut bytes).unwrap();
        let fields: Vec<u32> = bytes[..32]
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect();
        assert_eq!(
            fields,
            [
                21,
                1,
                Usage::RENDER_TARGET,
                0,
                if v == Version::D3d8 { 1024 } else { 0 },
                0,
                16,
                16
            ]
        );
        assert_eq!(bytes[32..], [0xad; 2]);
        let c = objects
            .container(surface, &Interface::Unknown.iid())
            .unwrap();
        assert_eq!(objects.back_buffer(c, 0), Ok(surface));
        objects.release(surface).unwrap();
        let target = objects
            .device(d)
            .unwrap()
            .render_target(0)
            .unwrap()
            .unwrap();
        assert_eq!(objects.export_surface(d, target), Ok(surface));
        objects.release(surface).unwrap();
        objects.release(c).unwrap();
        assert_eq!(objects.release(f), Ok(1));
        assert_eq!(objects.release(d), Ok(1));
        assert_eq!(objects.get_device(surface), Ok(d));
        assert_eq!(objects.get_direct3d(d), Ok(f));
        objects.release(d).unwrap();
        objects.release(f).unwrap();
        assert_eq!(objects.release(surface), Ok(0));
        assert!(objects.entries.is_empty());
        assert_eq!(objects.add_ref(surface), Err(Error::INVALID_CALL));
    }
}

#[test]
fn texture_container_survives_a_bound_level_and_reexport_after_guest_release() {
    let mut o = Objects::new(7);
    let (f, d) = create(&mut o, Version::D3d9, PointerWidth::Bits64);
    let tex = o
        .device_mut(d)
        .unwrap()
        .create_texture(
            TextureKind::Texture2D,
            16,
            16,
            1,
            2,
            PixelFormat::Argb8888,
            Usage(Usage::RENDER_TARGET),
            Pool::Default,
        )
        .unwrap();
    let id = o.export_texture(d, tex).unwrap();
    let level = o.texture_level(id, 0, 0).unwrap();
    let s = o.surface(level).unwrap().clone();
    o.device_mut(d)
        .unwrap()
        .set_render_target(0, Some(&s))
        .unwrap();
    drop(s);
    o.release(id).unwrap();
    o.release(level).unwrap();
    let bound = o.device(d).unwrap().render_target(0).unwrap().unwrap();
    assert_eq!(o.export_surface(d, bound), Ok(level));
    let parent = o.container(level, &Interface::BaseTexture9.iid()).unwrap();
    assert_eq!(parent, id);
    assert_eq!(o.set_texture_lod(parent, u32::MAX), Ok(0));
    assert_eq!(o.texture_lod(id), Ok(0));
    o.release(level).unwrap();
    o.release(parent).unwrap();
    o.release(d).unwrap();
    o.release(f).unwrap();
    assert!(o.entries.is_empty());
}

#[test]
fn ex_gpu_thread_priority_preserves_the_last_valid_setting() {
    let mut objects = Objects::new(1);
    let (_, ex) = create(&mut objects, Version::D3d9Ex, PointerWidth::Bits64);
    let device = objects.device_mut(ex).unwrap();
    assert_eq!(device.gpu_thread_priority(), 0);
    for priority in -7..=7 {
        device.set_gpu_thread_priority(priority).unwrap();
        assert_eq!(device.gpu_thread_priority(), priority);
        for invalid in [-8, 8, i32::MIN, i32::MAX] {
            assert_eq!(
                device.set_gpu_thread_priority(invalid),
                Err(Error::INVALID_CALL)
            );
            assert_eq!(device.gpu_thread_priority(), priority);
        }
    }
    let (_, classic) = create(&mut objects, Version::D3d9, PointerWidth::Bits64);
    let device = objects.device_mut(classic).unwrap();
    assert_eq!(device.set_gpu_thread_priority(1), Err(Error::INVALID_CALL));
    assert_eq!(device.gpu_thread_priority(), 0);
    assert_eq!(objects.device(ex).unwrap().gpu_thread_priority(), 7);
}

#[test]
fn resource_priority_follows_the_pool_and_survives_reexport() {
    for (version, eligible, other) in [
        (Version::D3d8, Pool::Managed, Pool::Default),
        (Version::D3d9, Pool::Managed, Pool::Default),
        (Version::D3d9Ex, Pool::Default, Pool::SystemMemory),
    ] {
        let mut objects = Objects::new(1);
        let (_, d) = create(&mut objects, version, PointerWidth::Bits64);
        for pool in [eligible, other] {
            let b = objects
                .device_mut(d)
                .unwrap()
                .create_buffer(BufferKind::Vertex, 4, Usage(0), pool)
                .unwrap();
            let id = objects.export_buffer(d, b.clone()).unwrap();
            let previous = objects.resource_priority(id).unwrap();
            assert_eq!(objects.set_resource_priority(id, 123), Ok(previous));
            objects.release(id).unwrap();
            let reopened = objects.export_buffer(d, b).unwrap();
            assert_eq!(
                objects.resource_priority(reopened),
                Ok(if pool == eligible { 123 } else { 0 })
            );
        }
    }
}

#[test]
fn internal_chain_bindings_allow_reset_after_all_guest_chain_and_back_buffer_refs_go_away() {
    let mut o = Objects::new(44);
    let (_, d) = create(&mut o, Version::D3d9, PointerWidth::Bits32);
    let params = o.device(d).unwrap().presentation_parameters();
    let chain = o.create_additional_chain(d, params).unwrap();
    let buf = o.back_buffer(chain, 0).unwrap();
    o.set_render_target(d, 0, Some(buf)).unwrap();
    o.release(chain).unwrap();
    assert_eq!(
        o.device_mut(d).unwrap().reset(9, params),
        Err(Error::INVALID_CALL)
    );
    o.release(buf).unwrap();
    assert!(o.device_mut(d).unwrap().reset(9, params).is_ok());
}

#[test]
fn create_query_occlusion_rejects_probe_and_creation_without_publishing() {
    use crate::graphics::{Clear, Draw, RenderError, Renderer};
    // WebGPU's boolean visibility guarantee is insufficient for a count.
    struct Predicates;
    impl Renderer for Predicates {
        fn supports_occlusion_predicates(&self) -> bool {
            true
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    assert_eq!(QueryType::Occlusion as u32, 9);
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for version in [Version::D3d9, Version::D3d9Ex] {
            let mut objects = Objects::new(6);
            let (factory, device) = create(&mut objects, version, width);
            let entries = objects.entries.len();
            let refs = objects.entry(device).unwrap().count;
            let mut output = factory;
            for probe in [true, false] {
                let result = objects.create_query_into(
                    device,
                    &Predicates,
                    QueryType::Occlusion,
                    (!probe).then_some(&mut output),
                );
                assert_eq!(result, Err(Error::NOT_AVAILABLE));
                assert_eq!(result.unwrap_err().0, 0x8876_086a);
                assert_eq!(output, factory);
                assert_eq!(objects.entries.len(), entries);
                assert_eq!(objects.entry(device).unwrap().count, refs);
            }
            // A supported null probe also has no allocation or refcount effect.
            objects
                .create_query_into(device, &Predicates, QueryType::Event, None)
                .unwrap();
            assert_eq!(objects.entries.len(), entries);
            assert_eq!(objects.entry(device).unwrap().count, refs);
            objects
                .create_query_into(device, &Predicates, QueryType::Event, Some(&mut output))
                .unwrap();
            assert_eq!(objects.query_type(output), Ok(QueryType::Event));
            assert_eq!(objects.release(output), Ok(0));
            assert_eq!(objects.release(device), Ok(0));
            assert_eq!(objects.release(factory), Ok(0));
        }
    }
}

#[test]
fn pending_query_flushes_only_when_requested_and_preserves_result_until_ready() {
    use crate::graphics::{BlitCompletion, Clear, Draw, RenderError, Renderer};
    #[derive(Default)]
    struct Queue {
        receipt: BlitCompletion,
        submits: u32,
    }
    impl Renderer for Queue {
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
            Ok(Some(self.receipt.clone()))
        }
        fn submit_pending(&mut self) -> std::result::Result<(), RenderError> {
            self.submits += 1;
            Ok(())
        }
    }
    let mut queue = Queue::default();
    let mut o = Objects::new(6);
    let (_, d) = create(&mut o, Version::D3d9, PointerWidth::Bits64);
    let q = o.create_query(d, &queue, QueryType::Event).unwrap();
    assert_eq!(o.query_type(q).unwrap().result_bytes(), 4);
    o.issue(q, &mut queue, QueryIssue::End).unwrap();
    let mut out = [0xdd; 4];
    assert_eq!(o.query_data(q, &mut queue, Some(&mut out), 0), Ok(false));
    assert_eq!(
        o.query_data(q, &mut queue, Some(&mut out), 2),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(queue.submits, 0);
    assert_eq!(o.query_data(q, &mut queue, Some(&mut out), 1), Ok(false));
    assert_eq!(out, [0xdd; 4]);
    queue.receipt.complete();
    assert_eq!(o.query_data(q, &mut queue, Some(&mut out), 1), Ok(true));
    assert_eq!(out, 1u32.to_le_bytes());
    assert_eq!(queue.submits, 1);
}

#[test]
fn private_data_keeps_native_references_per_view_and_allows_reentrant_release() {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    const TAG: [u8; 16] = [29; 16];
    #[derive(Default)]
    struct Unknown {
        count: Cell<u32>,
        remove_on_add: RefCell<Option<ResourcePrivateData>>,
    }
    impl GuestUnknown for Unknown {
        fn add_ref(&self) {
            self.count.set(self.count.get() + 1);
            if let Some(data) = self.remove_on_add.take() {
                data.free(TAG).unwrap();
            }
        }
        fn release(&self) {
            self.count.set(self.count.get() - 1);
        }
    }
    for (version, width, n) in [
        (Version::D3d8, PointerWidth::Bits32, 4),
        (Version::D3d9, PointerWidth::Bits64, 8),
    ] {
        let mut objects = Objects::new(1);
        let (_, device) = create(&mut objects, version, width);
        let texture = objects
            .device_mut(device)
            .unwrap()
            .create_texture(
                TextureKind::Texture2D,
                2,
                2,
                1,
                2,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Managed,
            )
            .unwrap();
        let tex = objects.export_texture(device, texture).unwrap();
        let level = objects.texture_level(tex, 0, 0).unwrap();
        let parent = objects.private_data(tex).unwrap();
        let view = objects.private_data(level).unwrap();
        parent
            .set(TAG, width, 0, 3, PrivateValue::Bytes(b"abc"))
            .unwrap();
        assert_eq!(view.get(TAG, None, None), Err(Error::NOT_FOUND));
        let unknown = Rc::new(Unknown::default());
        let input = || PrivateValue::Unknown {
            pointer: 0x1234,
            object: unknown.clone(),
        };
        view.set(TAG, width, 1, n, input()).unwrap();
        assert_eq!(unknown.count.get(), 1);
        assert_eq!(
            view.set(TAG, width, 1, n + 1, input()),
            Err(Error::INVALID_CALL)
        );
        let mut size = 0;
        view.get(TAG, Some(&mut size), None).unwrap();
        assert_eq!(size, n);
        let mut guarded = [0xa5; 10];
        size = 1;
        assert_eq!(
            view.get(TAG, Some(&mut size), Some(&mut guarded)),
            Err(Error::MORE_DATA)
        );
        assert_eq!((size, guarded, unknown.count.get()), (n, [0xa5; 10], 1));
        objects.release(level).unwrap();
        let same = objects.texture_level(tex, 0, 0).unwrap();
        assert_eq!(same, level);
        unknown
            .remove_on_add
            .replace(Some(objects.private_data(same).unwrap()));
        view.get(TAG, Some(&mut size), Some(&mut guarded)).unwrap();
        assert_eq!(
            &guarded[..n as usize],
            &0x1234u64.to_le_bytes()[..n as usize]
        );
        assert_eq!((guarded[n as usize], unknown.count.get()), (0xa5, 1));
        unknown.release(); // the guest-owned successful GetPrivateData result
        view.set(TAG, width, 1, n, input()).unwrap();
        let mut out = [0; 3];
        size = 3;
        parent.get(TAG, Some(&mut size), Some(&mut out)).unwrap();
        assert_eq!(&out, b"abc");
        objects.release(same).unwrap();
        objects.release(tex).unwrap();
        assert_eq!(unknown.count.get(), 0);
        assert_eq!(view.free(TAG), Err(Error::INVALID_CALL));
    }
}

#[derive(Default)]
struct Cache {
    images: HashMap<u64, u64>,
    uploads: usize,
    streams: Vec<Rc<[u8]>>,
}
impl g::Renderer for Cache {
    fn clear(&mut self, _: g::Clear<'_>) -> std::result::Result<(), g::RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: g::Draw<'_>) -> std::result::Result<(), g::RenderError> {
        unreachable!()
    }
    fn preload(&mut self, s: &Image) -> std::result::Result<(), g::RenderError> {
        self.uploads += 1;
        self.images.insert(s.id(), s.revision());
        Ok(())
    }
    fn image_resident(&self, s: &Image) -> bool {
        self.images.get(&s.id()) == Some(&s.revision())
    }
    fn evict(&mut self, image: &Image) -> std::result::Result<(), g::RenderError> {
        self.images.remove(&image.id());
        Ok(())
    }
    fn preload_buffer(&mut self, b: &Rc<[u8]>) -> std::result::Result<(), g::RenderError> {
        if !self.streams.iter().any(|old| Rc::ptr_eq(old, b)) {
            self.streams.push(b.clone());
        }
        Ok(())
    }
}

#[test]
fn ex_residency_requires_a_local_view_and_tracks_destination_eviction() {
    use g::Renderer;
    let mut source = Objects::new(1);
    let mut destination = Objects::new(2);
    let (_, a) = create(&mut source, Version::D3d9Ex, PointerWidth::Bits32);
    let (_, b) = create(&mut destination, Version::D3d9Ex, PointerWidth::Bits64);
    let desc = SharedTextureDesc {
        width: 4,
        height: 4,
        format: PixelFormat::Argb8888,
        usage: Usage(0),
    };
    let mut registry = SharedResources::new();
    let (original, token) = registry
        .export_texture(source.device_mut(a).unwrap(), desc)
        .unwrap();
    let opened = registry
        .open_texture(destination.device_mut(b).unwrap(), token, desc)
        .unwrap();
    let original = source.export_texture(a, original).unwrap();
    let opened = destination.export_texture(b, opened).unwrap();
    let source_level = source.texture_level(original, 0, 0).unwrap();
    let level = destination.texture_level(opened, 0, 0).unwrap();
    let producer_image = source.surface(source_level).unwrap().image();
    let image = destination.surface(level).unwrap().image();
    assert_eq!(producer_image.id(), image.id());
    let owner = ResourceRef::Texture(source.texture(original).unwrap());
    let local = [
        ResourceRef::Texture(destination.texture(opened).unwrap()),
        ResourceRef::Surface(destination.surface(level).unwrap()),
    ];

    let mut producer = Cache::default();
    let mut consumer = Cache::default();
    producer.preload(producer_image).unwrap();
    let a = source.device(a).unwrap();
    let b = destination.device(b).unwrap();
    assert_eq!(
        a.check_resource_residency(&producer, &[owner]),
        Ok(Residency::GpuAccessible)
    );
    assert_eq!(
        b.check_resource_residency(&consumer, &local),
        Ok(Residency::SharedMemory)
    );
    assert_eq!(
        b.check_resource_residency(&consumer, &[local[0], owner]),
        Err(Error::INVALID_CALL)
    );

    consumer.preload(image).unwrap();
    assert_eq!(
        b.check_resource_residency(&consumer, &local),
        Ok(Residency::GpuAccessible)
    );
    assert_eq!(
        b.check_resource_residency(&consumer, &[owner]),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        b.evict_managed_resources(&mut consumer),
        Err(Error::INVALID_CALL)
    );
    assert!(consumer.image_resident(image));
    consumer.evict(image).unwrap();
    assert_eq!(
        b.check_resource_residency(&consumer, &local),
        Ok(Residency::SharedMemory)
    );
    assert_eq!(
        a.check_resource_residency(&producer, &[owner]),
        Ok(Residency::GpuAccessible)
    );
    assert_eq!((producer.uploads, consumer.uploads), (1, 1));
}

#[test]
fn managed_preload_reuses_resident_levels_and_skips_locked_or_nonmanaged_resources() {
    let mut objs = Objects::new(1);
    let (_, device) = create(&mut objs, Version::D3d9, PointerWidth::Bits32);
    let t = objs
        .device_mut(device)
        .unwrap()
        .create_texture(
            TextureKind::Texture2D,
            4,
            4,
            1,
            3,
            PixelFormat::Argb8888,
            Usage(0),
            Pool::Managed,
        )
        .unwrap();
    t.set_lod(1);
    let texture = objs.export_texture(device, t).unwrap();
    let level = objs.texture_level(texture, 1, 0).unwrap();
    let mut cache = Cache::default();
    objs.preload(level, &mut cache).unwrap();
    objs.preload(texture, &mut cache).unwrap();
    assert_eq!(cache.uploads, 2);
    let mut lock = objs
        .surface(level)
        .unwrap()
        .lock(None, LockFlags(0))
        .unwrap();
    lock.bytes_mut().unwrap()[0] = 99;
    objs.preload(level, &mut cache).unwrap();
    assert_eq!(cache.uploads, 2);
    lock.unlock().unwrap();
    objs.preload(texture, &mut cache).unwrap();
    assert_eq!(cache.uploads, 3);
    for pool in [Pool::Default, Pool::Managed] {
        let b = objs
            .device_mut(device)
            .unwrap()
            .create_buffer(BufferKind::Vertex, 12, Usage(0), pool)
            .unwrap();
        let id = objs.export_buffer(device, b).unwrap();
        let map = objs.buffer(id).unwrap().lock(0, 0, LockFlags(0)).unwrap();
        objs.preload(id, &mut cache).unwrap();
        drop(map);
        objs.preload(id, &mut cache).unwrap();
        objs.preload(id, &mut cache).unwrap();
        assert_eq!(cache.streams.len(), usize::from(pool == Pool::Managed));
    }
}

#[test]
fn fullscreen_ex_mode_follows_the_live_output_across_factory_device_and_chain_getters() {
    use crate::directdraw::{AdapterSelector, DisplayMode, DisplaySession};
    let desktop = DisplayMode::new(64, 48, 32, 60);
    let low = DisplayMode::new(80, 60, 32, 60);
    let high = DisplayMode::new(80, 60, 32, 75);
    let session = DisplaySession::with_modes(desktop, vec![desktop, low, high], 8 << 20).unwrap();
    let dd = session.create(AdapterSelector::Default, 0).unwrap();
    let observer = direct3d_create9(32, session.clone()).unwrap();
    let other_ex = direct3d_create9ex(32, session.clone()).unwrap();
    let mut o = Objects::new(2);
    let f = o
        .export_factory(direct3d_create9ex(32, session).unwrap())
        .unwrap();
    let mut params = [0u8; 56];
    for (at, value) in [(0, 80u32), (4, 60), (8, 22), (12, 1), (24, 1), (28, 7)] {
        params[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut mode = [0u8; 24];
    mode[..4].copy_from_slice(&24u32.to_le_bytes());
    let high_mode = abi::DisplayModeEx {
        width: 80,
        height: 60,
        refresh_hz: 75,
        format: PixelFormat::Xrgb8888,
        scanline_ordering: 1,
    };
    high_mode.write(&mut mode).unwrap();
    let ctor = DeviceCreation {
        adapter: 0,
        device_type: 1,
        focus_window: 7,
        behavior: 0x40,
    };
    let original = params;
    let d = o
        .create_device(
            f,
            3,
            ctor,
            PointerWidth::Bits32,
            &mut params,
            [0, 0],
            Some(&mode),
        )
        .unwrap();
    let window = PresentationParameters::windowed(8, 6, PixelFormat::Argb8888);
    let mut hidden = other_ex.create_device(4, 6, window).unwrap();
    assert_eq!(hidden.test_cooperative_level(), Ok(()));
    assert_eq!(hidden.check_device_state(), Ok(PresentStatus::Occluded));
    assert_eq!(
        hidden
            .present_with(PresentRequest::full(), |_, _, _| panic!("occluded"))
            .unwrap()
            .status,
        PresentStatus::Occluded
    );
    assert_eq!(dd.display_mode(), high);
    assert_eq!(observer.display_mode(0), Ok(high_mode));

    let main = o.swap_chain(d, 0).unwrap();
    let extra = o
        .create_additional_chain(
            d,
            PresentationParameters::windowed(8, 6, PixelFormat::Argb8888),
        )
        .unwrap();
    assert_eq!(o.swap_chain_display_mode(main), Ok(high_mode));
    let mut rotation = 9;
    let mut encoded = [0xff; 28];
    assert_eq!(
        o.swap_chain_display_mode_ex(extra, &mut encoded, Some(&mut rotation)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!((encoded, rotation), ([0xff; 28], 9));
    encoded[..4].copy_from_slice(&24u32.to_le_bytes());
    o.swap_chain_display_mode_ex(extra, &mut encoded, Some(&mut rotation))
        .unwrap();
    assert_eq!(abi::DisplayModeEx::decode(&encoded), Ok(high_mode));
    assert_eq!((&encoded[24..], rotation), (&[0xff; 4][..], 1));
    rotation = 9;
    let device = o.device_mut(d).unwrap();
    assert_eq!(
        device.get_display_mode_ex(2, None, Some(&mut rotation)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(rotation, 9);
    device
        .get_display_mode_ex(1, None, Some(&mut rotation))
        .unwrap();
    assert_eq!(rotation, 1);
    let mut low_mode = high_mode;
    low_mode.refresh_hz = 60;
    low_mode.write(&mut mode).unwrap();
    device
        .reset_from_parameters(
            3,
            PointerWidth::Bits32,
            &mut params,
            [0, 0],
            Some(&mode),
            |_, _| {},
        )
        .unwrap();
    assert_eq!(dd.display_mode(), low);
    assert_eq!(o.swap_chain_display_mode(extra), Ok(low_mode));
    let mut windowed = original;
    windowed[32] = 1;
    o.device_mut(d)
        .unwrap()
        .reset_from_parameters(
            3,
            PointerWidth::Bits32,
            &mut windowed,
            [0, 0],
            None,
            |_, _| {},
        )
        .unwrap();
    assert_eq!(dd.display_mode(), desktop);
    let mut fullscreen = original;
    o.device_mut(d)
        .unwrap()
        .reset_from_parameters(
            3,
            PointerWidth::Bits32,
            &mut fullscreen,
            [0, 0],
            Some(&mode),
            |_, _| {},
        )
        .unwrap();
    assert_eq!(o.release(d), Ok(2));
    o.release(main).unwrap();
    assert_eq!(dd.display_mode(), low);
    o.release(extra).unwrap();
    assert_eq!(dd.display_mode(), desktop);
    assert_eq!(hidden.check_device_state(), Ok(PresentStatus::ModeChanged));
    hidden.reset(4, window).unwrap();
    assert_eq!(hidden.check_device_state(), Ok(PresentStatus::Presented));
}

fn sdk_device(
    objects: &mut Objects,
    factory: ObjectId,
    width: PointerWidth,
    adapter: u32,
) -> ObjectId {
    let eight = factory.interface() == Interface::Factory8;
    let mut params = [0; 72];
    let hwnd = match (eight, width) {
        (true, _) => 24,
        (_, PointerWidth::Bits32) => 28,
        (_, PointerWidth::Bits64) => 32,
    };
    let size = match (eight, width) {
        (true, PointerWidth::Bits32) => 52,
        (true, PointerWidth::Bits64) => 56,
        (_, PointerWidth::Bits32) => 56,
        (_, PointerWidth::Bits64) => 64,
    };
    params[size..].fill(0xcd);
    params[8] = 21;
    params[if eight { 20 } else { 24 }] = 1;
    params[hwnd] = 11;
    params[hwnd + if width == PointerWidth::Bits32 { 4 } else { 8 }] = 1;
    let create = DeviceCreation {
        adapter,
        device_type: 1,
        focus_window: 12,
        behavior: 0x40,
    };
    let before = params;
    for (bad, error) in [
        (
            DeviceCreation {
                adapter: 99,
                device_type: 2,
                ..create
            },
            Error::INVALID_CALL,
        ),
        (
            DeviceCreation {
                device_type: 2,
                ..create
            },
            Error::NOT_AVAILABLE,
        ),
    ] {
        assert_eq!(
            objects.create_device(factory, 1, bad, width, &mut params, [16, 16], None),
            Err(error)
        );
        assert_eq!(params, before);
        assert_eq!(objects.entries.len(), 1);
        assert_eq!(objects.entry(factory).unwrap().count, 1);
    }
    let device = objects
        .create_device(factory, 1, create, width, &mut params, [16, 16], None)
        .unwrap();
    assert_eq!(&params[size..], &before[size..]);
    assert_eq!(
        objects.device(device).unwrap().creation_parameters(),
        create
    );
    device
}

#[test]
fn d3d8_sdk_resources_keep_native_iids_counts_and_descriptor_guards() {
    use crate::directdraw::DisplaySession;
    fn check(o: &mut Objects, id: ObjectId, iid: [u8; 16], bytes: usize) {
        let refs = o.entry(id).unwrap().count;
        assert_eq!(o.query_interface(id, &iid), Ok(id));
        assert_eq!(o.query_interface(id, &Interface::Unknown.iid()), Ok(id));
        assert_eq!(o.query_interface(id, &[0xff; 16]), Err(NO_INTERFACE));
        assert_eq!(o.entry(id).unwrap().count, refs + 2);
        o.release(id).unwrap();
        assert_eq!(o.release(id), Ok(refs));
        if bytes != 0 {
            let mut out = [0xcd; 36];
            assert_eq!(
                o.get_desc(id, &mut out[..bytes - 1]),
                Err(Error::INVALID_CALL)
            );
            assert_eq!(out, [0xcd; 36]);
            o.get_desc(id, &mut out).unwrap();
            assert!(out[bytes..].iter().all(|&x| x == 0xcd));
        }
    }
    // Native byte order from the SDK interfaces in d3d8.h.
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (sdk, installed) in [
            (120, SdkProfile::D3d8),
            (120, SdkProfile::D3d81),
            (220, SdkProfile::D3d81),
        ] {
            assert!(direct3d_create8(220, SdkProfile::D3d8, DisplaySession::default()).is_none());
            let mut o = Objects::new(31);
            let f = o
                .export_factory(
                    direct3d_create8(sdk, installed, DisplaySession::default()).unwrap(),
                )
                .unwrap();
            check(
                &mut o,
                f,
                0xdae8d91d771c404db0cf98fefdff9512u128.to_be_bytes(),
                0,
            );
            let d = sdk_device(&mut o, f, width, 0);
            check(
                &mut o,
                d,
                0xdfe58573e88fd54186b6d7b48547b6cfu128.to_be_bytes(),
                0,
            );
            let chain = o.swap_chain(d, 0).unwrap();
            check(
                &mut o,
                chain,
                0x8b088c92b9766b4ca536a590853876cdu128.to_be_bytes(),
                0,
            );
            let back = o.back_buffer(chain, 0).unwrap();
            check(
                &mut o,
                back,
                0xcaeb6eb926b3a54e882f2ff5bae021ddu128.to_be_bytes(),
                32,
            );
            o.release(back).unwrap();
            o.release(chain).unwrap();
            for (kind, iid, size) in [
                (
                    BufferKind::Vertex,
                    0xc7eaee8af905d444b591000b0df1cb95u128.to_be_bytes(),
                    24,
                ),
                (
                    BufferKind::Index16,
                    0x9a9c680e3d05a0449d92db0e3d750f86u128.to_be_bytes(),
                    20,
                ),
            ] {
                let b = o
                    .device_mut(d)
                    .unwrap()
                    .create_buffer(kind, 64, Usage(0), Pool::Managed)
                    .unwrap();
                let id = o.export_buffer(d, b).unwrap();
                check(&mut o, id, iid, size);
                assert_eq!(o.query_interface(id, &Interface::Resource8.iid()), Ok(id));
                o.release(id).unwrap();
                o.release(id).unwrap();
            }
            for (kind, iid) in [
                (
                    TextureKind::Texture2D,
                    0x75d5cde46628014fb12e7eece1ec9358u128.to_be_bytes(),
                ),
                (
                    TextureKind::Cube,
                    0x68b9e53eca2a344c8bb57e0c3d19b750u128.to_be_bytes(),
                ),
                (
                    TextureKind::Volume,
                    0xfaaa8a4b0f14ba429131597eafaa2eadu128.to_be_bytes(),
                ),
            ] {
                let tex = o
                    .device_mut(d)
                    .unwrap()
                    .create_texture(
                        kind,
                        8,
                        8,
                        if kind == TextureKind::Volume { 2 } else { 1 },
                        1,
                        PixelFormat::Argb8888,
                        Usage(0),
                        Pool::Managed,
                    )
                    .unwrap();
                let id = o.export_texture(d, tex).unwrap();
                check(&mut o, id, iid, 0);
                for base in [Interface::Resource8, Interface::BaseTexture8] {
                    assert_eq!(o.query_interface(id, &base.iid()), Ok(id));
                    o.release(id).unwrap();
                }
                let level = o.texture_level(id, 0, 0).unwrap();
                if kind == TextureKind::Volume {
                    check(
                        &mut o,
                        level,
                        0xf54973bdf114e4429c79972380db40c0u128.to_be_bytes(),
                        32,
                    )
                } else {
                    check(
                        &mut o,
                        level,
                        0xcaeb6eb926b3a54e882f2ff5bae021ddu128.to_be_bytes(),
                        32,
                    )
                }
                o.release(level).unwrap();
                o.release(id).unwrap();
            }
            o.release(d).unwrap();
            o.release(f).unwrap();
            assert!(o.entries.is_empty());
        }
    }
}

#[test]
fn d3d9_selects_the_same_secondary_adapter_as_dxgi_on_both_layouts() {
    use crate::{
        directdraw::{DisplayMode, DisplaySession},
        dxgi,
    };
    let mode = DisplayMode::new(640, 480, 32, 60);
    let mut displays = DisplaySession::with_modes(mode, vec![mode], 8 << 20).unwrap();
    let guid = [0x45; 16];
    displays
        .add_attached_display(guid, 99, mode, vec![mode], 8 << 20)
        .unwrap();
    let inventory = dxgi::Factory::new(vec![
        dxgi::AdapterDesc::new(1),
        dxgi::AdapterDesc::new(2).with_legacy_id(guid),
    ])
    .unwrap();
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for factory in [
            direct3d_create9(32, displays.clone()).unwrap(),
            direct3d_create9ex(32, displays.clone()).unwrap(),
        ] {
            let mut o = Objects::new(43);
            let f = o.export_factory(factory).unwrap();
            let d = sdk_device(&mut o, f, width, 1);
            let device = o.device(d).unwrap();
            let index = device.creation_parameters().adapter;
            let factory = device.factory();
            assert_eq!(factory.adapter_monitor(index), Some(99));
            let selected = inventory.enum_adapter(index).unwrap();
            assert_eq!(
                selected.desc().legacy_id(),
                Some(factory.adapter_guid(index).unwrap())
            );
            if device.version() == Version::D3d9Ex {
                assert_eq!(factory.adapter_luid(index).unwrap(), selected.desc().luid);
            }
            let mut id = [0xa5; 1104];
            assert_eq!(
                factory.adapter_identifier(99, 0, &mut id),
                Err(Error::INVALID_CALL)
            );
            assert_eq!(id, [0xa5; 1104]);
            factory.adapter_identifier(index, 0, &mut id).unwrap();
            assert_eq!(&id[1080..1096], &guid);
            assert_eq!(&id[1100..], &[0xa5; 4]);
            o.release(d).unwrap();
            o.release(f).unwrap();
            assert!(o.entries.is_empty());
        }
    }
}
