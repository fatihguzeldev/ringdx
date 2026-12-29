use super::*;
use crate::graphics::Image;

#[derive(Default)]
struct Pending {
    images: Vec<Image>,
    clears: Vec<Vec<Rect>>,
    targets: Vec<u64>,
}
impl Renderer for Pending {
    fn draw(&mut self, draw: Draw<'_>) -> std::result::Result<(), RenderError> {
        self.targets.push(draw.target.id());
        self.images
            .extend(draw.stages.iter().filter_map(|s| s.image.cloned()));
        Ok(())
    }
    fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.clears.push(clear.rects.to_vec());
        Ok(())
    }
}

#[test]
fn old_execute_after_texture_swap_uses_the_same_device_and_rejects_stale_handles() {
    let dd = factory();
    let mut owner = device(&dd, Version::V2);
    let mut foreign = device(&dd, Version::V2);
    assert_eq!(
        owner.immediate1().unwrap().identity(),
        owner.immediate2().unwrap().identity()
    );
    let tex = |color: u8| {
        let t = dd
            .create_surface(SurfaceDesc::texture(1, 1, PixelFormat::Argb8888))
            .unwrap()
            .query_interface(directdraw::Version::V1);
        t.texture_image().unwrap().write(|b| b.fill(color));
        t
    };
    let a = tex(12);
    let b = tex(53);
    let weak = b.texture_image().unwrap().downgrade();
    let ha = owner.register_texture(&a).unwrap();
    let hb = owner.register_texture(&b).unwrap();
    let ma = owner
        .register_material(Material {
            diffuse: [1., 0., 0., 1.],
            ..Default::default()
        })
        .unwrap();
    let hf = foreign.register_texture(&a).unwrap();
    let mf = foreign.register_material(Material::default()).unwrap();
    for (d, bad_texture, bad_material) in [(&mut owner, hf, mf), (&mut foreign, ha, ma)] {
        assert_eq!(
            d.set_light_state(1, bad_material),
            Err(Direct3dError::INVALID_PARAMETERS)
        );
        assert_eq!(
            d.set_render_state(1, bad_texture),
            Err(Direct3dError::INVALID_PARAMETERS)
        );
        assert_eq!(d.light_state(1), Ok(0));
        assert_eq!(d.render_state(1), Ok(0));
    }
    owner.set_light_state(1, ma).unwrap();
    owner.set_render_state(1, ha).unwrap();
    assert_eq!(owner.texture(0).unwrap().unwrap().id(), a.id());
    assert_eq!(
        owner.immediate2().unwrap().swap_texture_handles(ha, hf),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    owner
        .immediate2()
        .unwrap()
        .swap_texture_handles(ha, hb)
        .unwrap();
    assert_eq!(owner.texture(0).unwrap().unwrap().id(), b.id());
    assert_eq!(owner.light_state(1), Ok(ma));
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    owner.add_viewport(&vp).unwrap();
    let mut gpu = Pending::default();
    let stream = |material: u32, texture: u32| {
        let mut ops = Vec::new();
        for (op, value) in [(7, material), (8, texture)] {
            ops.extend([op, 8, 1, 0, 1, 0, 0, 0]);
            ops.extend(value.to_le_bytes());
        }
        ops.extend([3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 11, 0, 0, 0]);
        execute_buffer(&ops)
    };
    drop(b);
    owner.begin_scene().unwrap();
    owner
        .immediate1()
        .unwrap()
        .execute(&mut gpu, &mut stream(ma, ha), &vp)
        .unwrap();
    assert_eq!(owner.material().diffuse, [1., 0., 0., 1.]);
    assert_eq!(gpu.images.len(), 1);
    assert_eq!(gpu.images[0].id(), weak.upgrade().unwrap().id());
    owner.set_light_state(1, 0).unwrap();
    owner.set_render_state(1, 0).unwrap();
    owner.release_texture_handle(ha).unwrap();
    owner.release_material(ma).unwrap();
    let new_mat = owner.register_material(Material::default()).unwrap();
    let new_tex = owner.register_texture(&a).unwrap();
    assert_ne!(ha, new_tex);
    assert_ne!(ma, new_mat);
    for (material, texture) in [(ma, new_tex), (new_mat, ha)] {
        assert!(
            owner
                .immediate1()
                .unwrap()
                .execute(&mut gpu, &mut stream(material, texture), &vp)
                .is_err()
        );
        assert_eq!(gpu.targets.len(), 1);
    }
    owner.end_scene().unwrap();
    drop(owner);
    assert_eq!(weak.upgrade().unwrap().read(|b| b.to_vec()), [53; 4]);
    drop(gpu);
    assert!(weak.upgrade().is_none());
}

#[test]
fn device2_rejects_bad_depth_without_replacing_live_target() {
    let dd = factory();
    let mut d = device(&dd, Version::V2);
    let old = d.render_target().backing_image().unwrap().downgrade();
    let candidate = dd
        .create_surface(SurfaceDesc {
            pitch: Some(176),
            ..SurfaceDesc::render_target(40, 48, PixelFormat::Xrgb8888)
        })
        .unwrap();
    let bad = dd
        .create_surface(SurfaceDesc {
            system_memory: true,
            ..SurfaceDesc::depth(40, 48, PixelFormat::Z16)
        })
        .unwrap();
    let new = candidate.backing_image().unwrap().downgrade();
    candidate.attach_depth(&bad).unwrap();
    let mut gpu = Recorder::default();
    d.begin_scene().unwrap();
    d.clear(&mut gpu, &[], Some(0xff123456), None, None)
        .unwrap();
    let old_id = old.upgrade().unwrap().id();
    assert_eq!(
        d.set_render_target(candidate.clone()),
        Err(Direct3dError::legacy(746))
    );
    assert_eq!(gpu.clear_targets, [old_id]);
    assert_eq!(
        d.immediate2()
            .unwrap()
            .render_target()
            .backing_image()
            .unwrap()
            .id(),
        old_id
    );
    drop(candidate);
    assert!(new.upgrade().is_none());
    d.clear(&mut gpu, &[], Some(0xff112233), None, None)
        .unwrap();
    assert_eq!(gpu.clear_targets, [old_id; 2]);
    d.end_scene().unwrap();
    drop(d);
    assert!(old.upgrade().is_none());
}

#[test]
fn device2_begin_indexed_snapshots_input_and_recovers_after_bad_end() {
    let mut d = device(&factory(), Version::V2);
    let mut v = d.immediate2().unwrap();
    let mut gpu = Recorder::default();
    v.begin_scene().unwrap();
    for complete in [false, true] {
        let mut bytes = triangle();
        v.begin_indexed(Primitive::Triangles, VertexType::Transformed, &bytes, 3)
            .unwrap();
        bytes.fill(0xff);
        assert_eq!(
            v.begin(Primitive::Triangles, VertexType::Transformed),
            Err(Direct3dError::IN_BEGIN)
        );
        assert_eq!(v.index(3), Err(Direct3dError::INVALID_VERTEX));
        v.index(0).unwrap();
        v.index(1).unwrap();
        if complete {
            v.index(2).unwrap();
            v.end(&mut gpu).unwrap();
        } else {
            assert!(v.end(&mut gpu).is_err());
            assert_eq!(v.end(&mut gpu), Err(Direct3dError::NOT_IN_BEGIN));
            assert!(gpu.targets.is_empty());
        }
    }
    v.end_scene().unwrap();
    assert_eq!(gpu.targets.len(), 1);
    assert_eq!(gpu.vertices[0][0].color, [1., 0., 0., 1.]);
}

#[test]
fn factory_versions_cancel_callbacks_and_preserve_short_caps_outputs() {
    use PixelFormat::*;
    let dd = factory();
    for (version, view) in [
        (Version::V1, directdraw::Version::V1),
        (Version::V3, directdraw::Version::V4),
        (Version::V7, directdraw::Version::V7),
    ] {
        let dd = dd.query_draw_interface(view.draw_iid()).unwrap();
        let owner = Direct3D::from_directdraw(&dd, version).unwrap();
        let mut classes = Vec::new();
        owner.enumerate_devices(|class, _| {
            classes.push(class);
            false
        });
        assert_eq!(classes, [DeviceClass::Rgb]);
        for class in [DeviceClass::Rgb, DeviceClass::Hal] {
            let target = dd
                .create_surface(SurfaceDesc {
                    system_memory: class == DeviceClass::Rgb,
                    ..SurfaceDesc::render_target(16, 16, Xrgb8888)
                })
                .unwrap();
            let mut d = owner.create_device(class, &target).unwrap();
            assert_eq!(d.render_target().id(), target.id());
            assert_eq!(d.render_target().version(), view);
            let mut short = [0xab; 171];
            short[..4].copy_from_slice(&172u32.to_le_bytes());
            let saved = short;
            assert_eq!(
                d.write_device_caps(&mut short),
                Err(Direct3dError::INVALID_PARAMETERS)
            );
            assert_eq!(short, saved);
            let mut formats = vec![];
            d.enumerate_texture_formats(|format| {
                formats.push(format);
                formats.len() < 2
            });
            assert_eq!(formats, [Index8, Rgb555]);
            formats.clear();
            d.enumerate_texture_formats(|format| {
                formats.push(format);
                true
            });
            let mut expected = vec![Index8, Rgb555, Rgb565, Bgr24, Xrgb8888, Argb8888];
            if version >= Version::V3 {
                expected.extend([V8U8, L6V5U5]);
            }
            assert_eq!(formats, expected);
            for format in formats {
                let tex = dd
                    .create_surface(SurfaceDesc::texture(4, 4, format))
                    .unwrap();
                if version >= Version::V3 {
                    d.set_texture(0, Some(&tex)).unwrap();
                    let alias = d.texture(0).unwrap().unwrap();
                    assert_eq!((alias.id(), alias.version()), (tex.id(), view));
                    let weak = tex.texture_image().unwrap().downgrade();
                    d.set_texture(0, None).unwrap();
                    drop(tex);
                    assert!(weak.upgrade().is_some());
                    drop(alias);
                    assert!(weak.upgrade().is_none());
                } else {
                    let handle = d.register_texture(&tex).unwrap();
                    d.release_texture_handle(handle).unwrap();
                }
            }
            if version >= Version::V3 {
                for cancel in [true, false] {
                    let mut depth = Vec::new();
                    owner
                        .enumerate_depth_formats(class, |format| {
                            depth.push(format);
                            !cancel
                        })
                        .unwrap();
                    assert_eq!(depth, if cancel { vec![Z16] } else { vec![Z16, Z24S8] });
                }
            }
            if version == Version::V7 {
                assert!(matches!(d.immediate1(), Err(Direct3dError::NO_INTERFACE)));
                assert!(matches!(d.immediate2(), Err(Direct3dError::NO_INTERFACE)));
                assert!(matches!(d.immediate3(), Err(Direct3dError::NO_INTERFACE)));
                let legacy = Direct3D::from_directdraw(&dd, Version::V3).unwrap();
                legacy
                    .create_device(class, &target.query_interface(directdraw::Version::V4))
                    .unwrap()
                    .immediate1()
                    .unwrap();
            }
        }
    }
}

#[test]
fn vertex_buffer3_first_lock_follows_fvf_and_rejects_invalid_descriptors() {
    let factory = Direct3D::from_directdraw(&factory(), Version::V3).unwrap();
    for (fvf, stride) in [(2, 12), (0x44, 20), (FVF_TLVERTEX, 32), (0x242, 32)] {
        let desc = VertexBufferDesc {
            size: 16,
            caps: 0,
            fvf,
            vertex_count: 7,
        };
        for bad in [
            VertexBufferDesc { size: 12, ..desc },
            VertexBufferDesc { caps: 0x20, ..desc },
        ] {
            assert!(matches!(
                factory.create_vertex_buffer(bad),
                Err(Direct3dError::INVALID_PARAMETERS)
            ));
        }
        let mut b = factory.create_vertex_buffer(desc).unwrap();
        assert_eq!(b.lock().unwrap().len(), stride * 7);
        b.unlock().unwrap();
    }
}

#[test]
fn validate_device_agrees_with_draw_for_every_advertised_stage_op() {
    let dd = factory();
    let mut d = device(&dd, Version::V3);
    let mut caps = [0u8; 252];
    caps[..4].copy_from_slice(&252u32.to_le_bytes());
    d.write_device_caps(&mut caps).unwrap();
    let mask = u32::from_le_bytes(caps[244..248].try_into().unwrap());
    assert_eq!(mask, 0x00ffffff);
    let make = |format| {
        dd.create_surface(SurfaceDesc::texture(1, 1, format))
            .unwrap()
    };
    let color = make(PixelFormat::Argb8888);
    let bump = make(PixelFormat::V8U8);
    let luminance = make(PixelFormat::L6V5U5);
    let mut gpu = Recorder::default();
    d.begin_scene().unwrap();
    let mut check = |d: &mut Device, expected: bool| {
        let validated = d.validate_device();
        let count = gpu.targets.len();
        let result = d.draw_primitive(
            &mut gpu,
            Primitive::Triangles,
            FVF_TLVERTEX,
            &triangle(),
            3,
            None,
        );
        assert_eq!(validated.is_ok(), expected, "validation {validated:?}");
        assert_eq!(result.is_ok(), expected, "draw {result:?}");
        if expected {
            assert_eq!(validated, Ok(1));
        }
        assert_eq!(gpu.targets.len(), count + usize::from(expected));
    };
    d.set_texture(1, Some(&color)).unwrap();
    for op in 1..=24 {
        let first = match op {
            22 => &bump,
            23 => &luminance,
            _ => &color,
        };
        d.set_texture(0, Some(first)).unwrap();
        d.set_stage_state(0, 1, op).unwrap();
        d.set_stage_state(1, 1, 2).unwrap();
        d.set_stage_state(1, 2, 2).unwrap();
        check(&mut d, true);
        if op == 22 || op == 23 {
            d.set_texture(1, None).unwrap();
            check(&mut d, false);
            d.set_texture(1, Some(&color)).unwrap();
        }
    }
    d.set_texture(0, Some(&color)).unwrap();
    d.set_stage_state(0, 1, 2).unwrap();
    for op in 1..=24 {
        d.set_stage_state(1, 1, op).unwrap();
        check(&mut d, !matches!(op, 22 | 23));
    }
    d.end_scene().unwrap();
}

#[test]
fn multiply_transform_and_strided_output_match_independent_row_vector_coordinates() {
    let mut scale = IDENTITY;
    scale[0][0] = 2.;
    scale[1][1] = 0.5;
    let mut shift = IDENTITY;
    shift[3][0] = 0.25;
    shift[3][1] = -0.5;
    let mut expected = scale;
    expected[3] = [0.5, -0.25, 0., 1.];
    for version in [Version::V2, Version::V7] {
        let mut d = device(&factory(), version);
        d.set_transform(1, scale).unwrap();
        d.multiply_transform(1, shift).unwrap();
        assert_eq!(d.transform(1).unwrap(), expected);
        if version == Version::V2 {
            continue;
        }
        let mut vb = d
            .get_direct3d()
            .create_vertex_buffer(VertexBufferDesc {
                size: 16,
                caps: BufferCaps::SYSTEM_MEMORY,
                fvf: 0x44,
                vertex_count: 4,
            })
            .unwrap();
        vb.lock().unwrap().fill(0x5a);
        vb.unlock().unwrap();
        let input = StridedVertices {
            position: Some(Stream {
                stride: 16,
                bytes: [0., 0., 0.25, 999., -0.5, 0.5, 0.75f32]
                    .map(f32::to_le_bytes)
                    .concat(),
            }),
            diffuse: Some(Stream {
                stride: 8,
                bytes: [0xff123456, 0x11111111, 0xffabcdefu32]
                    .map(u32::to_le_bytes)
                    .concat(),
            }),
            ..Default::default()
        };
        vb.process_strided(&d, 1, 0x42, &input, 2, false).unwrap();
        let mut bytes = vec![0x5a; 20];
        for (x, y, z, argb) in [(24., 20., 0.25, 0xff123456u32), (8., 16., 0.75, 0xffabcdef)] {
            bytes.extend([x, y, z, 1f32].map(f32::to_le_bytes).concat());
            bytes.extend(argb.to_le_bytes());
        }
        bytes.extend([0x5a; 20]);
        assert_eq!(&*vb.lock().unwrap(), bytes);
        vb.unlock().unwrap();
    }
}

#[test]
fn device7_block_owns_texture_until_pending_draw_and_partial_clear_outlive_target_loss() {
    let dd = factory();
    let mut d = device(&dd, Version::V7);
    let texture = dd
        .create_surface(SurfaceDesc::texture(1, 1, PixelFormat::Argb8888))
        .unwrap();
    let image = texture.texture_image().unwrap().downgrade();
    let id = texture.id();
    d.begin_state_block().unwrap();
    d.set_texture(0, Some(&texture)).unwrap();
    let block = d.end_state_block().unwrap();
    drop(texture);
    assert!(d.texture(0).unwrap().is_none());
    d.apply_state_block(block).unwrap();
    let alias = d.texture(0).unwrap().unwrap();
    assert_eq!((alias.id(), alias.version()), (id, directdraw::Version::V7));
    drop(alias);
    let mut gpu = Pending::default();
    d.begin_scene().unwrap();
    d.draw_primitive(
        &mut gpu,
        Primitive::Triangles,
        FVF_TLVERTEX,
        &triangle(),
        3,
        None,
    )
    .unwrap();
    d.set_texture(0, None).unwrap();
    d.delete_state_block(block).unwrap();
    let rect = Rect {
        left: 2,
        top: 3,
        right: 15,
        bottom: 18,
    };
    d.clear(&mut gpu, &[rect], Some(0xff00ff00), None, None)
        .unwrap();
    let target = d.render_target();
    let old = target.backing_image().unwrap().id();
    target.lose();
    assert!(
        d.clear(&mut gpu, &[rect], Some(0xffff0000), None, None)
            .is_err()
    );
    assert!(
        d.draw_primitive(
            &mut gpu,
            Primitive::Triangles,
            FVF_TLVERTEX,
            &triangle(),
            3,
            None
        )
        .is_err()
    );
    assert_eq!(gpu.targets, [old]);
    assert_eq!(gpu.clears, [vec![rect]]);
    assert_eq!(gpu.images.len(), 1);
    assert_eq!(image.upgrade().unwrap().id(), gpu.images[0].id());
    target.restore().unwrap();
    assert_ne!(target.backing_image().unwrap().id(), old);
    d.end_scene().unwrap();
    drop(gpu);
    assert!(image.upgrade().is_none());
}
