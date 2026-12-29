use super::*;
use crate::graphics::Rect;
use std::cell::{Cell, RefCell};

fn address(guest: &Guest, offset: usize) -> u64 {
    let end = offset + memory::pointer_bytes(guest);
    let mut bytes = [0; 8];
    bytes[..end - offset].copy_from_slice(&guest.memory[offset..end]);
    u64::from_le_bytes(bytes)
}

fn store_words<const N: usize>(guest: &mut Guest, offset: usize, data: [u32; N]) -> u64 {
    data.into_iter().enumerate().for_each(|(index, word)| {
        guest.store(offset + index * 4, &word.to_le_bytes());
    });
    guest.base + offset as u64
}

pub(super) struct TestDc(pub Rc<Cell<u32>>, pub bool);

impl DxgiDc for TestDc {
    fn handle(&self) -> u64 {
        117
    }

    fn close(self: Box<Self>, data: &mut [u8]) -> Result<Option<Rect>> {
        if data.len() == 1024 * 4096 {
            for row in data.chunks_exact_mut(4096).skip(3).take(16) {
                row[8..72].fill(42);
            }
            return Ok(self.1.then_some(Rect {
                left: 2,
                top: 3,
                right: 18,
                bottom: 19,
            }));
        }
        data[4..8].fill(42);
        Ok(Some(Rect {
            left: 1,
            top: 0,
            right: 2,
            bottom: 1,
        }))
    }
}

impl Drop for TestDc {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn dxgi_surface_creation_maps_and_unmaps_through_both_guest_layouts() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let out = host.base + 24;
        let device_out = host.base + 8;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::DxgiDevice,
            )
            .unwrap();
        let dxgi = address(&host, 8);
        let desc = store_words(&mut host, 48, [2, 2, 89, 1, 0]);
        let invalid_out = host.base + 1020;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                dxgi,
                8,
                &[desc, 2, 2, 0, invalid_out]
            )),
            Err(POINTER)
        );
        assert_eq!(process.entries.len(), 1);
        ready(process.invoke(&mut host, &mut backend, dxgi, 8, &[desc, 2, 2, 0, out])).unwrap();
        let surface = address(&host, 24);
        let another = address(&host, 24 + memory::pointer_bytes(&host));
        assert_ne!(surface, another);
        assert!(
            host.interface(surface)
                .unwrap()
                .interface()
                .derives(Interface::DxgiSurface)
        );
        let mapped = host.base + 96;
        ready(process.invoke(&mut host, &mut backend, surface, 9, &[mapped, 2])).unwrap();
        let pointer = memory::pointer_bytes(&host);
        assert_eq!(
            u32::from_le_bytes(host.memory[96..100].try_into().unwrap()),
            8
        );
        assert_eq!(address(&host, 96 + pointer), host.base + 896);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 9, &[mapped, 2])),
            Err(Error::INVALID_CALL)
        );
        host.memory[896..912].fill(19);
        ready(process.invoke(&mut host, &mut backend, surface, 10, &[])).unwrap();
        assert!(!host.mapped);
        ready(process.invoke(&mut host, &mut backend, surface, 9, &[mapped, 1])).unwrap();
        assert_eq!(&host.memory[896..912], &[19; 16]);
        ready(process.invoke(&mut host, &mut backend, surface, 10, &[])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 10, &[])),
            Err(Error::INVALID_CALL)
        );
    }
}

#[test]
fn dxgi_gdi_lease_keeps_access_exclusive_and_publishes_tracked_damage() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let closed = Rc::new(Cell::new(0));
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let device_out = host.base + 8;
        let texture_out = host.base + 24;
        let surface_out = host.base + 32;
        let dc_out = host.base + 40;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device,
            )
            .unwrap();
        let device = address(&host, 8);
        let desc = store_words(&mut host, 96, [2, 2, 1, 1, 87, 1, 0, 0, 0x20, 0, 0x200]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 5, &[desc, 0, texture_out])),
            Err(dxgi::Error::UNSUPPORTED.into())
        );
        host.gdi = Some(closed.clone());
        ready(process.invoke(&mut host, &mut backend, device, 5, &[desc, 0, texture_out])).unwrap();
        let texture = address(&host, 24);
        let Object::Texture2D(native) = process.get(&host, texture, Interface::Texture2D).unwrap()
        else {
            unreachable!()
        };
        native.image().replace_bytes(&[7; 16]).unwrap();
        let iid = host.store(160, &Interface::DxgiSurface1.iid());
        ready(process.invoke(&mut host, &mut backend, texture, 0, &[iid, surface_out])).unwrap();
        let surface = address(&host, 32);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 12, &[0])),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(&mut host, &mut backend, surface, 11, &[0, dc_out])).unwrap();
        assert_eq!(address(&host, 40), 117);
        assert!(native.image().leased());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 11, &[0, dc_out])),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(&mut host, &mut backend, surface, 12, &[0])).unwrap();
        assert_eq!(closed.get(), 1);
        assert!(!native.image().leased());
        assert_eq!(
            native.image().try_read(|v| v.to_vec()).unwrap(),
            [7; 4]
                .into_iter()
                .chain([42; 4])
                .chain([7; 8])
                .collect::<Vec<_>>()
        );
        ready(process.invoke(&mut host, &mut backend, surface, 11, &[1, dc_out])).unwrap();
        ready(process.invoke(&mut host, &mut backend, surface, 12, &[0])).unwrap();
        assert_eq!(closed.get(), 2);
        native
            .image()
            .try_read(|p| assert_eq!(&p[4..8], &[42; 4]))
            .unwrap();

        store_words(&mut host, 96, [1024, 1024]);
        ready(process.invoke(&mut host, &mut backend, device, 5, &[desc, 0, texture_out])).unwrap();
        let texture = address(&host, 24);
        let Object::Texture2D(native) = process.get(&host, texture, Interface::Texture2D).unwrap()
        else {
            unreachable!()
        };
        ready(process.invoke(&mut host, &mut backend, texture, 0, &[iid, surface_out])).unwrap();
        let surface = address(&host, 32);
        let image = native.image();
        image.replace_bytes(&vec![7; 4096 * 1024]).unwrap();
        image.uploaded();
        struct Transfer {
            downloaded: u32,
        }
        impl Renderer for Transfer {
            async fn synchronize_image(
                &mut self,
                image: &crate::graphics::Image,
            ) -> std::result::Result<(), RenderError> {
                self.downloaded += image.pitch() * image.height();
                assert!(image.accept_readback(image.revision(), vec![7; self.downloaded as usize]));
                Ok(())
            }
            fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
                unreachable!()
            }
            fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
                unreachable!()
            }
        }
        let hint = store_words(&mut host, 196, [1, 2, 4, 6]);
        for (step, tracks, discard, dirty, expected) in [
            (
                3,
                true,
                0,
                0,
                Rect {
                    left: 2,
                    top: 3,
                    right: 18,
                    bottom: 19,
                },
            ),
            (
                4,
                true,
                1,
                0,
                Rect {
                    left: 2,
                    top: 3,
                    right: 18,
                    bottom: 19,
                },
            ),
            (
                5,
                true,
                1,
                hint,
                Rect {
                    left: 1,
                    top: 2,
                    right: 18,
                    bottom: 19,
                },
            ),
            (6, false, 1, hint, image.bounds()),
        ] {
            host.gdi_tracks_damage = tracks;
            let mut backend = Transfer { downloaded: 0 };
            let previous = image.mark_gpu_write();
            ready(process.invoke(&mut host, &mut backend, surface, 11, &[discard, dc_out]))
                .unwrap();
            ready(process.invoke(&mut host, &mut backend, surface, 12, &[dirty])).unwrap();
            assert_eq!(closed.get(), step);
            assert_eq!(
                backend.downloaded,
                if discard == 0 { 4 * 1024 * 1024 } else { 0 }
            );
            let mut uploads = 0;
            let bytes = image
                .upload_changes(Some(previous), |r| {
                    assert_eq!(r, expected);
                    uploads += 1;
                    Ok::<_, ()>(u64::from((r.right - r.left) * (r.bottom - r.top) * 4))
                })
                .unwrap();
            assert_eq!(uploads, 1);
            if dirty == 0 {
                assert_eq!(bytes, 1024);
            }
            image
                .try_read(|p| {
                    for row in p.chunks_exact(4096).skip(3).take(16) {
                        assert_eq!(&row[8..72], &[42; 64]);
                        if discard == 0 {
                            assert_eq!(row[72], 7);
                        }
                    }
                })
                .unwrap();
            image.uploaded();
        }
    }
}

#[derive(Default)]
pub(super) struct TestDesktop {
    next: RefCell<Option<dxgi::CaptureFrame>>,
    revoked: Cell<bool>,
    sequence: Cell<u64>,
    available: RefCell<crate::graphics::BlitCompletion>,
}

impl dxgi::CaptureSource for Rc<TestDesktop> {
    fn description(&self) -> dxgi::CaptureDesc {
        dxgi::CaptureDesc {
            mode: dxgi::DisplayMode {
                extent: [2, 2],
                refresh: [60, 1],
                format: Some(crate::graphics::PixelFormat::Argb8888),
                scanline_ordering: 1,
                scaling: 1,
            },
            rotation: 1,
            system_memory: true,
        }
    }

    fn poll(&self, after: u64) -> dxgi::Result<dxgi::CapturePoll> {
        if self.revoked.get() {
            return Err(dxgi::Error::ACCESS_LOST);
        }
        let sequence = self.sequence.get();
        if sequence <= after {
            return Ok(dxgi::CapturePoll::Pending(self.available.borrow().clone()));
        }
        if let Some(frame) = self.next.take() {
            return Ok(dxgi::CapturePoll::Frame(Box::new(frame)));
        }
        let image = crate::graphics::Image::new(2, 2, crate::graphics::PixelFormat::Argb8888)?;
        image.replace_bytes(&[27; 16])?;
        Ok(dxgi::CapturePoll::Frame(Box::new(dxgi::CaptureFrame {
            sequence,
            image,
            present_time: 123,
            mouse_time: 122,
            accumulated: 1,
            rects_coalesced: false,
            protected_masked_out: true,
            cursor: Some([1, 0]),
            cursor_shape: None,
            moves: Vec::new(),
            dirty: None,
        })))
    }
}

#[path = "tests_capture_sequence.rs"]
mod capture_sequence;

#[test]
fn duplicate_output1_falls_back_to_desktop_and_shares_legacy_claim() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut r) = (Guest::new(width), Backend);
        let f = factory();
        let mut p = Process::new(f.clone());
        let dst = h.base + 24;
        let a = f.enum_adapter(0).unwrap();
        let mut publish = |object, interface| {
            p.output(&mut h, dst, object, interface).unwrap();
            address(&h, 24)
        };
        let output = publish(Object::Monitor(a.monitor(19)), Interface::DxgiOutput5);
        let d = publish(Object::Device(Device::new(a, &r)), Interface::Device);
        let foreign = publish(
            Object::Device(Device::new(factory().enum_adapter(0).unwrap(), &r)),
            Interface::Device,
        );
        let list = store_words(&mut h, 64, [10, 28, 87]);
        let desc = h.base + 96;
        for (device, err) in [(foreign, Error::INVALID_ARGUMENT), (d, Error::UNSUPPORTED)] {
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, output, 26, &[device, 0, 3, list, dst])),
                Err(err)
            );
        }
        h.desktop = Some(Rc::new(TestDesktop::default()));
        for count in [2, 3] {
            let args = [d, 0, count, list, dst];
            ready(p.invoke(&mut h, &mut r, output, 26, &args)).unwrap();
            let dup = address(&h, 24);
            ready(p.invoke(&mut h, &mut r, dup, 7, &[desc])).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 112), 87);
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, output, 22, &[d, dst])),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(ready(p.invoke(&mut h, &mut r, dup, 2, &[])), Ok(0));
            ready(p.invoke(&mut h, &mut r, output, 22, &[d, dst])).unwrap();
            let legacy = address(&h, 24);
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, output, 26, &args)),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(ready(p.invoke(&mut h, &mut r, legacy, 2, &[])), Ok(0));
        }
    }
}

#[test]
fn desktop_duplication_parks_without_holding_guest_and_publishes_one_frame() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let factory = factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let device = Device::new(adapter.clone(), &backend);
        let mut process = Process::new(factory);
        let out = host.base + 8;
        let device_out = host.base + 16;
        let duplication_out = host.base + 24;
        process
            .output(
                &mut host,
                out,
                Object::Monitor(adapter.monitor(19)),
                Interface::DxgiOutput1,
            )
            .unwrap();
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device,
            )
            .unwrap();
        let output = address(&host, 8);
        let device = address(&host, 16);
        let desktop = Rc::new(TestDesktop::default());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                output,
                22,
                &[device, duplication_out]
            )),
            Err(dxgi::Error::UNSUPPORTED.into())
        );
        host.desktop = Some(desktop.clone());
        ready(process.invoke(
            &mut host,
            &mut backend,
            output,
            22,
            &[device, duplication_out],
        ))
        .unwrap();
        let duplication = address(&host, 24);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                output,
                22,
                &[device, duplication_out]
            )),
            Err(dxgi::Error::INVALID_ARGUMENT.into())
        );
        let description = host.base + 96;
        let destinations = [host.base + 160, host.base + 208];
        let call = frame(
            &mut host,
            512,
            &[
                duplication,
                u64::from(u32::MAX),
                destinations[0],
                destinations[1],
            ],
            None,
        );
        use std::sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        };
        #[derive(Default)]
        struct Wakes(AtomicU32);
        impl std::task::Wake for Wakes {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let wakes = Arc::new(Wakes::default());
        let waker = std::task::Waker::from(wakes.clone());
        let mut context = std::task::Context::from_waker(&waker);
        for dest in destinations {
            let live = process.entries.len();
            wakes.0.store(0, Ordering::Relaxed);
            let mut old =
                std::pin::pin!(process.prepare_desktop_acquire(&host, call).unwrap().wait());
            assert!(old.as_mut().poll(&mut context).is_pending());
            desktop.sequence.set(1);
            desktop.available.take().complete();
            assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
            let reply = ready(old);
            host.recycled = Some(dest);
            host.memory[160..216].fill(0xa7);
            assert_eq!(
                reply.finish(&mut process, &mut host).unwrap().value,
                ReturnValue::HResult(POINTER.0)
            );
            assert_eq!(&host.memory[160..216], &[0xa7; 56]);
            assert_eq!(process.entries.len(), live);
            assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
            host.recycled = None;
            desktop.sequence.set(0);
        }
        let mut parked =
            std::pin::pin!(process.prepare_desktop_acquire(&host, call).unwrap().wait());
        assert!(parked.as_mut().poll(&mut context).is_pending());
        // The logical guest stays parked. Hand its backing to a different
        // worker and force growth there while the old allocation is live.
        let caller = std::thread::current().id();
        let memory = std::mem::take(&mut host.memory);
        host.memory = std::thread::spawn(move || {
            assert_ne!(std::thread::current().id(), caller);
            let mut grown = vec![0; 4096];
            grown[..memory.len()].copy_from_slice(&memory);
            assert_ne!(grown.as_ptr(), memory.as_ptr());
            grown[1024..1028].copy_from_slice(b"grow");
            grown
        })
        .join()
        .unwrap();
        assert!(parked.as_mut().poll(&mut context).is_pending());
        ready(process.invoke(&mut host, &mut backend, duplication, 7, &[description])).unwrap();
        assert_eq!(
            u32::from_le_bytes(host.memory[128..132].try_into().unwrap()),
            1
        );
        let zero = [0, destinations[0], destinations[1]];
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, duplication, 8, &zero)),
            Err(dxgi::Error::INVALID_CALL.into())
        );
        let required = host.base + 232;
        let dirty = host.base + 248;
        desktop.sequence.set(1);
        desktop.available.take().complete();
        let std::task::Poll::Ready(reply) = parked.poll(&mut context) else {
            panic!("capture event did not resume the guest")
        };
        let completed = reply.finish(&mut process, &mut host).unwrap();
        assert_eq!(&host.memory[1024..1028], b"grow");
        assert_eq!(completed.value, ReturnValue::HResult(0));
        assert_eq!(
            completed.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 16 } else { 0 }
        );
        assert_ne!(address(&host, 208), 0);
        assert_eq!(
            u32::from_le_bytes(host.memory[200..204].try_into().unwrap()),
            16
        );
        host.memory[248..264].fill(0xef);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                duplication,
                9,
                &[8, dirty, required]
            )),
            Err(dxgi::Error::MORE_DATA.into())
        );
        assert_eq!(&host.memory[248..264], &[0xef; 16]);
        assert_eq!(
            u32::from_le_bytes(host.memory[232..236].try_into().unwrap()),
            16
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            duplication,
            9,
            &[16, dirty, required],
        ))
        .unwrap();
        assert_eq!(
            &host.memory[248..264],
            [0u32, 0, 2, 2].map(u32::to_le_bytes).as_flattened()
        );
        let mapped = host.base + 272;
        ready(process.invoke(&mut host, &mut backend, duplication, 12, &[mapped])).unwrap();
        assert_eq!(
            address(&host, 272 + memory::pointer_bytes(&host)),
            host.base + 896
        );
        assert_eq!(&host.memory[896..912], &[27; 16]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, duplication, 14, &[])),
            Err(dxgi::Error::INVALID_CALL.into())
        );
        ready(process.invoke(&mut host, &mut backend, duplication, 13, &[])).unwrap();
        ready(process.invoke(&mut host, &mut backend, duplication, 14, &[])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, duplication, 8, &zero)),
            Err(dxgi::Error::WAIT_TIMEOUT.into())
        );
        let mut closing =
            std::pin::pin!(process.prepare_desktop_acquire(&host, call).unwrap().wait());
        assert!(closing.as_mut().poll(&mut context).is_pending());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, duplication, 2, &[])),
            Ok(0)
        );
        let std::task::Poll::Ready(reply) = closing.poll(&mut context) else {
            panic!("releasing the final duplication reference did not wake acquisition");
        };
        assert_eq!(
            reply.finish(&mut process, &mut host).unwrap().value,
            ReturnValue::HResult(dxgi::Error::ACCESS_LOST.0)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            output,
            22,
            &[device, duplication_out],
        ))
        .unwrap();
    }
}

#[test]
fn nt_shared_textures_reject_depth_stencil_and_resource_clamp_before_publication() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let device_out = host.base + 8;
        let texture_out = host.base + 16;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device1,
            )
            .unwrap();
        let device = address(&host, 8);
        let entries = process.entries.len();
        let pointer_size = memory::pointer_bytes(&host);
        let method = DeviceMethod::CreateTexture2D as u32;
        for (format, bind, misc) in [(44, 0x48, 0), (44, 0x08, 0), (28, 0x28, 0x80)] {
            let words = [2, 2, 1, 1, format, 1, 0, 0, bind, 0, misc];
            let ordinary = store_words(&mut host, 64, words);
            assert_eq!(
                ready(process.invoke(&mut host, &mut backend, device, method, &[ordinary, 0, 0])),
                Ok(1),
            );

            let mut shared = words;
            shared[10] |= 0x900;
            let shared = store_words(&mut host, 112, shared);
            host.memory[16..16 + pointer_size].fill(0x5a);
            for output in [0, texture_out] {
                assert_eq!(
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        device,
                        method,
                        &[shared, 0, output]
                    )),
                    Err(Error::INVALID_ARGUMENT),
                );
                assert_eq!(process.entries.len(), entries);
                assert_eq!(
                    &host.memory[16..16 + pointer_size],
                    &[0x5a; 8][..pointer_size]
                );
            }
        }
    }
}

#[test]
fn restricted_texture_shares_are_opened_only_by_the_creating_guest() {
    use crate::direct3d11::SharedTextures;

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut owner, mut peer, mut backend) = (Guest::new(width), Guest::new(width), Backend);
        let factory = factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let shares = SharedTextures::default();
        let mut creator = Process::with_shared_textures(factory.clone(), shares.clone());
        let mut consumer = Process::with_shared_textures(factory.clone(), shares);
        for (process, host) in [(&mut creator, &mut owner), (&mut consumer, &mut peer)] {
            let out = host.base + 8;
            process
                .output(
                    host,
                    out,
                    Object::Device(Device::new(adapter.clone(), &backend)),
                    Interface::Device1,
                )
                .unwrap();
            let factory_out = host.base + 48;
            process
                .output(
                    host,
                    factory_out,
                    Object::Factory(factory.clone()),
                    Interface::DxgiFactory2,
                )
                .unwrap();
        }
        let source = address(&owner, 8);
        let destination = address(&peer, 8);
        let owner_factory = address(&owner, 48);
        let peer_factory = address(&peer, 48);
        let owner_iid = owner.store(176, &Interface::Texture2D.iid());
        let peer_iid = peer.store(176, &Interface::Texture2D.iid());
        let resource_iid = owner.store(160, &Interface::DxgiResource1.iid());
        let texture_out = owner.base + 16;
        let resource_out = owner.base + 24;
        let handle_out = owner.base + 32;
        let owner_out = owner.base + 40;
        let peer_out = peer.base + 40;
        let owner_luid = owner.base + 56;
        let peer_luid = peer.base + 56;
        let desc_out = owner.base + 320;
        let read = 0x8000_0000;
        let create = DeviceMethod::CreateTexture2D as u32;
        let legacy_open = DeviceMethod::OpenSharedResource as u32;
        for (i, (kind, restriction)) in [(2, 0x2000), (0x100, 0x4000), (0x900, 0x6000)]
            .into_iter()
            .enumerate()
        {
            let misc = kind | restriction;
            let desc = store_words(&mut owner, 96, [2, 2, 1, 1, 28, 1, 0, 0, 0x28, 0, misc]);
            ready(creator.invoke(
                &mut owner,
                &mut backend,
                source,
                create,
                &[desc, 0, texture_out],
            ))
            .unwrap();
            let texture = address(&owner, 16);
            ready(creator.invoke(
                &mut owner,
                &mut backend,
                texture,
                0,
                &[resource_iid, resource_out],
            ))
            .unwrap();
            let resource = address(&owner, 24);
            let name = [b'a' + i as u8, 0, 0, 0];
            let owner_name = owner.store(192, &name);
            let peer_name = peer.store(192, &name);
            let open = if kind == 0x900 {
                ready(creator.invoke(
                    &mut owner,
                    &mut backend,
                    resource,
                    13,
                    &[0, read, owner_name, handle_out],
                ))
                .unwrap();
                48
            } else {
                ready(creator.invoke(&mut owner, &mut backend, resource, 8, &[handle_out]))
                    .unwrap();
                legacy_open
            };
            let token = address(&owner, 32);
            ready(creator.invoke(
                &mut owner,
                &mut backend,
                source,
                open,
                &[token, owner_iid, owner_out],
            ))
            .unwrap();
            let opened = address(&owner, 40);
            ready(creator.invoke(&mut owner, &mut backend, opened, 10, &[desc_out])).unwrap();
            assert_eq!(&owner.memory[360..364], &misc.to_le_bytes());

            let before = consumer.entries.len();
            assert_eq!(
                ready(consumer.invoke(
                    &mut peer,
                    &mut backend,
                    destination,
                    open,
                    &[token, peer_iid, peer_out]
                )),
                Err(Error(0x8007_0005)),
            );
            if kind == 0x900 {
                ready(creator.invoke(
                    &mut owner,
                    &mut backend,
                    source,
                    49,
                    &[owner_name, read, owner_iid, owner_out],
                ))
                .unwrap();
                assert_eq!(
                    ready(consumer.invoke(
                        &mut peer,
                        &mut backend,
                        destination,
                        49,
                        &[peer_name, read, peer_iid, peer_out]
                    )),
                    Err(Error(0x8007_0005)),
                );
            }
            ready(creator.invoke(
                &mut owner,
                &mut backend,
                owner_factory,
                17,
                &[token, owner_luid],
            ))
            .unwrap();
            assert_eq!(
                ready(consumer.invoke(
                    &mut peer,
                    &mut backend,
                    peer_factory,
                    17,
                    &[token, peer_luid]
                )),
                Err(Error(0x8007_0005)),
            );
            assert_eq!(consumer.entries.len(), before);
            assert_eq!(address(&peer, 40), 0);
        }

        for (misc, expected) in [
            (0x2000, Error::INVALID_ARGUMENT),
            (0x1000 | 2, Error::UNSUPPORTED),
        ] {
            let desc = store_words(&mut owner, 96, [2, 2, 1, 1, 28, 1, 0, 0, 0x28, 0, misc]);
            assert_eq!(
                ready(creator.invoke(&mut owner, &mut backend, source, create, &[desc, 0, 0])),
                Err(expected),
            );
        }
    }
}

#[test]
fn versioned_shared_resource_calls_preserve_rights_and_guest_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let factory = factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let source = Device::new(adapter.clone(), &backend);
        let destination = Device::new(adapter, &backend);
        let mut process = Process::new(factory.clone());
        let source_out = host.base + 8;
        let destination_out = host.base + 16;
        let factory_out = host.base + 24;
        process
            .output(
                &mut host,
                source_out,
                Object::Device(source),
                Interface::Device1,
            )
            .unwrap();
        process
            .output(
                &mut host,
                destination_out,
                Object::Device(destination),
                Interface::Device1,
            )
            .unwrap();
        process
            .output(
                &mut host,
                factory_out,
                Object::Factory(factory),
                Interface::DxgiFactory2,
            )
            .unwrap();
        let source = address(&host, 8);
        let destination = address(&host, 16);
        let factory = address(&host, 24);
        let texture_out = host.base + 32;
        let resource_out = host.base + 40;
        let surface_out = host.base + 48;
        let handle_out = host.base + 56;
        let other_out = host.base + 64;
        let index_out = host.base + 72;
        let luid_out = host.base + 80;
        let desc = store_words(&mut host, 96, [2, 2, 2, 2, 87, 1, 0, 0, 0x28, 0, 0x900]);
        let resource_iid = host.store(160, &Interface::DxgiResource1.iid());
        let texture_iid = host.store(176, &Interface::Texture2D.iid());
        let name = host.store(192, &[b'r', 0, b'x', 0, 0, 0]);
        let local = "Local\\rx\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let local = host.store(224, &local);
        ready(process.invoke(&mut host, &mut backend, source, 5, &[desc, 0, texture_out])).unwrap();
        let texture = address(&host, 32);
        ready(process.invoke(
            &mut host,
            &mut backend,
            texture,
            0,
            &[resource_iid, resource_out],
        ))
        .unwrap();
        let resource = address(&host, 40);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, resource, 12, &[4, surface_out])),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(&mut host, &mut backend, resource, 12, &[3, surface_out])).unwrap();
        let surface = address(&host, 48);
        host.memory[72..76].fill(0xff);
        ready(process.invoke(
            &mut host,
            &mut backend,
            surface,
            13,
            &[texture_iid, other_out, index_out],
        ))
        .unwrap();
        assert_eq!(
            host.interface(address(&host, 64)).unwrap().id,
            host.interface(texture).unwrap().id
        );
        assert_eq!(&host.memory[72..76], &3u32.to_le_bytes());
        let read = 0x8000_0000;
        let bad_out = host.base + 1022;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                resource,
                13,
                &[0, read, name, bad_out]
            )),
            Err(POINTER)
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            resource,
            13,
            &[0, read, local, handle_out],
        ))
        .unwrap();
        let handle = address(&host, 56);
        assert_ne!(handle, 0);
        assert!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                resource,
                13,
                &[0, read, name, handle_out]
            ))
            .is_err()
        );
        ready(process.invoke(&mut host, &mut backend, factory, 17, &[handle, luid_out])).unwrap();
        let Object::Device(owner) = process.get(&host, source, Interface::Device1).unwrap() else {
            unreachable!()
        };
        assert_eq!(
            &host.memory[80..88],
            &owner.dxgi_device().adapter().desc().luid.to_le_bytes()
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                destination,
                49,
                &[name, 1, texture_iid, other_out]
            )),
            Err(Error(0x8007_0005))
        );
        ready(process.invoke(
            &mut host,
            &mut backend,
            destination,
            49,
            &[name, read, texture_iid, other_out],
        ))
        .unwrap();
        let named = address(&host, 64);
        ready(process.invoke(
            &mut host,
            &mut backend,
            destination,
            48,
            &[handle, texture_iid, other_out],
        ))
        .unwrap();
        let opened = address(&host, 64);
        let identities =
            [texture, named, opened].map(|address| host.interface(address).unwrap().id);
        assert_ne!(identities[0], identities[1]);
        assert_ne!(identities[1], identities[2]);
        let images = [texture, named, opened].map(|address| {
            let Object::Texture2D(texture) =
                process.get(&host, address, Interface::Texture2D).unwrap()
            else {
                unreachable!()
            };
            assert_eq!(texture.array_size(), 2);
            assert_eq!(texture.desc().mip_levels, 2);
            std::array::from_fn::<_, 4, _>(|index| {
                texture
                    .storage
                    .subresource((index % 2) as u32, (index / 2) as u32)
                    .unwrap()
                    .id()
            })
        });
        assert_eq!(images, [images[0]; 3]);
        let Object::Texture2D(writable) =
            process.get(&host, texture, Interface::Texture2D).unwrap()
        else {
            unreachable!()
        };
        let Object::Texture2D(readable) = process.get(&host, opened, Interface::Texture2D).unwrap()
        else {
            unreachable!()
        };
        let source_mutex = writable.keyed_mutex().unwrap();
        let dest_mutex = readable.keyed_mutex().unwrap();
        source_mutex.try_acquire(0).unwrap();
        let target = owner
            .create_render_target_view_at_layer(&writable, 1, 1)
            .unwrap();
        let context = owner.immediate_context();
        context.set_render_target(Some(&target)).unwrap();
        assert!(context.render_target().is_some());
        source_mutex.release(&mut backend, 39).unwrap();
        assert!(context.render_target().is_none());
        dest_mutex.try_acquire(39).unwrap();
        dest_mutex.release(&mut backend, 0).unwrap();
        process.close_dxgi_shared_handle(handle).unwrap();
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                destination,
                48,
                &[handle, texture_iid, other_out]
            )),
            Err(dxgi::Error::INVALID_HANDLE.into())
        );
        assert!(process.get(&host, opened, Interface::Texture2D).is_ok());
    }
}

#[test]
fn explicit_output_ownership_cannot_be_released_by_another_guest() {
    let adapter = dxgi::AdapterDesc::new(1);
    let monitor = dxgi::MonitorDesc {
        adapter_luid: adapter.luid,
        handle: 13,
        device_name: [0; 32],
        desktop_rect: [0, 0, 2, 2],
        attached_to_desktop: true,
        rotation: 1,
    };
    let registry =
        dxgi::AdapterRegistry::new(vec![dxgi::AdapterSnapshot::new(adapter, vec![monitor])])
            .unwrap();
    let factory = registry.create_factory();
    let adapter = factory.enum_adapter(0).unwrap();
    let monitor = adapter.enum_output(0).unwrap();
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut backend = Backend;
        let guest = || {
            let mut process = Process::new(factory.clone());
            let mut host = Guest::new(width);
            let output = host.base + 8;
            let device = host.base + 16;
            process
                .output(
                    &mut host,
                    output,
                    Object::Monitor(monitor.clone()),
                    Interface::DxgiOutput,
                )
                .unwrap();
            process
                .output(
                    &mut host,
                    device,
                    Object::Device(Device::new(adapter.clone(), &backend)),
                    Interface::DxgiDevice,
                )
                .unwrap();
            let output = address(&host, 8);
            let device = address(&host, 16);
            (process, host, output, device)
        };
        let (mut a, mut host_a, output_a, device_a) = guest();
        let (mut b, mut host_b, output_b, device_b) = guest();
        ready(a.invoke(&mut host_a, &mut backend, output_a, 11, &[device_a, 0])).unwrap();
        ready(b.invoke(&mut host_b, &mut backend, output_b, 12, &[])).unwrap();
        assert_eq!(
            ready(b.invoke(&mut host_b, &mut backend, output_b, 11, &[device_b, 0])),
            Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
        );
        ready(a.invoke(&mut host_a, &mut backend, output_a, 12, &[])).unwrap();
        ready(b.invoke(&mut host_b, &mut backend, output_b, 11, &[device_b, 0])).unwrap();
        ready(a.invoke(&mut host_a, &mut backend, output_a, 12, &[])).unwrap();
        assert_eq!(
            ready(a.invoke(&mut host_a, &mut backend, output_a, 11, &[device_a, 0])),
            Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
        );
        ready(b.invoke(&mut host_b, &mut backend, output_b, 12, &[])).unwrap();
    }
}

#[test]
fn desktop_duplication_admits_four_processes_across_factories_in_the_same_session() {
    let adapter = dxgi::AdapterDesc::new(1);
    let output = |handle| dxgi::MonitorDesc {
        adapter_luid: adapter.luid,
        handle,
        device_name: [0; 32],
        desktop_rect: [0, 0, 2, 2],
        attached_to_desktop: true,
        rotation: 1,
    };
    let registry = dxgi::AdapterRegistry::new(vec![dxgi::AdapterSnapshot::new(
        adapter,
        vec![output(19), output(20)],
    )])
    .unwrap();
    let desktop = Rc::new(TestDesktop::default());
    let mut backend = Backend;
    let mut processes = Vec::new();
    for _ in 0..5 {
        let factory = registry.create_factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let mut process = Process::new(factory);
        let mut guest = Guest::new(PointerWidth::Bits64);
        guest.desktop = Some(desktop.clone());
        let device = Device::new(adapter.clone(), &backend);
        let device_out = guest.base + 8;
        process
            .output(
                &mut guest,
                device_out,
                Object::Device(device),
                Interface::Device,
            )
            .unwrap();
        for (index, offset) in [(0, 16), (1, 24)] {
            let output = guest.base + offset;
            process
                .output(
                    &mut guest,
                    output,
                    Object::Monitor(adapter.enum_output(index).unwrap()),
                    Interface::DxgiOutput1,
                )
                .unwrap();
        }
        processes.push((process, guest));
    }
    let duplicate =
        |(process, guest): &mut (Process, Guest), backend: &mut Backend, offset, result| {
            let device = address(guest, 8);
            let output = address(guest, offset);
            let destination = guest.base + result;
            ready(process.invoke(guest, backend, output, 22, &[device, destination]))
        };
    for application in &mut processes[..4] {
        duplicate(application, &mut backend, 16, 32).unwrap();
    }
    duplicate(&mut processes[0], &mut backend, 24, 40).unwrap();
    assert_eq!(
        duplicate(&mut processes[4], &mut backend, 16, 32),
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    );
    let (process, guest) = &mut processes[0];
    let first = address(guest, 32);
    assert_eq!(
        ready(process.invoke(guest, &mut backend, first, 2, &[])),
        Ok(0)
    );
    assert_eq!(
        duplicate(&mut processes[4], &mut backend, 16, 32),
        Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
    );
    let (process, guest) = &mut processes[0];
    let last = address(guest, 40);
    assert_eq!(
        ready(process.invoke(guest, &mut backend, last, 2, &[])),
        Ok(0)
    );
    duplicate(&mut processes[4], &mut backend, 16, 32).unwrap();
}

#[test]
fn output1_enumerates_only_host_stereo_modes_and_matches_the_requested_kind() {
    let (mut host, mut backend) = (Guest::new(PointerWidth::Bits64), Backend);
    let factory = factory();
    let adapter = factory.enum_adapter(0).unwrap();
    host.dxgi_monitor = Some((
        19,
        dxgi::MonitorDesc {
            adapter_luid: adapter.desc().luid,
            handle: 19,
            device_name: [0; 32],
            desktop_rect: [0, 0, 64, 32],
            attached_to_desktop: true,
            rotation: 1,
        },
    ));
    let mode = dxgi::DisplayMode {
        extent: [32, 16],
        refresh: [60, 1],
        format: Some(crate::graphics::PixelFormat::Argb8888),
        scanline_ordering: 1,
        scaling: 1,
    };
    host.dxgi_stereo_modes = vec![
        mode,
        dxgi::DisplayMode {
            extent: [16, 8],
            ..mode
        },
    ];
    let mut process = Process::new(factory);
    let out = host.base + 8;
    process
        .output(
            &mut host,
            out,
            Object::Monitor(adapter.monitor(19)),
            Interface::DxgiOutput1,
        )
        .unwrap();
    let output = address(&host, 8);
    let count = host.base + 24;
    let descs = host.base + 128;
    for (flags, expected) in [(0, 1u32), (4, 2), (12, 3)] {
        host.store(24, &3u32.to_le_bytes());
        ready(process.invoke(
            &mut host,
            &mut backend,
            output,
            19,
            &[87, flags, count, descs],
        ))
        .unwrap();
        assert_eq!(&host.memory[24..28], &expected.to_le_bytes());
        assert_eq!(&host.memory[156..160], &[0; 4]);
        if flags != 0 {
            assert_eq!(&host.memory[188..192], &1u32.to_le_bytes());
        }
    }
    let requested = store_words(&mut host, 256, [32, 16, 60, 1, 87, 1, 1, 1]);
    ready(process.invoke(&mut host, &mut backend, output, 20, &[requested, descs, 0])).unwrap();
    assert_eq!(&host.memory[128..132], &32u32.to_le_bytes());
    assert_eq!(&host.memory[156..160], &1u32.to_le_bytes());
    host.store(284, &[0; 4]);
    ready(process.invoke(&mut host, &mut backend, output, 20, &[requested, descs, 0])).unwrap();
    assert_eq!(&host.memory[128..132], &64u32.to_le_bytes());
    assert_eq!(&host.memory[156..160], &[0; 4]);
}

#[test]
fn queued_occlusion_deliveries_require_a_live_registration() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        guest.event = Some(std::sync::Arc::new(|| {}));
        let mut renderer = Backend;
        let f = factory();
        let mut process = Process::new(f.clone());
        let out = guest.base + 32;
        process
            .output(&mut guest, out, Object::Factory(f), Interface::DxgiFactory2)
            .unwrap();
        let reference = address(&guest, 32);
        for unregister in [true, false] {
            for (slot, args) in [(21, &[1, 0x403, out][..]), (22, &[75, out][..])] {
                guest.store(32, &[0xa5; 8]);
                ready(process.invoke(&mut guest, &mut renderer, reference, slot, args)).unwrap();
                let cookie = memory::at_u32(&guest.memory, 32);
                assert_ne!(cookie, 0);
                assert_eq!(guest.memory[36..40], [0xa5; 4]);
                if unregister {
                    ready(process.invoke(
                        &mut guest,
                        &mut renderer,
                        reference,
                        23,
                        &[cookie.into()],
                    ))
                    .unwrap();
                }
            }
            let delivered: Vec<_> = guest
                .dxgi13
                .queued
                .drain(..)
                .filter_map(|item| item.upgrade())
                .collect();
            if unregister {
                assert!(delivered.is_empty());
            } else {
                assert_eq!(delivered.len(), 2);
                assert!(matches!(
                    delivered[0].0,
                    dxgi::NotificationTarget::Window {
                        handle: 1,
                        message: 0x403
                    }
                ));
                assert!(matches!(
                    delivered[1].0,
                    dxgi::NotificationTarget::Event(75)
                ));
            }
        }
    }
}

#[test]
fn mixed_residency_checks_every_mip_and_publishes_the_complete_array_once() {
    use crate::direct3d11::{
        BufferBind, BufferDesc, BufferUsage, Texture2DDesc, TextureBind, TextureUsage,
    };
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut r) = (Guest::new(width), WindowBackend::default());
        let f = factory();
        let d = Device::new(f.enum_adapter(0).unwrap(), &r);
        let foreign = Device::new(f.enum_adapter(0).unwrap(), &r);
        let mut p = Process::new(f);
        let out = h.base + 24;
        let mut publish = |object, interface| {
            p.output(&mut h, out, object, interface).unwrap();
            address(&h, 24)
        };
        let dev = publish(Object::Device(d.clone()), Interface::DxgiDevice);
        let buf = |owner: &Device| {
            owner
                .create_buffer(
                    BufferDesc {
                        byte_width: 16,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Default,
                    },
                    Some(&[7; 16]),
                )
                .unwrap()
        };
        let a = publish(Object::Buffer(buf(&d)), Interface::Buffer);
        let b = publish(Object::Buffer(buf(&foreign)), Interface::Buffer);
        let tex = d
            .create_texture_2d(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    mip_levels: 3,
                    format: crate::graphics::PixelFormat::Abgr8888,
                    bind: TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .unwrap();
        let t = publish(Object::Texture2D(tex), Interface::Texture2D);
        let array = h.base + 64;
        let stride = memory::pointer_bytes(&h);
        let status = h.base + 112;
        for (last, evict, lost, expected, hr) in [
            (a, false, false, [1u32, 1, 1], Ok(0)),
            (a, true, false, [1, 2, 1], Ok(0)),
            (
                b,
                true,
                false,
                [0xaaaa_aaaa; 3],
                Err(Error::INVALID_ARGUMENT),
            ),
            (a, false, true, [2; 3], Err(Error::DEVICE_REMOVED)),
        ] {
            for (i, ptr) in [a, t, last].into_iter().enumerate() {
                h.store(64 + i * stride, &ptr.to_le_bytes()[..stride]);
            }
            h.store(112, &[0xaa; 16]);
            r.evict_mip = evict;
            if lost {
                d.dxgi_device().loss().report();
            }
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, dev, 9, &[array, status, 3])),
                hr
            );
            assert_eq!(
                &h.memory[112..124],
                expected.map(u32::to_le_bytes).as_flattened()
            );
            assert_eq!(h.memory[124..128], [0xaa; 4]);
        }
    }
}

#[test]
fn dxgi_virtual_stereo_window_cookies_unregister_only_as_stereo() {
    let mut guest = Guest::new(PointerWidth::Bits32);
    let mut renderer = Backend;
    let factory = factory();
    let mut process = Process::new(factory.clone());
    let pointer = guest.base + 16;
    let output = guest.base + 32;
    process
        .output(
            &mut guest,
            pointer,
            Object::Factory(factory),
            Interface::DxgiFactory2,
        )
        .unwrap();
    let reference = address(&guest, 16);
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, reference, 14, &[])),
        Ok(0)
    );
    assert_eq!(
        ready(process.invoke(
            &mut guest,
            &mut renderer,
            reference,
            18,
            &[1, 0x401, output]
        )),
        Ok(0)
    );
    let cookie = u64::from(u32::from_le_bytes(guest.memory[32..36].try_into().unwrap()));
    assert_ne!(cookie, 0);
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, reference, 23, &[cookie])),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, reference, 20, &[cookie])),
        Ok(0)
    );
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, reference, 20, &[cookie])),
        Err(Error::INVALID_CALL)
    );
}

#[test]
fn dxgi_waitable_fullscreen_requires_a_d3d12_direct_queue_for_the_same_window() {
    use crate::dxgi::{AdapterDesc, AdapterRegistry, AdapterSnapshot, MonitorDesc};
    let mut guest = Guest::new(PointerWidth::Bits32);
    let window = 13;
    let monitor = MonitorDesc {
        adapter_luid: 7,
        handle: 14,
        device_name: [0; 32],
        desktop_rect: [0, 0, 64, 64],
        attached_to_desktop: true,
        rotation: 1,
    };
    guest.dxgi_monitor = Some((window, monitor));
    guest.exclusive = Some(Rc::new(ExclusiveOutput::default()));
    let registry = AdapterRegistry::new(vec![AdapterSnapshot::new(
        AdapterDesc::new(7),
        vec![monitor],
    )])
    .unwrap();
    let factory = registry.create_factory();
    let mut renderer = WindowBackend::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let mut process = Process::new(factory.clone());
    for (offset, object, interface) in [
        (8, Object::Device(device), Interface::Device),
        (16, Object::Factory(factory), Interface::DxgiFactory2),
    ] {
        let output = guest.base + offset;
        process
            .output(&mut guest, output, object, interface)
            .unwrap();
    }
    let device = address(&guest, 8);
    let factory = address(&guest, 16);
    let desc = store_words(
        &mut guest,
        64,
        [64, 64, 28, 0, 1, 0, 0x20, 2, 0, 3, 3, 0x40],
    );
    let mode = store_words(&mut guest, 112, [60, 1, 0, 0, 0]);
    let out = guest.base + 24;

    let parameters = [device, window, desc, mode, 0, out];
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, factory, 15, &parameters)),
        Err(Error::INVALID_CALL)
    );
    let slot = guest.base + 32;
    process
        .bind_d3d12_device(&mut guest, &renderer, 0, slot)
        .unwrap();
    let device12 = address(&guest, 32);
    let iid = guest.store(256, &Interface::CommandQueue12.iid());
    let queue_desc = store_words(&mut guest, 288, [0; 4]);
    ready(process.invoke(
        &mut guest,
        &mut renderer,
        device12,
        8,
        &[queue_desc, iid, slot],
    ))
    .unwrap();
    let queue = address(&guest, 32);
    ready(process.invoke(
        &mut guest,
        &mut renderer,
        factory,
        15,
        &[queue, window, desc, mode, 0, out],
    ))
    .unwrap();
    let chain = address(&guest, 24);
    let iid = guest.store(256, &Interface::DxgiSwapChain2.iid());
    ready(process.invoke(&mut guest, &mut renderer, chain, 0, &[iid, slot])).unwrap();
    let chain2 = address(&guest, 32);
    ready(process.invoke(&mut guest, &mut renderer, chain2, 32, &[out])).unwrap();
    assert_eq!(memory::at_u32(&guest.memory, 24), 1);
    for limit in [0, 1, 16, 17] {
        assert_eq!(
            ready(process.invoke(&mut guest, &mut renderer, chain2, 31, &[limit])),
            if (1..=16).contains(&limit) {
                Ok(0)
            } else {
                Err(Error::INVALID_CALL)
            }
        );
    }
    for fullscreen in [0, 1, 0] {
        ready(process.invoke(&mut guest, &mut renderer, chain, 10, &[fullscreen, 0])).unwrap();
    }
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, chain, 13, &[0, 64, 64, 0, 0])),
        Err(Error::INVALID_CALL)
    );
}

#[test]
fn dxgi_flip_created_fullscreen_presents_before_any_explicit_transition() {
    use crate::dxgi::{AdapterDesc, AdapterRegistry, AdapterSnapshot, MonitorDesc};
    let mut guest = Guest::new(PointerWidth::Bits32);
    let window = 13;
    let monitor = MonitorDesc {
        adapter_luid: 7,
        handle: 14,
        device_name: [0; 32],
        desktop_rect: [0, 0, 64, 64],
        attached_to_desktop: true,
        rotation: 1,
    };
    guest.dxgi_monitor = Some((window, monitor));
    guest.exclusive = Some(Rc::new(ExclusiveOutput::default()));
    let registry = AdapterRegistry::new(vec![AdapterSnapshot::new(
        AdapterDesc::new(7),
        vec![monitor],
    )])
    .unwrap();
    let factory = registry.create_factory();
    let mut renderer = WindowBackend::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let mut process = Process::new(factory.clone());
    for (offset, object, interface) in [
        (8, Object::Device(device), Interface::Device),
        (16, Object::Factory(factory), Interface::DxgiFactory2),
    ] {
        let output = guest.base + offset;
        process
            .output(&mut guest, output, object, interface)
            .unwrap();
    }
    let device = address(&guest, 8);
    let factory = address(&guest, 16);
    let desc = store_words(&mut guest, 64, [64, 64, 28, 0, 1, 0, 0x20, 2, 0, 3, 3, 0]);
    let mode = store_words(&mut guest, 112, [60, 1, 0, 0, 0]);
    let out = guest.base + 24;
    ready(process.invoke(
        &mut guest,
        &mut renderer,
        factory,
        15,
        &[device, window, desc, mode, 0, out],
    ))
    .unwrap();

    let chain = address(&guest, 24);
    // Reuse dirty storage on TEST calls and validate the last rectangle
    // before the first real frame. No test call advances the sequence.
    // Put the last rectangle in a separate read. Check both wire decoding
    // (negative coordinates) and swap chain bounds before accepting a frame.
    let rects = guest.base + 160;
    for i in 0..33 {
        store_words(&mut guest, 160 + i * 16, [1, 1, 3, 3]);
    }
    let parameters = store_words(&mut guest, 144, [33, rects as u32, 0, 0]);
    let mut previous = None;
    for right in [3, u32::MAX, 3, 65, 3] {
        store_words(&mut guest, 160 + 32 * 16 + 8, [right]);
        let result =
            ready(process.invoke(&mut guest, &mut renderer, chain, 22, &[0, 1, parameters]));
        assert_eq!(
            result,
            if right > 64 {
                Err(Error::INVALID_CALL)
            } else {
                Ok(0)
            }
        );
        let allocation = (
            process.present_dirty.as_ptr(),
            process.present_dirty.capacity(),
        );
        assert_eq!(previous.get_or_insert(allocation), &allocation);
        ready(process.invoke(&mut guest, &mut renderer, chain, 17, &[out])).unwrap();
        assert_eq!(memory::at_u32(&guest.memory, 24), 0);
    }
    let parameters = store_words(&mut guest, 144, [0, 0, 0, 0]);
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, chain, 22, &[0, 0, parameters])),
        Ok(0)
    );
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, chain, 10, &[0, 0])),
        Ok(0)
    );
    assert_eq!(
        ready(process.invoke(&mut guest, &mut renderer, chain, 22, &[0, 0, parameters])),
        Err(Error::INVALID_CALL)
    );
}

#[test]
fn adapter_preference_and_luid_share_guest_budget_and_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut renderer) = (Guest::new(width), Backend);
        let luid = 0xfdec_1234_1234_9876;
        let registry = dxgi::AdapterRegistry::new(vec![
            dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(1), vec![]),
            dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(luid), vec![])
                .with_preferences(true, false),
        ])
        .unwrap();
        let adapter = registry.adapter_with_luid(luid).unwrap();
        let mut process = Process::new(registry.create_factory());
        let iid = host.store(64, &Interface::DxgiFactory7.iid());
        let out = host.base + 16;
        process.create_dxgi_factory(&mut host, iid, out).unwrap();
        let factory = address(&host, 16);
        let iid = host.store(64, &Interface::DxgiAdapter5.iid());
        ready(process.invoke(&mut host, &mut renderer, factory, 26, &[luid, iid, out])).unwrap();
        let first = address(&host, 16);
        ready(process.invoke(&mut host, &mut renderer, factory, 29, &[0, 1, iid, out])).unwrap();
        assert_eq!(address(&host, 16), first);
        let bytes = host.base + 128;
        ready(process.invoke(&mut host, &mut renderer, first, 15, &[0, 0, 123])).unwrap();
        ready(process.invoke(&mut host, &mut renderer, first, 14, &[0, 0, bytes])).unwrap();
        assert_eq!(
            u64::from_le_bytes(host.memory[152..160].try_into().unwrap()),
            123
        );
        assert_eq!(
            adapter
                .query_video_memory_info(process.process_id, 0, 0)
                .unwrap()
                .current_reservation,
            123
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, first, 21, &[1])),
            Err(Error::UNSUPPORTED)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, first, 21, &[3])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, first, 21, &[2])),
            Err(Error::UNSUPPORTED)
        );
        ready(process.invoke(&mut host, &mut renderer, first, 21, &[0])).unwrap();
        host.store(128, &[0xa5; 4]);
        ready(process.invoke(&mut host, &mut renderer, first, 20, &[bytes])).unwrap();
        assert_eq!(memory::at_u32(&host.memory, 128), 0);
        ready(process.invoke(&mut host, &mut renderer, first, 19, &[bytes])).unwrap();
        let offset = 128 + 272 + 3 * memory::pointer_bytes(&host);
        assert_eq!(&host.memory[offset..offset + 8], &luid.to_le_bytes());
        assert_eq!(memory::at_u32(&host.memory, offset + 8) & 0x40, 0);
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, factory, 28, &[1, bytes, 4])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, factory, 27, &[iid, out])),
            Err(dxgi::Error::NOT_FOUND.into())
        );
        assert_eq!(address(&host, 16), 0);
        ready(process.invoke(&mut host, &mut renderer, factory, 28, &[0, bytes, 4])).unwrap();
        assert_eq!(&host.memory[128..132], &[0; 4]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, factory, 28, &[0, bytes, 1])),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}

pub(super) struct WindowLease(pub Rc<()>);
impl dxgi::CoreWindowLease for WindowLease {
    fn window(&self) -> u64 {
        assert!(Rc::strong_count(&self.0) > 1);
        91
    }
}

#[test]
fn factory8_checks_target_ownership_before_publishing_chains() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut r) = (Guest::new(width), WindowBackend::default());
        let f = factory();
        let other = factory().enum_adapter(0).unwrap().monitor(13);
        let mut p = Process::new(f.clone());
        let d = Device::new(f.enum_adapter(0).unwrap(), &r);
        let dst = h.base + 24;
        let mut publish = |object, interface| {
            p.output(&mut h, dst, object, interface).unwrap();
            address(&h, 24)
        };
        let device = publish(Object::Device(d), Interface::Device);
        let fac = publish(Object::Factory(f.clone()), Interface::DxgiFactory8);
        let media = publish(Object::Factory(f), Interface::DxgiFactoryMedia2);
        let foreign = publish(Object::Monitor(other), Interface::DxgiOutput);
        let window = h.base + 400;
        let iid = h.store(152, &Interface::Unknown.iid());
        let desc = store_words(&mut h, 64, [1, 1, 28, 0, 1, 0, 0x20, 2, 0, 3, 3, 0, 0]);
        let params = h.store(192, &[0; 32]);
        for bad in [0, 551, 999] {
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, media, 5, &[device, bad, desc, 0, dst])),
                Err(if bad == 0 {
                    Error::INVALID_CALL
                } else {
                    Error(0x8007_0006)
                })
            );
        }
        for (obj, slot, args) in [
            (fac, 32, &[device, 92, desc, 0, 0, dst][..]),
            (fac, 33, &[device, window, desc, 0, dst][..]),
            (fac, 34, &[device, desc, 0, dst][..]),
            (media, 5, &[device, 550, desc, 0, dst][..]),
        ] {
            let mut restricted = args.to_vec();
            restricted[args.len() - 2] = foreign;
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, obj, slot, &restricted)),
                Err(Error::INVALID_CALL)
            );
            for (at, value, err) in [
                (112, 1, Error::UNSUPPORTED),
                (112, 100, Error::INVALID_ARGUMENT),
                (108, 0x800, Error::UNSUPPORTED),
            ] {
                h.store(at, &u32::to_le_bytes(value));
                assert_eq!(
                    ready(p.invoke(&mut h, &mut r, obj, slot, args)),
                    Err(err),
                    "slot {slot}, {value}"
                );
                assert_eq!(Rc::strong_count(&h.dxgi13.target), 1);
                h.store(at, &[0; 4]);
            }
            ready(p.invoke(&mut h, &mut r, obj, slot, args)).unwrap();
            let chain = address(&h, 24);
            assert_eq!(
                Rc::strong_count(&h.dxgi13.target),
                if matches!(slot, 5 | 33) { 2 } else { 1 }
            );
            let hwnd = ready(p.invoke(&mut h, &mut r, chain, 20, &[dst]));
            if slot == 32 {
                assert_eq!(hwnd, Ok(0));
                assert_eq!(address(&h, 24), 92);
            } else {
                assert_eq!(hwnd, Err(Error::INVALID_CALL));
            }
            for _ in 0..2 {
                let core = ready(p.invoke(&mut h, &mut r, chain, 21, &[iid, dst]));
                if slot == 33 {
                    assert_eq!(core, Ok(0));
                    assert_eq!(address(&h, 24), window);
                } else {
                    assert_eq!(core, Err(NO_INTERFACE));
                }
            }
            assert_eq!(ready(p.invoke(&mut h, &mut r, chain, 42, &[])), Ok(0));
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, chain, 8, &[0, 0x200])),
                Err(Error::INVALID_CALL)
            );
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, chain, 22, &[0, 0x200, params])),
                Err(Error::INVALID_CALL)
            );
            assert_eq!((r.media_refresh, r.presented_rotation), (0, None));
            assert_eq!(ready(p.invoke(&mut h, &mut r, chain, 2, &[])), Ok(0));
            assert_eq!(Rc::strong_count(&h.dxgi13.target), 1);
        }
        assert_eq!(h.dxgi13.published, 2);
    }
}

#[test]
fn factory8_publishes_only_compatible_colors_and_preserves_older_descriptor_sizes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut guest, mut renderer) = (Guest::new(width), WindowBackend::default());
        let monitor = dxgi::MonitorDesc {
            adapter_luid: 7,
            handle: 14,
            device_name: [0; 32],
            desktop_rect: [0, 0, 64, 64],
            attached_to_desktop: true,
            rotation: 1,
        };
        let registry = dxgi::AdapterRegistry::new(vec![dxgi::AdapterSnapshot::new(
            dxgi::AdapterDesc::new(7),
            vec![monitor],
        )])
        .unwrap();
        let factory = registry.create_factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let device = Device::new(adapter.clone(), &renderer);
        let mut process = Process::new(factory.clone());
        for (offset, object, interface) in [
            (8, Object::Device(device), Interface::Device),
            (16, Object::Factory(factory), Interface::DxgiFactory8),
            (
                32,
                Object::Monitor(adapter.enum_output(0).unwrap()),
                Interface::DxgiOutput6,
            ),
        ] {
            let output = guest.base + offset;
            process
                .output(&mut guest, output, object, interface)
                .unwrap();
        }
        let device = address(&guest, 8);
        let factory = address(&guest, 16);
        let output = address(&guest, 32);
        let desc = store_words(
            &mut guest,
            64,
            [64, 64, 28, 0, 1, 0, 0x20, 2, 0, 4, 3, 0, 1],
        );
        let out = guest.base + 24;
        let args = [device, desc, 0, out];
        assert_eq!(
            ready(process.invoke(&mut guest, &mut renderer, factory, 34, &args)),
            Err(Error::UNSUPPORTED)
        );
        guest.store(112, &0u32.to_le_bytes());
        ready(process.invoke(&mut guest, &mut renderer, factory, 34, &args)).unwrap();
        let chain = address(&guest, 24);
        let bytes = guest.store(128, &[0x5a; 160]);
        ready(process.invoke(&mut guest, &mut renderer, chain, 18, &[bytes])).unwrap();
        assert_eq!(guest.memory[176], 0x5a);
        ready(process.invoke(&mut guest, &mut renderer, chain, 41, &[bytes])).unwrap();
        assert_eq!(&guest.memory[128..180], &guest.memory[64..116]);
        assert_eq!(guest.memory[180], 0x5a);
        assert_eq!(
            ready(process.invoke(&mut guest, &mut renderer, chain, 42, &[])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut guest, &mut renderer, chain, 39, &[0; 7])),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            ready(process.invoke(
                &mut guest,
                &mut renderer,
                chain,
                43,
                &[0, 8, 8, 0, 0, 0, 0, 1]
            )),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(
            &mut guest,
            &mut renderer,
            chain,
            43,
            &[0, 8, 8, 0, 0, 0, 0, 0],
        ))
        .unwrap();
        ready(process.invoke(&mut guest, &mut renderer, chain, 41, &[bytes])).unwrap();
        assert_eq!(memory::at_u32(&guest.memory, 128), 8);
        ready(process.invoke(&mut guest, &mut renderer, output, 27, &[bytes])).unwrap();
        let base = 128 + 88 + memory::pointer_bytes(&guest);
        assert_eq!(memory::at_u32(&guest.memory, base), 8);
        assert_eq!(memory::at_u32(&guest.memory, base + 4), 0);
        for (i, value) in [
            0.64f32, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290, 0., 80., 80.,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                memory::at_u32(&guest.memory, base + 8 + 4 * i),
                value.to_bits()
            );
        }
        let changed = dxgi::MonitorDesc {
            desktop_rect: [0, 0, 80, 32],
            ..monitor
        };
        registry
            .publish(vec![dxgi::AdapterSnapshot::new(
                dxgi::AdapterDesc::new(7),
                vec![changed],
            )])
            .unwrap();
        ready(process.invoke(&mut guest, &mut renderer, output, 27, &[bytes])).unwrap();
        assert_eq!(memory::at_u32(&guest.memory, 128 + 72), 80);
        assert_eq!(memory::at_u32(&guest.memory, 128 + 76), 32);
        assert_eq!(memory::pointer(&guest, bytes + 88), Ok(14));
        assert_eq!(
            ready(process.invoke(
                &mut guest,
                &mut renderer,
                output,
                25,
                &[28, 0, device, bytes]
            )),
            Ok(0)
        );
        assert_eq!(memory::at_u32(&guest.memory, 128), 0);
    }
}

#[test]
fn guest_queue_chains_preserve_device_buffer_identity_and_present_affinity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut renderer) = (Guest::new(width), WindowBackend::default());
        let factory = factory();
        let mut process = Process::new(factory.clone());
        let factory_slot = host.base + 8;
        process
            .output(
                &mut host,
                factory_slot,
                Object::Factory(factory),
                Interface::DxgiFactory8,
            )
            .unwrap();
        let factory = address(&host, 8);
        let device_slot = host.base + 16;
        process
            .bind_d3d12_device(&mut host, &renderer, 0, device_slot)
            .unwrap();
        let dev = address(&host, 16);
        let queue_iid = host.store(288, &Interface::CommandQueue12.iid());
        for (offset, kind) in [(24, 0), (32, 0), (40, 3)] {
            let dst = host.base + offset;
            let queue_desc = store_words(&mut host, 320, [kind, 0, 0, 0]);
            ready(process.invoke(
                &mut host,
                &mut renderer,
                dev,
                8,
                &[queue_desc, queue_iid, dst],
            ))
            .unwrap();
        }
        let [q1, q2, bad] = [24, 32, 40].map(|offset| address(&host, offset));
        let desc = store_words(&mut host, 64, [4, 4, 28, 0, 1, 0, 0x20, 2, 0, 3, 3, 0, 0]);
        let out = host.base + 120;
        for wrong in [dev, bad] {
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut renderer,
                    factory,
                    34,
                    &[wrong, desc, 0, out]
                )),
                Err(Error::INVALID_CALL)
            );
        }
        ready(process.invoke(&mut host, &mut renderer, factory, 34, &[q1, desc, 0, out])).unwrap();
        let chain = address(&host, 120);
        let device_iid = host.store(128, &Interface::Device12.iid());
        let resource_iid = host.store(144, &Interface::Resource12.iid());
        ready(process.invoke(&mut host, &mut renderer, chain, 7, &[device_iid, out])).unwrap();
        assert_eq!(address(&host, 120), dev);
        let get_buffer =
            |process: &mut Process, host: &mut Guest, renderer: &mut WindowBackend, index| {
                ready(process.invoke(host, renderer, chain, 9, &[index, resource_iid, out]))
                    .unwrap();
                address(host, 120)
            };
        let buffer = get_buffer(&mut process, &mut host, &mut renderer, 0);
        assert_eq!(
            buffer,
            get_buffer(&mut process, &mut host, &mut renderer, 0)
        );
        let masks = store_words(&mut host, 160, [0, 1, 0]);
        let queues = host.base + 176;
        let write = |host: &mut Guest, index: usize, q: u64| {
            let size = memory::pointer_bytes(host);
            host.store(176 + index * size, &q.to_le_bytes()[..size]);
        };
        for (index, q) in [q1, q2, q1].into_iter().enumerate() {
            write(&mut host, index, q);
        }
        let resize = [3, 8, 8, 0, 0, masks, queues];
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, chain, 39, &resize)),
            Err(Error::INVALID_CALL)
        );
        for refs in [1, 0] {
            assert_eq!(
                ready(process.invoke(&mut host, &mut renderer, buffer, 2, &[])),
                Ok(refs)
            );
        }
        write(&mut host, 1, bad);
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, chain, 39, &resize)),
            Err(Error::INVALID_CALL)
        );
        let original = get_buffer(&mut process, &mut host, &mut renderer, 0);
        assert_eq!(original, buffer);
        ready(process.invoke(&mut host, &mut renderer, original, 2, &[])).unwrap();
        write(&mut host, 1, q2);
        let call = frame(&mut host, 512, &[chain, 3, 8, 8, 0, 0, masks, queues], None);
        assert_eq!(
            ready(process.invoke_frame(&mut host, &mut renderer, 39, call))
                .unwrap()
                .value,
            ReturnValue::HResult(0)
        );
        let next = get_buffer(&mut process, &mut host, &mut renderer, 0);
        assert_ne!(next, buffer);
        ready(process.invoke(&mut host, &mut renderer, next, 2, &[])).unwrap();
        ready(process.invoke(&mut host, &mut renderer, chain, 8, &[0, 0])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, chain, 36, &[])),
            Ok(1)
        );
        let fence_iid = host.store(240, &Interface::Fence12.iid());
        ready(process.invoke(&mut host, &mut renderer, dev, 36, &[0, 0, fence_iid, out])).unwrap();
        let gate = address(&host, 120);
        ready(process.invoke(&mut host, &mut renderer, q2, 15, &[gate, 1])).unwrap();
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut renderer,
                chain,
                8,
                &[0, dxgi::PRESENT_DO_NOT_WAIT.into()]
            )),
            Err(Error::WAS_STILL_DRAWING)
        );
        ready(process.invoke(&mut host, &mut renderer, q1, 14, &[gate, 1])).unwrap();
        ready(process.invoke(&mut host, &mut renderer, chain, 8, &[0, 0])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, chain, 36, &[])),
            Ok(2)
        );
        host.store(168, &2u32.to_le_bytes());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut renderer,
                chain,
                43,
                &[0, 8, 8, 0, 0, masks, queues, 0]
            )),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, chain, 36, &[])),
            Ok(2)
        );
        host.store(168, &0u32.to_le_bytes());
        let snapshot = |process: &Process, host: &Guest| {
            let Object::SwapChain(object) =
                process.get(host, chain, Interface::DxgiSwapChain5).unwrap()
            else {
                unreachable!()
            };
            let binding = object.borrow();
            let chain = binding.dxgi();
            (
                chain.get_buffer(2).unwrap().image().clone(),
                chain.present_queue().unwrap().clone(),
                chain.generation(),
            )
        };
        let (old, queue, generation) = snapshot(&process, &host);
        old.write(|bytes| bytes.fill(0x4d));
        for held in [true, false] {
            let visible = held.then(|| get_buffer(&mut process, &mut host, &mut renderer, 2));
            renderer.allocation_failure = !held;
            let expected = if held {
                Error::INVALID_CALL
            } else {
                Error::OUT_OF_MEMORY
            };
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut renderer,
                    chain,
                    43,
                    &[0, 16, 16, 0, 0, masks, queues, 0]
                )),
                Err(expected)
            );
            assert_eq!(
                ready(process.invoke(&mut host, &mut renderer, chain, 36, &[])),
                Ok(2)
            );
            assert_eq!(
                ready(process.invoke(&mut host, &mut renderer, chain, 42, &[])),
                Ok(0)
            );
            let (image, current, after) = snapshot(&process, &host);
            assert_eq!((image.id(), after), (old.id(), generation));
            assert!(
                image
                    .try_read(|bytes| bytes.iter().all(|v| *v == 0x4d))
                    .unwrap()
            );
            assert!(current.same_object(&queue));
            if let Some(view) = visible {
                ready(process.invoke(&mut host, &mut renderer, view, 2, &[])).unwrap();
            }
        }
        ready(process.invoke(
            &mut host,
            &mut renderer,
            chain,
            43,
            &[0, 8, 8, 0, 0, masks, queues, 0],
        ))
        .unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, chain, 36, &[])),
            Ok(0)
        );
    }
}

mod fullscreen_flip {
    use crate as ringdx;
    include!("../../../tests/support/fullscreen_flip.rs");
}

#[test]
fn waitable_fullscreen_preserves_scrgb_history_until_resize() {
    use crate::graphics::{Image, PixelFormat, modern::TextureSupport};
    type DrawResult = std::result::Result<(), RenderError>;
    #[derive(Default)]
    struct Capture {
        rows: std::collections::HashMap<u64, [f32; 4]>,
        frames: Vec<[f32; 4]>,
    }
    impl Renderer for Capture {
        fn video_support(&self) -> crate::graphics::VideoSupport {
            crate::graphics::VideoSupport {
                rgb: true,
                nv12: true,
                p010: false,
            }
        }
        fn process_video(&mut self, op: &crate::graphics::VideoProcess) -> DrawResult {
            assert_eq!(op.transform.source, op.luma_or_rgb.bounds());
            assert_eq!(op.transform.destination, op.output.bounds());
            assert_eq!(op.transform.alpha, 0.5);
            assert_eq!(op.output.format(), PixelFormat::Abgr8888);
            assert_eq!(op.output.height(), 2);
            assert_eq!(op.luma_or_rgb.width(), 32);
            assert!(op.transform.bt709 && op.transform.limited);
            self.rows.insert(op.output.id(), [0.5; 4]);
            Ok(())
        }
        fn modern_texture_support(&self, _: PixelFormat) -> TextureSupport {
            TextureSupport {
                render_target: true,
                texture_2d: true,
                display: true,
                ..Default::default()
            }
        }
        fn with_present_window<T>(
            &mut self,
            _: u64,
            _: u64,
            operation: impl FnOnce(&mut Self) -> std::result::Result<T, RenderError>,
        ) -> std::result::Result<T, RenderError> {
            operation(self)
        }
        fn preload(&mut self, _: &Image) -> DrawResult {
            Ok(())
        }
        fn draw(&mut self, _: Draw<'_>) -> DrawResult {
            unreachable!()
        }
        fn clear(&mut self, clear: Clear<'_>) -> DrawResult {
            let row = self.rows.entry(clear.target.id()).or_default();
            let red = clear.color.unwrap()[0];
            if clear.rects.is_empty() {
                row.fill(red);
            }
            for rect in clear.rects {
                row[rect.left as usize..rect.right as usize].fill(red);
            }
            Ok(())
        }
        fn copy_rect(
            &mut self,
            source: &Image,
            region: Rect,
            dest: &Image,
            x: u32,
            _: u32,
        ) -> DrawResult {
            let row = self.rows[&source.id()];
            let pixels = &row[region.left as usize..region.right as usize];
            self.rows.entry(dest.id()).or_default()[x as usize..][..pixels.len()]
                .copy_from_slice(pixels);
            Ok(())
        }
        fn present_display_image(
            &mut self,
            image: &Image,
            _: u32,
            _: Option<&Rc<[[u16; 256]; 3]>>,
        ) -> DrawResult {
            self.frames.push(self.rows[&image.id()]);
            Ok(())
        }
    }
    let mut capture = Capture::default();
    let mut nv12 = vec![128; 64 * 48];
    nv12[..64 * 32].fill(235);
    let frame = fullscreen_flip::VideoFrame {
        bytes: nv12,
        format: 103,
        pitch: 64,
        color_space: 8,
    };
    ready(fullscreen_flip::run(
        &mut capture,
        1755,
        Some(frame),
        |_| {},
        |_| {},
    ))
    .unwrap();
    assert_eq!(
        capture.frames,
        [
            [2., 2., -0.5, 2.],
            [2., 0.25, 0.25, -0.5],
            [2.; 4],
            [-0.5; 4],
            [0.5; 4]
        ]
    );
}
// SDK a40ed3186943620f304649a077b78f8271034736, shared/dxgi1_7.h, C vtables.
// Each row includes This. LUID and UINT64 use one extra x86 stack word.
#[test]
fn dxgi_17_matches_sdk_iids_returns_and_stack_cleanup() {
    use ReturnValue::{HResult, Pointer, Unsigned, Void};
    let (h, u, p, v) = (HResult(0), Unsigned(0), Pointer(0), Void);
    let check = |interface: Interface, iid: [u8; 16], slots: &[(u8, u32, ReturnValue)]| {
        assert_eq!(interface.iid(), iid);
        assert_eq!(interface.slots() as usize, slots.len());
        for (slot, &(args, words, kind)) in slots.iter().enumerate() {
            let sig = interface.signature(slot as u32).unwrap();
            let call = sig
                .complete(Frame::X86 { stack_pointer: 0 }, Ok(0))
                .unwrap();
            assert_eq!(
                (sig.args, call.x86_stack_argument_bytes, call.value),
                (args, words * 4, kind),
                "{interface:?} slot {slot}"
            );
        }
    };
    check(
        Interface::DxgiAdapter5,
        [
            60, 100, 100, 148, 91, 201, 116, 70, 138, 125, 238, 5, 72, 232, 192, 34,
        ],
        &[
            (3, 3, h), // QueryInterface
            (1, 1, u), // AddRef
            (1, 1, u), // Release
            (4, 4, h), // SetPrivateData
            (3, 3, h), // SetPrivateDataInterface
            (4, 4, h), // GetPrivateData
            (3, 3, h), // GetParent
            (3, 3, h), // EnumOutputs
            (2, 2, h), // GetDesc
            (3, 3, h), // CheckInterfaceSupport
            (2, 2, h), // GetDesc1
            (2, 2, h), // GetDesc2
            (3, 3, h), // RegisterHardwareContentProtectionTeardownStatusEvent
            (2, 2, v), // UnregisterHardwareContentProtectionTeardownStatus
            (4, 4, h), // QueryVideoMemoryInfo
            (4, 5, h), // SetVideoMemoryReservation
            (3, 3, h), // RegisterVideoMemoryBudgetChangeNotificationEvent
            (2, 2, v), // UnregisterVideoMemoryBudgetChangeNotification
            (2, 2, h), // GetDesc3
            (2, 2, h), // GetDesc4
            (2, 2, h), // GetSingleAdapterHybridMode
            (2, 2, h), // SetSingleAdapterHybridMode
        ],
    );
    check(
        Interface::DxgiSwapChain5,
        [
            34, 191, 134, 144, 56, 147, 187, 67, 135, 206, 119, 144, 182, 67, 138, 127,
        ],
        &[
            (3, 3, h), // QueryInterface
            (1, 1, u), // AddRef
            (1, 1, u), // Release
            (4, 4, h), // SetPrivateData
            (3, 3, h), // SetPrivateDataInterface
            (4, 4, h), // GetPrivateData
            (3, 3, h), // GetParent
            (3, 3, h), // GetDevice
            (3, 3, h), // Present
            (4, 4, h), // GetBuffer
            (3, 3, h), // SetFullscreenState
            (3, 3, h), // GetFullscreenState
            (2, 2, h), // GetDesc
            (6, 6, h), // ResizeBuffers
            (2, 2, h), // ResizeTarget
            (2, 2, h), // GetContainingOutput
            (2, 2, h), // GetFrameStatistics
            (2, 2, h), // GetLastPresentCount
            (2, 2, h), // GetDesc1
            (2, 2, h), // GetFullscreenDesc
            (2, 2, h), // GetHwnd
            (3, 3, h), // GetCoreWindow
            (4, 4, h), // Present1
            (1, 1, u), // IsTemporaryMonoSupported
            (2, 2, h), // GetRestrictToOutput
            (2, 2, h), // SetBackgroundColor
            (2, 2, h), // GetBackgroundColor
            (2, 2, h), // SetRotation
            (2, 2, h), // GetRotation
            (3, 3, h), // SetSourceSize
            (3, 3, h), // GetSourceSize
            (2, 2, h), // SetMaximumFrameLatency
            (2, 2, h), // GetMaximumFrameLatency
            (1, 1, p), // GetFrameLatencyWaitableObject
            (2, 2, h), // SetMatrixTransform
            (2, 2, h), // GetMatrixTransform
            (1, 1, u), // GetCurrentBackBufferIndex
            (3, 3, h), // CheckColorSpaceSupport
            (2, 2, h), // SetColorSpace1
            (8, 8, h), // ResizeBuffers1
            (4, 4, h), // SetHDRMetaData
            (2, 2, h), // GetDesc2
            (1, 1, u), // GetColorSpace1
            (9, 9, h), // ResizeBuffers2
        ],
    );
    check(
        Interface::DxgiFactory8,
        [
            193, 69, 60, 105, 167, 57, 31, 76, 189, 211, 217, 163, 34, 155, 131, 33,
        ],
        &[
            (3, 3, h), // QueryInterface
            (1, 1, u), // AddRef
            (1, 1, u), // Release
            (4, 4, h), // SetPrivateData
            (3, 3, h), // SetPrivateDataInterface
            (4, 4, h), // GetPrivateData
            (3, 3, h), // GetParent
            (3, 3, h), // EnumAdapters
            (3, 3, h), // MakeWindowAssociation
            (2, 2, h), // GetWindowAssociation
            (4, 4, h), // CreateSwapChain
            (3, 3, h), // CreateSoftwareAdapter
            (3, 3, h), // EnumAdapters1
            (1, 1, u), // IsCurrent
            (1, 1, u), // IsWindowedStereoEnabled
            (7, 7, h), // CreateSwapChainForHwnd
            (6, 6, h), // CreateSwapChainForCoreWindow
            (3, 3, h), // GetSharedResourceAdapterLuid
            (4, 4, h), // RegisterStereoStatusWindow
            (3, 3, h), // RegisterStereoStatusEvent
            (2, 2, v), // UnregisterStereoStatus
            (4, 4, h), // RegisterOcclusionStatusWindow
            (3, 3, h), // RegisterOcclusionStatusEvent
            (2, 2, v), // UnregisterOcclusionStatus
            (5, 5, h), // CreateSwapChainForComposition
            (1, 1, u), // GetCreationFlags
            (4, 5, h), // EnumAdapterByLuid
            (3, 3, h), // EnumWarpAdapter
            (4, 4, h), // CheckFeatureSupport
            (5, 5, h), // EnumAdapterByGpuPreference
            (3, 3, h), // RegisterAdaptersChangedEvent
            (2, 2, h), // UnregisterAdaptersChangedEvent
            (7, 7, h), // CreateSwapChainForHwnd1
            (6, 6, h), // CreateSwapChainForCoreWindow1
            (5, 5, h), // CreateSwapChainForComposition1
        ],
    );
    check(
        Interface::DxgiFactoryMedia2,
        [
            144, 11, 236, 152, 24, 43, 166, 66, 159, 207, 67, 180, 111, 101, 64, 34,
        ],
        &[
            (3, 3, h), // QueryInterface
            (1, 1, u), // AddRef
            (1, 1, u), // Release
            (6, 6, h), // CreateSwapChainForCompositionSurfaceHandle
            (7, 7, h), // CreateDecodeSwapChainForCompositionSurfaceHandle
            (6, 6, h), // CreateSwapChainForCompositionSurfaceHandle1
        ],
    );
}

#[test]
fn flip_output_binding_and_keyed_offers_follow_their_owners_across_resize() {
    use crate::direct3d11::{SharedTextures, Texture2DDesc, TextureBind, TextureUsage};
    use crate::graphics::PixelFormat;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut r) = (Guest::new(width), WindowBackend::default());
        let f = factory();
        let d = Device::new(f.enum_adapter(0).unwrap(), &r);
        let other = Device::new(f.enum_adapter(0).unwrap(), &r);
        let ctx = d.immediate_context();
        let shares = SharedTextures::default();
        let mut p = Process::with_shared_textures(f.clone(), shares.clone());
        let result = h.base + 8;
        let mut publish = |object, interface| {
            p.output(&mut h, result, object, interface).unwrap();
            address(&h, 8)
        };
        let dev = publish(Object::Device(d.clone()), Interface::DxgiDevice4);
        let context = publish(Object::Immediate(ctx.clone()), Interface::DeviceContext);
        let created = ready(CreatedSwapChain::create(
            &f,
            &mut r,
            d.clone(),
            dxgi::SwapChainDesc {
                width: 4,
                height: 4,
                buffer_count: 3,
                format: PixelFormat::Abgr8888,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Window {
                    handle: 99,
                    extent: [4, 4],
                },
            },
            dxgi::SwapChainDetails::default(),
        ))
        .unwrap();
        let back = d
            .texture_from_back_buffer(created.dxgi().get_buffer(0).unwrap())
            .unwrap();
        let rtv = d.create_render_target_view(&back).unwrap();
        drop(back);
        let chain = publish(
            Object::SwapChain(Rc::new(RefCell::new(swap_chain::Chain::Immediate(created)))),
            Interface::DxgiSwapChain5,
        );
        let mut local = Vec::new();
        let mut remote = Vec::new();
        let mut addresses = Vec::new();
        for _ in 0..2 {
            let mut t = d
                .create_texture_2d(
                    Texture2DDesc {
                        width: 2,
                        height: 2,
                        mip_levels: 1,
                        format: PixelFormat::Argb8888,
                        bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                        usage: TextureUsage::Default,
                    },
                    None,
                )
                .unwrap();
            shares.export_keyed(&mut t).unwrap();
            let alias = shares
                .open(&other, t.shared_token().unwrap())
                .unwrap()
                .unwrap();
            local.push(t.keyed_mutex().unwrap());
            remote.push(alias.keyed_mutex().unwrap());
            addresses.push(publish(Object::Texture2D(t), Interface::DxgiResource));
        }
        let array = h.base + 64;
        let stride = memory::pointer_bytes(&h);
        for (i, ptr) in addresses.into_iter().enumerate() {
            h.store(64 + i * stride, &ptr.to_le_bytes()[..stride]);
        }
        local[0].try_acquire(0).unwrap();
        remote[1].try_acquire(0).unwrap();
        let offer = [2, array, 2, 0];
        assert_eq!(
            ready(p.invoke(&mut h, &mut r, dev, 18, &offer)),
            Err(Error::INVALID_ARGUMENT)
        );
        remote[1].release(&mut r, 1).unwrap();
        local[1].try_acquire(1).unwrap();
        ready(p.invoke(&mut h, &mut r, dev, 18, &offer)).unwrap();

        for (interval, flags, hr, retained) in [
            (0, u64::from(dxgi::PRESENT_TEST), Ok(0), true),
            (5, 0, Err(Error::INVALID_CALL), true),
            (0, 0, Ok(0), false),
            (0, u64::from(dxgi::PRESENT_DO_NOT_SEQUENCE), Ok(0), true),
        ] {
            ctx.set_render_target(Some(&rtv)).unwrap();
            assert_eq!(
                ready(p.invoke(&mut h, &mut r, chain, 8, &[interval, flags])),
                hr
            );
            ready(p.invoke(&mut h, &mut r, context, 89, &[1, result, 0])).unwrap();
            let actual = address(&h, 8);
            assert_eq!(actual != 0, retained);
            if actual != 0 {
                ready(p.invoke(&mut h, &mut r, actual, 2, &[])).unwrap();
            }
        }
        ctx.set_render_target(None).unwrap();
        drop(rtv);
        ready(p.invoke(&mut h, &mut r, chain, 43, &[0, 8, 8, 0, 0, 0, 0, 0])).unwrap();
        ready(p.invoke(&mut h, &mut r, dev, 19, &[2, array, 0])).unwrap();
        ready(p.invoke(&mut h, &mut r, dev, 18, &offer)).unwrap();
        h.store(8, &[0xaa; 12]);
        ready(p.invoke(&mut h, &mut r, dev, 19, &[2, array, result])).unwrap();
        assert_eq!(h.memory[8..16], [0; 8]);
        assert_eq!(h.memory[16..20], [0xaa; 4]);
        for mutex in local {
            mutex.release(&mut r, 2).unwrap();
        }
    }
}
