use super::*;

// Exercise the concrete handlers before all methods required to advertise
// the next device-context revision are present.
fn drawing(
    h: &mut Guest,
    p: &mut Process,
    gpu: &mut OverlayBackend,
    address: u64,
    slot: u32,
    args: &[u64],
) -> Result<u64> {
    let reference = h.interface(address)?;
    let Object::Canvas(value) = p.object(reference)?.clone() else {
        panic!()
    };
    let revision = if reference.interface().derives(Interface::D2dDevice) {
        Interface::D2dDevice2
    } else {
        Interface::D2dDeviceContext2
    };
    let args = memory::Arguments::new(args);
    args.count(revision.signature(slot).unwrap().args as usize - 1)?;
    p.drawing_call(h, gpu, &value, slot, args)
}

#[test]
fn device2_flushes_only_bitmap_users_and_keeps_draw_errors_and_dxgi_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 73, &[out]).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        let original = h
            .interfaces
            .values()
            .find(|r| r.interface().derives(Interface::DxgiDevice))
            .unwrap()
            .id;
        drawing(&mut h, &mut p, &mut gpu, device, 14, &[out]).unwrap();
        let dxgi = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(dxgi).unwrap().id, original);
        drawing(&mut h, &mut p, &mut gpu, device, 12, &[0, out]).unwrap();
        let second = memory::pointer(&h, out).unwrap();
        call!(device, 4, &[0, out]).unwrap();
        let third = memory::pointer(&h, out).unwrap();
        let props = h.base + 192;
        for (i, c) in [ctx, second, third].into_iter().enumerate() {
            call!(c, 57, &[16 | 12u64 << 32, 0, 0, props, out]).unwrap();
            let target = memory::pointer(&h, out).unwrap();
            call!(c, 74, &[target]).unwrap();
            call!(c, 48, &[]).unwrap();
            let color = h.store(
                256,
                [i as f32 * 0.25, 0., 0., 1.]
                    .map(f32::to_le_bytes)
                    .as_flattened(),
            );
            call!(c, 47, &[color]).unwrap();
            if c != third {
                call!(c, 26, &[bitmap, 0, 1f32.to_bits().into(), 0, 0]).unwrap();
            }
        }
        call!(second, 38, &[1024, 2048]).unwrap();
        call!(second, 46, &[]).unwrap();
        assert!(gpu.0.is_empty());
        drawing(&mut h, &mut p, &mut gpu, device, 13, &[bitmap]).unwrap();
        assert_eq!(gpu.0.len(), 4);
        assert_eq!(gpu.0[0].color[0], 0.);
        assert_eq!(gpu.0[2].color[0], 0.25);
        drawing(&mut h, &mut p, &mut gpu, device, 13, &[bitmap]).unwrap();
        assert_eq!(gpu.0.len(), 4);
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(
            call!(second, 49, &[out, out + 8]),
            Err(crate::direct2d::Error::PUSH_POP_UNBALANCED.into())
        );
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [1024u64, 2048].map(u64::to_le_bytes).as_flattened()
        );
        call!(third, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 5);
        assert_eq!(gpu.0[4].color[0], 0.5);
    }
}

#[test]
fn ink_ranges_preserve_geometry_on_failure_and_stream_the_drawn_contours() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        let start = [4f32, 4., 1.].map(f32::to_le_bytes);
        let point = h.store(256, start.as_flattened());
        let curve = [6f32, 4., 1., 8., 4., 1., 10., 4., 1.].map(f32::to_le_bytes);
        let segment = h.store(288, curve.as_flattened());
        let result = h.store(368, &[0xab; 40]);
        let color = h.store(424, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        let xform = h.store(
            456,
            [2f32, 0., 0., 1., 10., 0.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        drawing(&mut h, &mut p, &mut gpu, ctx, 95, &[point, out]).unwrap();
        let ink = memory::pointer(&h, out).unwrap();
        drawing(&mut h, &mut p, &mut gpu, ctx, 96, &[0, out]).unwrap();
        let style = memory::pointer(&h, out).unwrap();
        let get = frame(&mut h, 512, &[ink, result], None);
        let done = ready(p.invoke_frame(&mut h, &mut gpu, 5, get)).unwrap();
        assert_eq!(done.value, ReturnValue::Pointer(result));
        assert_eq!(
            memory::read::<12>(&h, result).unwrap(),
            start.as_flattened()
        );
        call!(ink, 6, &[segment, 1]).unwrap();
        assert_eq!(call!(ink, 10, &[]), Ok(1));
        assert_eq!(
            call!(ink, 8, &[1, segment, 1]),
            Err(Error::INVALID_ARGUMENT)
        );
        h.store(320, &(-1f32).to_le_bytes());
        assert_eq!(call!(ink, 9, &[segment]), Err(Error::INVALID_ARGUMENT));
        call!(ink, 11, &[0, result, 1]).unwrap();
        assert_eq!(
            memory::read::<36>(&h, result).unwrap(),
            curve.as_flattened()
        );
        assert_eq!(memory::read::<4>(&h, result + 36).unwrap(), [0xab; 4]);
        call!(style, 4, &[xform]).unwrap();
        call!(style, 6, &[1]).unwrap();
        assert_eq!(call!(style, 7, &[]), Ok(1));
        call!(ink, 13, &[style, 0, result]).unwrap();
        let bounds = [2f32, 3., 12., 5.];
        assert_eq!(
            memory::read::<16>(&h, result).unwrap(),
            bounds.map(f32::to_le_bytes).as_flattened()
        );
        call!(ink, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        call!(factory, 10, &[out]).unwrap();
        let path = memory::pointer(&h, out).unwrap();
        call!(path, 17, &[out]).unwrap();
        let sink = memory::pointer(&h, out).unwrap();
        let frame = frame(
            &mut h,
            512,
            &[ink, style, 0, u64::from(0.25f32.to_bits()), sink],
            Some(3),
        );
        let done = ready(p.invoke_frame(&mut h, &mut gpu, 12, frame)).unwrap();
        assert_eq!(done.value, ReturnValue::HResult(0));
        call!(sink, 9, &[]).unwrap();
        call!(path, 4, &[0, result]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, result).unwrap(),
            bounds.map(f32::to_le_bytes).as_flattened()
        );
        call!(ctx, 8, &[color, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        drawing(&mut h, &mut p, &mut gpu, ctx, 102, &[ink, brush, style]).unwrap();
        call!(ink, 7, &[1]).unwrap();
        assert_eq!(call!(ink, 10, &[]), Ok(0));
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        assert_eq!(gpu.0[0].bounds, bounds);
    }
}
