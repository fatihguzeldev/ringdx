use super::*;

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
        call!(device, 14, &[out]).unwrap();
        let dxgi = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(dxgi).unwrap().id, original);
        call!(device, 12, &[0, out]).unwrap();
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
        call!(device, 13, &[bitmap]).unwrap();
        assert_eq!(gpu.0.len(), 4);
        assert_eq!(gpu.0[0].color[0], 0.);
        assert_eq!(gpu.0[2].color[0], 0.25);
        call!(device, 13, &[bitmap]).unwrap();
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
        call!(ctx, 95, &[point, out]).unwrap();
        let ink = memory::pointer(&h, out).unwrap();
        call!(ctx, 96, &[0, out]).unwrap();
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
        call!(ctx, 102, &[ink, brush, style]).unwrap();
        call!(ink, 7, &[1]).unwrap();
        assert_eq!(call!(ink, 10, &[]), Ok(0));
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 1);
        assert_eq!(gpu.0[0].bounds, bounds);
    }
}

#[test]
fn sprite_batch_gathers_strided_columns_and_snapshots_edits_between_draws() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let props = h.base + 192;
        let first = [1f32, 2., 5., 6.];
        let second = [4f32, 0., 9., 5.];
        let rects = h.store(264, first.map(f32::to_le_bytes).as_flattened());
        h.store(292, second.map(f32::to_le_bytes).as_flattened());
        let red = h.store(320, [1f32, 0., 0., 1.].map(f32::to_le_bytes).as_flattened());
        let result = h.store(352, &[0xab; 128]);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 106, &[out]).unwrap();
        let batch = memory::pointer(&h, out).unwrap();
        let add = frame(
            &mut h,
            512,
            &[batch, 2, rects, 0, red, 0, 28, 0, 0, 0],
            None,
        );
        let done = ready(p.invoke_frame(&mut h, &mut gpu, 4, add)).unwrap();
        assert_eq!(done.value, ReturnValue::HResult(0));
        assert_eq!(
            done.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 40 } else { 0 }
        );
        assert_eq!(call!(batch, 7, &[]), Ok(2));
        assert_eq!(
            call!(batch, 4, &[u32::MAX as u64, rects, 0, 0, 0, 0, 0, 0, 0]),
            Err(Error::OUT_OF_MEMORY)
        );
        assert_eq!(
            call!(batch, 4, &[2, rects, 0, 0, 0, u32::MAX as u64, 0, 0, 0]),
            Err(POINTER)
        );
        assert_eq!(call!(batch, 7, &[]), Ok(2));
        let invalid = h.base + 1016;
        assert_eq!(
            call!(batch, 6, &[0, 2, result, 0, 0, invalid]),
            Err(POINTER)
        );
        assert_eq!(memory::read::<32>(&h, result).unwrap(), [0xab; 32]);
        assert_eq!(
            call!(batch, 6, &[0, 2, result, result + 8, 0, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(batch, 6, &[0, 2, result, result + 32, result + 64, 0]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, result + 16).unwrap(),
            second.map(f32::to_le_bytes).as_flattened()
        );
        assert_eq!(
            memory::read::<16>(&h, result + 32).unwrap(),
            crate::direct2d::sprites::FULL_SOURCE
                .map(u32::to_le_bytes)
                .as_flattened()
        );
        assert_eq!(
            memory::read::<16>(&h, result + 80).unwrap(),
            memory::read::<16>(&h, red).unwrap()
        );
        call!(ctx, 57, &[4 | 4u64 << 32, 0, 0, props, out]).unwrap();
        let source = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[target]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 107, &[batch, 0, 2, source, 1, 1]).unwrap();
        let green = h.store(320, [0f32, 1., 0., 1.].map(f32::to_le_bytes).as_flattened());
        call!(batch, 5, &[1, 1, 0, 0, green, 0, 0, 0, 16, 0]).unwrap();
        call!(ctx, 107, &[batch, 1, 1, source, 1, 0]).unwrap();
        call!(batch, 8, &[]).unwrap();
        assert_eq!(call!(batch, 7, &[]), Ok(0));
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 3);
        assert_eq!(gpu.0[0].bounds, first);
        assert_eq!(gpu.0[1].bounds, second);
        assert_eq!(gpu.0[1].color, [1., 0., 0., 1.]);
        assert_eq!(gpu.0[2].color, [0., 1., 0., 1.]);
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 107, &[batch, 0, 0, source, 0, 2]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn gradient_mesh_copies_the_tensor_record_and_validates_ranges_before_output() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let mut patch = [0u32; 52];
        for i in 0..16 {
            patch[i * 2] = (1. + (i % 4) as f32 * 4.).to_bits();
            patch[i * 2 + 1] = (1. + (i / 4) as f32 * 3.).to_bits();
        }
        for color in patch[32..48].chunks_exact_mut(4) {
            color.copy_from_slice(&[0.25f32, 0.5, 1., 0.75].map(f32::to_bits));
        }
        patch[48..].copy_from_slice(&[1, 2, 0, 0]);
        let data = patch.map(u32::to_le_bytes);
        let addr = h.store(224, data.as_flattened());
        let output = h.store(688, &[0xab; 208]);
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 97, &[addr, 1, out]).unwrap();
        let mesh = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(mesh).unwrap().interface(),
            Interface::D2dGradientMesh
        );
        h.store(224 + 192, &3u32.to_le_bytes());
        assert_eq!(
            call!(ctx, 97, &[addr, 1, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(call!(mesh, 4, &[]), Ok(1));
        assert_eq!(
            call!(mesh, 5, &[1, output, 1]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(memory::read::<208>(&h, output).unwrap(), [0xab; 208]);
        let get = frame(&mut h, 512, &[mesh, 0, output, 1], None);
        let done = ready(p.invoke_frame(&mut h, &mut gpu, 5, get)).unwrap();
        assert_eq!(done.value, ReturnValue::HResult(0));
        assert_eq!(
            memory::read::<208>(&h, output).unwrap(),
            data.as_flattened()
        );
        call!(mesh, 3, &[out]).unwrap();
        let owner = memory::pointer(&h, out).unwrap();
        call!(ctx, 3, &[out]).unwrap();
        let factory = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(owner).unwrap().id,
            h.interface(factory).unwrap().id
        );
        call!(ctx, 101, &[mesh, output]).unwrap();
        assert_eq!(
            memory::read::<16>(&h, output).unwrap(),
            [0.5f32, 0.5, 13., 10.].map(f32::to_le_bytes).as_flattened()
        );
        call!(ctx, 74, &[target]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 103, &[mesh]).unwrap();
        call!(mesh, 2, &[]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 6);
        assert_eq!(gpu.0[0].params, [16., 12., -1., 33.]);
    }
}

#[test]
fn coons_export_reads_clockwise_points_before_aliasing_the_four_outputs() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, _, _) = drawable(width);
        let points = [
            [0f32, 0.],
            [1., 0.],
            [2., 0.],
            [3., 0.],
            [3., 1.],
            [3., 2.],
            [3., 3.],
            [2., 3.],
            [1., 3.],
            [0., 3.],
            [0., 2.],
            [0., 1.],
        ];
        let mut words = [0; 16];
        for (i, point) in points.into_iter().enumerate() {
            words[i] = h.store(256 + i * 8, point.map(f32::to_le_bytes).as_flattened());
        }
        words.copy_within(8..12, 12);
        let frame = frame(&mut h, 512, &words, None);
        let done = ready(p.invoke_export(
            &mut h,
            &mut gpu,
            Export::D2D1GetGradientMeshInteriorPointsFromCoonsPatch,
            frame,
        ))
        .unwrap();
        assert_eq!(done.value, ReturnValue::Void);
        assert_eq!(
            done.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 64 } else { 0 }
        );
        assert_eq!(
            memory::read::<32>(&h, words[12]).unwrap(),
            [1f32, 1., 2., 1., 1., 2., 2., 2.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
    }
}

#[test]
fn lookup_table_guest_property_retains_native_identity_and_draws_after_release() {
    use crate::direct2d::effects::Kind;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let ptr = memory::pointer_bytes(&h) as u64;
        let extents = h.store(240, [2u32, 2, 2].map(u32::to_le_bytes).as_flattened());
        let strides = h.store(252, [10u32, 20].map(u32::to_le_bytes).as_flattened());
        let data = h.store(264, &[0x7f; 38]);
        let clsid = h.store(320, &Kind::LookupTable3D.clsid());
        let name = wide(&mut h, 352, "Lut");
        let unknown = h.store(384, &Interface::Unknown.iid());
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        assert_eq!(
            call!(ctx, 99, &[1, extents, data, 37, strides, out]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(ctx, 99, &[1, extents, data, 38, strides, out]).unwrap();
        let table = memory::pointer(&h, out).unwrap();
        let original = h.interface(table).unwrap();
        assert_eq!(original.interface(), Interface::D2dLookupTable3D);
        h.store(264, &[0; 38]);
        call!(table, 0, &[unknown, out + 16]).unwrap();
        let identity = memory::pointer(&h, out + 16).unwrap();
        call!(ctx, 63, &[clsid, out]).unwrap();
        let effect = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(effect, 7, &[name]), Ok(0));
        assert_eq!(call!(effect, 6, &[0]), Ok(10));
        assert_eq!(call!(effect, 12, &[0]), Ok(ptr));
        call!(effect, 11, &[0, 10, out + 8, ptr]).unwrap();
        assert_eq!(memory::pointer(&h, out + 8).unwrap(), 0);
        call!(effect, 8, &[name, 10, out + 16, ptr]).unwrap();
        call!(identity, 2, &[]).unwrap();
        call!(table, 2, &[]).unwrap();
        assert_eq!(
            call!(effect, 9, &[0, 10, out, ptr]),
            Err(Error::INVALID_ARGUMENT)
        );
        call!(effect, 11, &[0, 10, out + 8, ptr]).unwrap();
        let retained = memory::pointer(&h, out + 8).unwrap();
        assert_eq!(h.interface(retained).unwrap(), original);
        call!(retained, 2, &[]).unwrap();
        let props = h.base + 192;
        call!(ctx, 57, &[8 | (8u64 << 32), 0, 0, props, out]).unwrap();
        let source = memory::pointer(&h, out).unwrap();
        call!(effect, 14, &[0, source, 1]).unwrap();
        call!(effect, 18, &[out]).unwrap();
        let image = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[target]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[image, 0, 0, 1, 0]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        assert_eq!(gpu.0.len(), 1);
    }
}

#[test]
fn factory_captures_image_services_once_for_all_device_and_context_views() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for enabled in [false, true] {
            let (mut h, mut p, mut gpu, ctx, _) = drawable_profile(width, enabled, false);
            let out = h.base + 64;
            macro_rules! call {
                ($o:expr,$s:expr,$a:expr) => {
                    ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
                };
            }
            let iid = h.store(128, &Interface::D2dFactory5.iid());
            let create = frame(&mut h, 512, &[0, iid, 0, out], None);
            let result =
                ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateFactory, create))
                    .unwrap();
            assert_eq!(
                result.value,
                ReturnValue::HResult(if enabled { 0 } else { NO_INTERFACE.0 })
            );
            assert_eq!(memory::pointer(&h, out).unwrap() != 0, enabled);
            h.image_services = !enabled;
            call!(ctx, 73, &[out]).unwrap();
            let device = memory::pointer(&h, out).unwrap();
            call!(ctx, 3, &[out]).unwrap();
            let factory = memory::pointer(&h, out).unwrap();
            for (object, base, later) in [
                (
                    factory,
                    Interface::D2dFactory2,
                    [
                        Interface::D2dFactory3,
                        Interface::D2dFactory4,
                        Interface::D2dFactory5,
                    ],
                ),
                (
                    device,
                    Interface::D2dDevice1,
                    [
                        Interface::D2dDevice2,
                        Interface::D2dDevice3,
                        Interface::D2dDevice4,
                    ],
                ),
                (
                    ctx,
                    Interface::D2dDeviceContext1,
                    [
                        Interface::D2dDeviceContext2,
                        Interface::D2dDeviceContext3,
                        Interface::D2dDeviceContext4,
                    ],
                ),
            ] {
                let original = h.interface(object).unwrap();
                assert_eq!(original.interface(), if enabled { later[2] } else { base });
                for revision in std::iter::once(base).chain(later) {
                    let iid = h.store(128, &revision.iid());
                    let query = call!(object, 0, &[iid, out]);
                    let view = memory::pointer(&h, out).unwrap();
                    if enabled || revision == base {
                        query.unwrap();
                        assert_eq!(original.id, h.interface(view).unwrap().id);
                        call!(view, 2, &[]).unwrap();
                    } else {
                        assert_eq!(query, Err(NO_INTERFACE));
                        assert_eq!(view, 0);
                    }
                }
            }
            if enabled {
                call!(device, 14, &[out]).unwrap();
                let dxgi = memory::pointer(&h, out).unwrap();
                for (device_slot, context_slot) in [(28, 12), (29, 15), (30, 16)] {
                    call!(factory, device_slot, &[dxgi, out]).unwrap();
                    let next = memory::pointer(&h, out).unwrap();
                    assert_eq!(
                        h.interface(next).unwrap().interface(),
                        Interface::D2dDevice4
                    );
                    call!(next, context_slot, &[0, out]).unwrap();
                    let target = memory::pointer(&h, out).unwrap();
                    assert_eq!(
                        h.interface(target).unwrap().interface(),
                        Interface::D2dDeviceContext4
                    );
                }
            }
        }
    }
}

#[test]
fn svg_views_require_both_services_and_preserve_factory_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (images, streams) in [(false, false), (false, true), (true, false), (true, true)] {
            let (mut h, mut p, mut gpu, ctx, _) = drawable_profile(width, images, streams);
            let supported = images && streams;
            let out = h.base + 64;
            macro_rules! call {
                ($o:expr,$s:expr,$a:expr) => {
                    ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
                };
            }
            let iid = h.store(128, &Interface::D2dFactory6.iid());
            let create = frame(&mut h, 512, &[0, iid, 0, out], None);
            let result =
                ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateFactory, create))
                    .unwrap();
            assert_eq!(
                result.value,
                ReturnValue::HResult(if supported { 0 } else { NO_INTERFACE.0 })
            );
            let export = memory::pointer(&h, out).unwrap();
            assert_eq!(export != 0, supported);
            call!(ctx, 73, &[out]).unwrap();
            let device = memory::pointer(&h, out).unwrap();
            call!(ctx, 3, &[out]).unwrap();
            let factory = memory::pointer(&h, out).unwrap();
            h.svg_stream = (!streams).then(Vec::new);
            h.image_services = !images;
            for (obj, iid) in [
                (ctx, Interface::D2dDeviceContext7),
                (ctx, Interface::D2dDeviceContext6),
                (ctx, Interface::D2dDeviceContext5),
                (factory, Interface::D2dFactory8),
                (factory, Interface::D2dFactory7),
                (device, Interface::D2dDevice7),
                (device, Interface::D2dDevice6),
                (device, Interface::D2dDevice5),
                (factory, Interface::D2dFactory6),
            ] {
                let query = h.store(128, &iid.iid());
                let result = call!(obj, 0, &[query, out]);
                let view = memory::pointer(&h, out).unwrap();
                if supported {
                    result.unwrap();
                    assert_eq!(h.interface(obj).unwrap().id, h.interface(view).unwrap().id);
                    assert!(h.interface(view).unwrap().interface().derives(iid));
                    call!(view, 2, &[]).unwrap();
                } else {
                    assert_eq!(result, Err(NO_INTERFACE));
                    assert_eq!(view, 0);
                }
            }
            if supported {
                call!(device, 14, &[out]).unwrap();
                let dxgi = memory::pointer(&h, out).unwrap();
                call!(export, 31, &[dxgi, out]).unwrap();
                let device = memory::pointer(&h, out).unwrap();
                assert_eq!(
                    h.interface(device).unwrap().interface(),
                    Interface::D2dDevice7
                );
                call!(device, 19, &[0, out]).unwrap();
                let context = memory::pointer(&h, out).unwrap();
                assert_eq!(
                    h.interface(context).unwrap().interface(),
                    Interface::D2dDeviceContext7
                );
                let viewport = u64::from(16f32.to_bits()) | (u64::from(12f32.to_bits()) << 32);
                let input = if width == PointerWidth::Bits32 {
                    frame(
                        &mut h,
                        512,
                        &[context, 0, viewport & 0xffff_ffff, viewport >> 32, out],
                        None,
                    )
                } else {
                    frame(&mut h, 512, &[context, 0, viewport, out], None)
                };
                let result = ready(p.invoke_frame(&mut h, &mut gpu, 115, input)).unwrap();
                assert_eq!(result.value, ReturnValue::HResult(0));
                assert_eq!(
                    result.x86_stack_argument_bytes,
                    if width == PointerWidth::Bits32 { 20 } else { 0 }
                );
                let doc = memory::pointer(&h, out).unwrap();
                call!(doc, 3, &[out]).unwrap();
                assert_eq!(memory::pointer(&h, out).unwrap(), export);
                call!(doc, 7, &[out]).unwrap();
                let root = memory::pointer(&h, out).unwrap();
                assert_eq!(call!(root, 6, &[]), Ok(3));
            }
        }
    }
}

#[test]
fn optional_printer_streams_closed_pages_and_retires_the_document_once() {
    use crate::direct2d as d2;
    struct Pages(Rc<RefCell<Vec<&'static str>>>);
    impl d2::CommandSink for Pages {
        fn command(&mut self, c: &d2::Command) -> d2::Result<()> {
            if let d2::Command::Clear(_) = c {
                self.0.borrow_mut().push("clear");
            }
            Ok(())
        }
    }
    impl D2dPrintTarget for Pages {
        fn add_page(
            &mut self,
            commands: &d2::CommandList,
            size: [f32; 2],
            ticket: u64,
            tags: &mut [u64; 2],
        ) -> Result<()> {
            assert_eq!(size, [720., 960.]);
            assert_eq!(ticket, 22);
            self.0.borrow_mut().push("page");
            commands.stream(self).map_err(|e| e.error)?;
            *tags = [0x123456789, 0x987654321];
            Ok(())
        }
        fn close(&mut self) -> Result<()> {
            self.0.borrow_mut().push("close");
            Ok(())
        }
    }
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
        assert_eq!(call!(device, 5, &[11, 12, 0, out]), Err(NOT_IMPLEMENTED));
        let events = Rc::new(RefCell::new(Vec::new()));
        h.printer = Some(Box::new(Pages(events.clone())));
        let props = h.store(
            200,
            [1u32, 144f32.to_bits(), 1]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(device, 5, &[11, 12, props, out]).unwrap();
        let control = memory::pointer(&h, out).unwrap();
        call!(ctx, 67, &[out]).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        let size = 720f32.to_bits() as u64 | (960f32.to_bits() as u64) << 32;
        let args = [list, size, 22, out, out + 8];
        assert_eq!(call!(control, 3, &args), Err(d2::Error::WRONG_STATE.into()));
        call!(ctx, 74, &[list]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 47, &[0]).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 49, &[0, 0]).unwrap();
        call!(list, 5, &[]).unwrap();
        assert_eq!(
            call!(control, 3, &[list, 0, 22, out, out + 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert!(call!(control, 3, &[list, size, 22, out, 1]).is_err());
        assert!(events.borrow().is_empty());
        call!(control, 3, &args).unwrap();
        assert_eq!(
            memory::read::<16>(&h, out).unwrap(),
            [0x123456789u64, 0x987654321]
                .map(u64::to_le_bytes)
                .as_flattened()
        );
        call!(control, 3, &[list, size, 22, 0, 0]).unwrap();
        call!(control, 4, &[]).unwrap();
        assert_eq!(call!(control, 4, &[]), Err(Error(0x8899002b)));
        assert_eq!(call!(control, 3, &args), Err(Error(0x8899002b)));
        assert_eq!(
            *events.borrow(),
            ["page", "clear", "page", "clear", "close"]
        );
    }
}

#[test]
fn scalar_exports_observe_float_registers_and_x86_argument_sizes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        for (export, floats) in [
            (Export::D2D1SinCos, &[std::f32::consts::FRAC_PI_2][..]),
            (Export::D2D1Tan, &[-std::f32::consts::FRAC_PI_4][..]),
            (Export::D2D1Vec3Length, &[-3., 4., 12.][..]),
        ] {
            let mut args = floats
                .iter()
                .map(|v| v.to_bits() as u64)
                .collect::<Vec<_>>();
            if matches!(export, Export::D2D1SinCos) {
                args.extend([out, out + 4]);
            }
            let mut call = frame(&mut h, 512, &args, None);
            if let Frame::X64 {
                xmm_low_word,
                integer,
                ..
            } = &mut call
            {
                for (i, a) in floats.iter().enumerate() {
                    xmm_low_word[i] = a.to_bits();
                    integer[i] = 0;
                }
            }
            let completed = ready(p.invoke_export(&mut h, &mut Backend, export, call)).unwrap();
            assert_eq!(
                completed.x86_stack_argument_bytes,
                if width == PointerWidth::Bits32 {
                    args.len() as u32 * 4
                } else {
                    0
                }
            );
            match (export, completed.value) {
                (Export::D2D1SinCos, ReturnValue::Void) => {
                    assert_eq!(f32::from_le_bytes(memory::read(&h, out).unwrap()), 1.);
                    assert!(f32::from_le_bytes(memory::read(&h, out + 4).unwrap()).abs() < 1e-6);
                }
                (Export::D2D1Tan, ReturnValue::Float(v)) => assert!((v + 1.).abs() < 1e-6),
                (Export::D2D1Vec3Length, ReturnValue::Float(v)) => assert_eq!(v, 13.),
                _ => panic!("unexpected scalar result"),
            }
        }
    }
}
