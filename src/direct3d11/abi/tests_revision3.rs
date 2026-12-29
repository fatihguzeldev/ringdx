use super::*;

#[test]
fn query1_round_trips_queue_context_on_shared_com_identity() {
    struct QueueBackend;
    impl Renderer for QueueBackend {
        fn supports_queue_completion(&self) -> bool {
            true
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = QueueBackend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let mut process = Process::new(factory);
        let device_out = host.base + 64;
        let query_out = host.base + 80;
        let base_out = host.base + 96;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device3,
            )
            .unwrap();
        let device = memory::pointer(&host, device_out).unwrap();
        let descriptor = [0u32, 0, 3].map(u32::to_le_bytes).concat();
        let input = host.store(128, &descriptor);
        let output = host.store(160, &[255; 16]);
        macro_rules! call {
            ($object:expr, $slot:expr, $args:expr) => {
                ready(process.invoke(&mut host, &mut renderer, $object, $slot, $args))
            };
        }
        // The unsupported creation must neither publish a handle nor
        // validate as supported when the guest only requests a probe.
        let denied = host.store(
            224,
            &[4u32, 4, 1, 1, 28, 1, 0, 0, 0x20, 0, 0x80000, 0]
                .map(u32::to_le_bytes)
                .concat(),
        );
        let empty = host.store(280, &[0; 8]);
        for addr in [0, empty] {
            assert_eq!(
                call!(device, 54, &[denied, 0, addr]),
                Err(Error::UNSUPPORTED)
            );
            assert_eq!(memory::pointer(&host, empty).unwrap(), 0);
        }
        assert_eq!(call!(device, 60, &[input, 0]).unwrap(), 1);
        call!(device, 60, &[input, query_out]).unwrap();
        let query = memory::pointer(&host, query_out).unwrap();
        assert_eq!(
            host.interface(query).unwrap().interface(),
            Interface::Query1
        );
        let iid = host.store(192, &Interface::Query.iid());
        call!(query, 0, &[iid, base_out]).unwrap();
        let base = memory::pointer(&host, base_out).unwrap();
        assert_eq!(
            host.interface(base).unwrap().id,
            host.interface(query).unwrap().id
        );
        assert_eq!(call!(base, 7, &[]).unwrap(), 4);
        call!(base, 8, &[output]).unwrap();
        assert_eq!(memory::read::<4>(&host, output + 8).unwrap(), [255; 4]);
        call!(query, 9, &[output]).unwrap();
        assert_eq!(
            memory::read::<12>(&host, output).unwrap().as_slice(),
            descriptor
        );
        assert_eq!(memory::read::<4>(&host, output + 12).unwrap(), [255; 4]);
        host.store(136, &5u32.to_le_bytes());
        assert_eq!(
            call!(device, 60, &[input, query_out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::pointer(&host, query_out).unwrap(), query);
    }
}

#[test]
fn mapped_default_texture_copies_boxes_and_preserves_pitch_padding() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut backend = Backend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let device_out = host.base + 64;
        let context_out = host.base + 80;
        let texture_out = host.base + 96;
        let desc = host.store(
            112,
            &[4u32, 2, 1, 1, 28, 1, 0, 0, 0, 0x30000, 0, 1]
                .map(u32::to_le_bytes)
                .concat(),
        );
        let pixels = host.store(176, &[19; 32]);
        let pointer = memory::pointer_bytes(&host);
        let mut data = [0; 16];
        data[..pointer].copy_from_slice(&pixels.to_le_bytes()[..pointer]);
        data[pointer..pointer + 4].copy_from_slice(&16u32.to_le_bytes());
        let init = host.store(224, &data[..pointer + 8]);
        let area = host.store(248, &[1u32, 0, 0, 3, 2, 1].map(u32::to_le_bytes).concat());
        let update = host.store(
            280,
            &[
                1, 2, 3, 4, 5, 6, 7, 8, 255, 255, 255, 255, 9, 10, 11, 12, 13, 14, 15, 16,
            ],
        );
        let output = host.store(320, &[255; 36]);
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device3,
            )
            .unwrap();
        let device = memory::pointer(&host, device_out).unwrap();
        ready(process.invoke(&mut host, &mut backend, device, 61, &[context_out])).unwrap();
        let context = memory::pointer(&host, context_out).unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            54,
            &[desc, init, texture_out],
        ))
        .unwrap();
        let texture = memory::pointer(&host, texture_out).unwrap();
        assert_eq!(
            host.interface(texture).unwrap().interface(),
            Interface::Texture2D1
        );
        let projected = host.base + 384;
        ready(process.invoke(&mut host, &mut backend, texture, 11, &[projected])).unwrap();
        assert_eq!(
            memory::read::<48>(&host, desc).unwrap(),
            memory::read::<48>(&host, projected).unwrap()
        );
        let volume = host.store(
            448,
            &[2u32, 2, 2, 1, 28, 0, 0, 0x30000, 0, 1]
                .map(u32::to_le_bytes)
                .concat(),
        );
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                55,
                &[volume, 0, texture_out]
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::pointer(&host, texture_out).unwrap(), texture);
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                device,
                63,
                &[texture, 0, area, update, 12, 0]
            )),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(&mut host, &mut backend, context, 14, &[texture, 0, 3, 0, 0]))
            .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            63,
            &[texture, 0, area, update, 12, 0],
        ))
        .unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 15, &[texture, 0])).unwrap();
        ready(process.invoke(&mut host, &mut backend, context, 14, &[texture, 0, 1, 0, 0]))
            .unwrap();
        ready(process.invoke(
            &mut host,
            &mut backend,
            device,
            64,
            &[output, 20, 0, texture, 0, 0],
        ))
        .unwrap();
        assert_eq!(
            memory::read::<36>(&host, output).unwrap(),
            [
                19, 19, 19, 19, 1, 2, 3, 4, 5, 6, 7, 8, 19, 19, 19, 19, 255, 255, 255, 255, 19, 19,
                19, 19, 9, 10, 11, 12, 13, 14, 15, 16, 19, 19, 19, 19,
            ]
        );
        process.retire(&mut host);
    }
}

#[test]
fn enabling_unsupported_hardware_protection_retires_as_void_and_diagnoses() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = Backend;
        let factory = factory().at_current_snapshot_with_flags(1);
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let mut process = Process::new(factory.clone());
        let context_out = host.base + 64;
        process
            .output(
                &mut host,
                context_out,
                Object::Immediate(device.immediate_context()),
                Interface::DeviceContext3,
            )
            .unwrap();
        let context = memory::pointer(&host, context_out).unwrap();
        let set_frame = frame(&mut host, 512, &[context, 1], None);
        let result = ready(process.invoke_frame(&mut host, &mut renderer, 145, set_frame)).unwrap();
        assert_eq!(result.value, ReturnValue::Void);
        assert_eq!(
            factory.next_diagnostic(),
            Some(dxgi::Diagnostic {
                operation: "SetHardwareProtectionState",
                status: Error::UNSUPPORTED.0,
            })
        );
        let state = host.store(112, &[0xff; 4]);
        ready(process.invoke(&mut host, &mut renderer, context, 146, &[state])).unwrap();
        assert_eq!(memory::read::<4>(&host, state).unwrap(), [0; 4]);
    }
}

#[test]
fn flush1_orders_reused_events_across_queue_types_and_rejects_unknown_types() {
    use crate::graphics::BlitCompletion;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    #[derive(Default)]
    struct Markers(Vec<BlitCompletion>);
    impl Renderer for Markers {
        fn supports_queue_completion(&self) -> bool {
            true
        }
        fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
            let marker = BlitCompletion::default();
            self.0.push(marker.clone());
            Ok(Some(marker))
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut gpu = Markers::default();
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let device = Device::new(factory().enum_adapter(0).unwrap(), &gpu);
        let out = h.base + 64;
        p.output(
            &mut h,
            out,
            Object::Immediate(device.immediate_context()),
            Interface::DeviceContext3,
        )
        .unwrap();
        let context = memory::pointer(&h, out).unwrap();
        let signals = Arc::new(AtomicU32::new(0));
        let tally = signals.clone();
        h.event = Some(Arc::new(move || {
            tally.fetch_add(1, Ordering::SeqCst);
        }));
        for ty in [0, 1, 2, 3, 4, 5] {
            let result = ready(p.invoke(&mut h, &mut gpu, context, 144, &[ty, 75]));
            assert_eq!(
                result,
                if ty == 5 {
                    Err(Error::INVALID_ARGUMENT)
                } else {
                    Ok(0)
                }
            );
        }
        assert_eq!(gpu.0.len(), 5);
        assert_eq!(signals.load(Ordering::SeqCst), 0);
        for (i, marker) in gpu.0.iter().enumerate() {
            marker.complete();
            assert_eq!(signals.load(Ordering::SeqCst), i as u32 + 1);
        }
        gpu.0[0].complete();
        assert_eq!(signals.load(Ordering::SeqCst), 5);
    }
}
