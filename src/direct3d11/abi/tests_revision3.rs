use super::*;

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
        ready(process.invoke(&mut host, &mut backend, context, 15, &[texture, 0])).unwrap();
        assert_eq!(
            memory::read::<36>(&host, output).unwrap(),
            [
                19, 19, 19, 19, 1, 2, 3, 4, 5, 6, 7, 8, 19, 19, 19, 19, 255, 255, 255, 255, 19, 19,
                19, 19, 9, 10, 11, 12, 13, 14, 15, 16, 19, 19, 19, 19,
            ]
        );
    }
}
