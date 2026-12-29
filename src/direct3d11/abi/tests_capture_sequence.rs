use super::*;

fn words<const N: usize>(host: &Guest, offset: usize) -> [usize; N] {
    std::array::from_fn(|i| {
        let p = offset + i * 4;
        u32::from_le_bytes(host.memory[p..p + 4].try_into().unwrap()) as usize
    })
}

#[test]
fn recover_the_second_desktop_from_moves_then_dirty_and_revoke_a_parked_capture() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let factory = factory();
        let adapter = factory.enum_adapter(0).unwrap();
        let device = Device::new(adapter.clone(), &backend);
        let mut process = Process::new(factory);
        let desktop = Rc::new(TestDesktop::default());
        host.desktop = Some(desktop.clone());
        let base = host.base;
        process
            .output(
                &mut host,
                base + 8,
                Object::Monitor(adapter.monitor(19)),
                Interface::DxgiOutput1,
            )
            .unwrap();
        process
            .output(
                &mut host,
                base + 16,
                Object::Device(device),
                Interface::Device,
            )
            .unwrap();
        let output = address(&host, 8);
        let device = address(&host, 16);
        ready(process.invoke(&mut host, &mut backend, output, 22, &[device, base + 24])).unwrap();
        let duplication = address(&host, 24);
        let mut prior = [0u8; 16];
        for (sequence, bytes) in [(1, [1, 2, 3, 4]), (2, [9, 4, 3, 4])] {
            desktop.sequence.set(sequence);
            let image =
                crate::graphics::Image::new(2, 2, crate::graphics::PixelFormat::Argb8888).unwrap();
            let pixels = bytes.map(|n: u8| [n, n + 10, n + 20, 255]);
            image.replace_bytes(pixels.as_flattened()).unwrap();
            let mut moves = Vec::new();
            let dirty = if sequence == 1 {
                None
            } else {
                // Move the bottom row up, then replace its first pixel.
                moves.push(dxgi::CaptureMove {
                    origin: [0, 1],
                    destination: Rect {
                        left: 0,
                        top: 0,
                        right: 2,
                        bottom: 1,
                    },
                });
                Some(vec![Rect {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1,
                }])
            };
            desktop.next.replace(Some(dxgi::CaptureFrame {
                sequence,
                image,
                present_time: sequence as i64,
                mouse_time: 0,
                accumulated: 1,
                rects_coalesced: false,
                protected_masked_out: false,
                cursor: None,
                cursor_shape: None,
                moves,
                dirty,
            }));
            ready(process.invoke(
                &mut host,
                &mut backend,
                duplication,
                8,
                &[0, base + 160, base + 208],
            ))
            .unwrap();
            let frame_resource = address(&host, 208);
            ready(process.invoke(&mut host, &mut backend, duplication, 12, &[base + 272])).unwrap();
            let [pitch] = words(&host, 272);
            let mapped = (address(&host, 272 + memory::pointer_bytes(&host)) - base) as usize;
            assert_eq!(pitch, 8);
            let full: [u8; 16] = host.memory[mapped..mapped + 16].try_into().unwrap();
            assert_eq!(full, pixels.as_flattened());
            if sequence == 2 {
                assert_eq!(words(&host, 200), [40]);
                for (slot, len, pos) in [(10, 24, 320), (9, 16, 344)] {
                    ready(process.invoke(
                        &mut host,
                        &mut backend,
                        duplication,
                        slot,
                        &[len, base + pos, base + 300],
                    ))
                    .unwrap();
                    assert_eq!(words(&host, 300), [len as usize]);
                }
                let [sx, sy, left, top, right, bottom] = words(&host, 320);
                let [l, t, r, b] = words(&host, 344);
                let mut rebuilt = prior;
                for y in top..bottom {
                    for x in left..right {
                        let src = pitch * (sy + y - top) + 4 * (sx + x - left);
                        let dst = pitch * y + 4 * x;
                        rebuilt[dst..dst + 4].copy_from_slice(&prior[src..src + 4]);
                    }
                }
                assert_ne!(rebuilt, full, "moves alone cannot recover the dirty pixel");
                let mut only_dirty = prior;
                for y in t..b {
                    let dst = pitch * y + 4 * l..pitch * y + 4 * r;
                    only_dirty[dst.clone()].copy_from_slice(&full[dst.clone()]);
                    rebuilt[dst.clone()].copy_from_slice(&full[dst]);
                }
                assert_ne!(
                    only_dirty, full,
                    "dirty alone cannot recover the adjacent move"
                );
                assert_eq!(rebuilt, full);
            }
            prior = full;
            for slot in [13, 14] {
                ready(process.invoke(&mut host, &mut backend, duplication, slot, &[])).unwrap();
            }
            ready(process.invoke(&mut host, &mut backend, frame_resource, 2, &[])).unwrap();
        }
        host.memory[160..216].fill(0xef);
        let call = frame(
            &mut host,
            512,
            &[duplication, u64::from(u32::MAX), base + 160, base + 208],
            None,
        );
        let mut wait = std::pin::pin!(process.prepare_desktop_acquire(&host, call).unwrap().wait());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(wait.as_mut().poll(&mut context).is_pending());
        desktop.revoked.set(true);
        desktop.available.take().complete();
        let std::task::Poll::Ready(reply) = wait.poll(&mut context) else {
            panic!("revoking desktop access did not stop acquisition")
        };
        assert_eq!(
            reply.finish(&mut process, &mut host).unwrap().value,
            ReturnValue::HResult(dxgi::Error::ACCESS_LOST.0)
        );
        assert_eq!(&host.memory[160..216], &[0xef; 56]);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                duplication,
                8,
                &[0, base + 160, base + 208]
            )),
            Err(dxgi::Error::ACCESS_LOST.into())
        );
    }
}
