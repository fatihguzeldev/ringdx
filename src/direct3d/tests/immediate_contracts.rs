use super::*;

fn descriptor(coords: [u32; 4], projection: [f32; 4], z: [f32; 2]) -> Vec<u8> {
    [44].into_iter()
        .chain(coords)
        .chain(projection.map(f32::to_bits))
        .chain(z.map(f32::to_bits))
        .flat_map(u32::to_le_bytes)
        .collect()
}

#[test]
fn viewport_getters_share_identity_convert_layout_and_validate_before_mutating() {
    let d = device(&factory(), Version::V3);
    let obj = d.get_direct3d().create_viewport().unwrap();
    let scale = descriptor([2, 3, 16, 20], [8., 10., 1., 1.], [0.2, 0.8]);
    let mut clip = descriptor([2, 3, 16, 20], [-1., 1., 2., 2.], [0., 1.]);
    assert_eq!(
        obj.write_descriptor(Version::V2, &mut clip),
        Err(Direct3dError::VIEWPORT_DATA_NOT_SET)
    );
    assert_eq!(
        d.set_viewport_descriptor(&obj, Version::V1, &scale),
        Err(Direct3dError::VIEWPORT_HAS_NO_DEVICE)
    );
    let mut d = d;
    d.add_viewport(&obj).unwrap();
    d.set_viewport_descriptor(&obj, Version::V1, &scale)
        .unwrap();
    let mut output = vec![0xcc; 51];
    output[..4].copy_from_slice(&44u32.to_le_bytes());
    obj.write_descriptor(Version::V2, &mut output).unwrap();
    assert_eq!(&output[..44], clip);
    assert_eq!(&output[44..], &[0xcc; 7]);
    clip = descriptor([2, 3, 16, 20], [-0.5, 3., 4., 2.], [0.2, 0.8]);
    d.set_viewport_descriptor(&obj, Version::V2, &clip).unwrap();
    let expected = descriptor([2, 3, 16, 20], [4., 10., 3.5, 3.], [0., 1.]);
    obj.write_descriptor(Version::V1, &mut output).unwrap();
    assert_eq!(output[..44], expected);
    let wrong = descriptor([20, 21, 16, 20], [1., 1., 1., 1.], [0., 1.]);
    assert_eq!(
        d.set_viewport_descriptor(&obj, Version::V2, &wrong),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    obj.write_descriptor(Version::V3, &mut output).unwrap();
    assert_eq!(&output[..44], clip);
    let zero = descriptor([0, 0, 10, 20], [0.; 4], [0., 1.]);
    d.set_viewport_descriptor(&obj, Version::V1, &zero).unwrap();
    obj.write_descriptor(Version::V1, &mut output).unwrap();
    assert_eq!(
        output[..44],
        descriptor(
            [0, 0, 10, 20],
            [f32::INFINITY, f32::INFINITY, 0., 0.],
            [0., 1.]
        )
    );
}

#[test]
fn viewport_enumeration_ownership_and_empty_clears() {
    let mut d = device(&factory(), Version::V3);
    let a = ViewportObject::new(Viewport::full(8, 8)).unwrap();
    let b = ViewportObject::new(Viewport::full(16, 16)).unwrap();
    d.add_viewport(&a).unwrap();
    d.add_viewport(&b).unwrap();
    assert!(matches!(
        d.get_current_viewport(),
        Err(Direct3dError::NO_CURRENT_VIEWPORT)
    ));
    assert_eq!(d.next_viewport(Some(&a), 2).unwrap().unwrap().id(), b.id());
    assert_eq!(d.next_viewport(Some(&b), 1).unwrap().unwrap().id(), a.id());
    assert!(d.next_viewport(Some(&a), 1).unwrap().is_none());
    d.set_current_viewport(&a).unwrap();
    assert_eq!(d.get_current_viewport().unwrap().id(), a.id());
    let first = a.attach_light(Light::default()).unwrap();
    let last = a.attach_light(Light::default()).unwrap();
    assert_eq!(a.next_light(None, 2).unwrap().0, first);
    assert_eq!(a.next_light(Some(first), 1).unwrap().0, last);
    assert!(a.next_light(Some(last), 1).is_err());
    let mut gpu = Recorder::default();
    d.clear_viewport(&mut gpu, &a, &[], true, false).unwrap();
    d.clear_viewport2(&mut gpu, &a, &[], Some(0xffff_ffff), None, None)
        .unwrap();
    assert!(gpu.clear_targets.is_empty());
    d.clear(&mut gpu, &[], Some(0xffff_ffff), None, None)
        .unwrap();
    assert_eq!(gpu.clear_targets.len(), 1);
}

#[test]
fn typed_immediate_views_share_the_same_triangle_and_project_their_factory() {
    let mut d = device(&factory(), Version::V3);
    let mut gpu = Recorder::default();
    let bytes = triangle();
    d.begin_scene().unwrap();
    {
        let mut v = d.immediate2().unwrap();
        assert_eq!(v.get_direct3d().version(), Version::V2);
        v.begin(Primitive::Triangles, VertexType::Transformed)
            .unwrap();
        for p in bytes.chunks_exact(32) {
            v.vertex(p).unwrap();
        }
        v.end(&mut gpu).unwrap();
    }
    {
        let mut v = d.immediate3().unwrap();
        assert_eq!(v.get_direct3d().version(), Version::V3);
        v.begin_indexed(Primitive::Triangles, FVF_TLVERTEX, &bytes, 3)
            .unwrap();
        for i in [0, 1, 2] {
            v.index(i).unwrap();
        }
        v.end(&mut gpu).unwrap();
    }
    d.end_scene().unwrap();
    assert_eq!(gpu.vertices.len(), 2);
    assert_eq!(gpu.vertices[0], gpu.vertices[1]);
}

#[test]
fn predefined_state_blocks_restore_overlapping_and_disjoint_state() {
    let mut d = device(&factory(), Version::V7);
    let pixel = d.create_state_block(BlockKind::Pixel).unwrap();
    let vertex = d.create_state_block(BlockKind::Vertex).unwrap();
    for block in [pixel, vertex] {
        d.set_render_state(9, 1).unwrap(); // SHADEMODE belongs to both.
        d.set_render_state(137, 0).unwrap(); // LIGHTING belongs to vertex.
        d.set_render_state(27, 1).unwrap(); // ALPHABLENDENABLE belongs to pixel.
        d.set_render_state(36, 4f32.to_bits()).unwrap(); // FOGSTART belongs to both.
        d.set_stage_state(0, 11, 1).unwrap();
        d.set_stage_state(0, 24, 2).unwrap();
        d.apply_state_block(block).unwrap();
        assert_eq!(d.render_state(9).unwrap(), 2);
        assert_eq!(d.render_state(36).unwrap(), 0);
        assert_eq!(d.stage_state(0, 11).unwrap(), 0);
        assert_eq!(d.stage_state(0, 24).unwrap(), 0);
        assert_eq!(d.render_state(137).unwrap(), u32::from(block == vertex));
        assert_eq!(d.render_state(27).unwrap(), u32::from(block == vertex));
    }
}

#[test]
fn disabled_clipping_bypasses_a_user_plane_without_rewriting_the_clip_status() {
    let mut d = device(&factory(), Version::V7);
    d.begin_scene().unwrap();
    d.set_clip_plane(0, [1., 0., 0., -0.25]).unwrap();
    d.set_render_state(152, 1).unwrap();
    d.set_render_state(137, 0).unwrap();
    let vertex = [0.0f32, 0., 0.5].map(f32::to_le_bytes).concat();
    let mut gpu = Recorder::default();
    let status = ClipStatus {
        flags: 1,
        ..Default::default()
    };
    assert_eq!(
        d.set_clip_status(ClipStatus { flags: 6, ..status }),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    d.set_clip_status(status).unwrap();
    d.draw_primitive(&mut gpu, Primitive::Points, 2, &vertex, 1, None)
        .unwrap();
    assert!(gpu.vertices.is_empty());
    assert_eq!(d.clip_status().status, (1 << 6) | (1 << 18));
    d.set_render_state(136, 0).unwrap();
    d.set_clip_status(status).unwrap();
    d.draw_primitive(&mut gpu, Primitive::Points, 2, &vertex, 1, None)
        .unwrap();
    assert_eq!(gpu.vertices.len(), 1);
    assert_eq!(d.clip_status(), status);
}

#[test]
fn clipping_toggles_invalidate_strided_and_static_geometry_crossing_the_viewport() {
    let mut d = device(&factory(), Version::V7);
    d.set_viewport(Viewport::full(16, 16)).unwrap();
    let mut bytes = triangle();
    bytes[..4].copy_from_slice(&24f32.to_le_bytes());
    let streams = StridedVertices {
        position: Some(Stream {
            stride: 16,
            bytes: bytes
                .chunks_exact(32)
                .flat_map(|b| b[..16].iter().copied())
                .collect(),
        }),
        diffuse: Some(Stream {
            stride: 4,
            bytes: bytes
                .chunks_exact(32)
                .flat_map(|b| b[16..20].iter().copied())
                .collect(),
        }),
        ..Default::default()
    };
    let mut vb = VertexBuffer::new(VertexBufferDesc {
        size: 16,
        caps: 0,
        fvf: FVF_TLVERTEX,
        vertex_count: 3,
    })
    .unwrap();
    vb.lock().unwrap().copy_from_slice(&bytes);
    vb.unlock().unwrap();
    vb.optimize().unwrap();
    let mut r = Recorder::default();
    for clipping in [false, true, false] {
        d.begin_scene().unwrap();
        d.set_render_state(136, u32::from(clipping)).unwrap();
        let start = r.vertices.len();
        d.draw_strided(&mut r, Primitive::Points, 0x44, &streams, 3, Some(&[0]))
            .unwrap();
        d.draw_vertex_buffer(&mut r, Primitive::Points, &vb, 0, 1, None)
            .unwrap();
        assert_eq!(r.vertices.len() - start, if clipping { 0 } else { 2 });
        d.end_scene().unwrap();
    }
}

#[test]
fn extents_require_the_render_state_and_use_referenced_visible_vertices() {
    let mut d = device(&factory(), Version::V7);
    let mut r = Recorder::default();
    d.begin_scene().unwrap();
    let seed = ClipStatus {
        flags: 2,
        status: 0,
        extent: [100., -100., 100., -100., 41., 42.],
    };
    d.set_clip_status(seed).unwrap();
    let bytes = triangle();
    d.draw_primitive(
        &mut r,
        Primitive::Points,
        FVF_TLVERTEX,
        &bytes,
        3,
        Some(&[1]),
    )
    .unwrap();
    assert_eq!(d.clip_status(), seed);
    d.set_render_state(138, 1).unwrap();
    d.draw_primitive(
        &mut r,
        Primitive::Points,
        FVF_TLVERTEX,
        &bytes,
        3,
        Some(&[1]),
    )
    .unwrap();
    assert_eq!(d.clip_status().extent, [17., 17., 3., 3., 41., 42.]);
    d.draw_primitive(
        &mut r,
        Primitive::Points,
        FVF_TLVERTEX,
        &bytes,
        3,
        Some(&[0]),
    )
    .unwrap();
    assert_eq!(d.clip_status().extent, [2., 17., 2., 3., 41., 42.]);
}

#[test]
fn process_vertices_work_is_bounded_and_retired_span_has_no_cost() {
    let mut d = device(&factory(), Version::V1);
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    d.begin_scene().unwrap();
    // A valid table reused by many records fits the byte limit. A process
    // instruction must still fit the existing aggregate preparation budget.
    let count = u16::MAX as u32;
    let offset = count * 32;
    let mut execute = |opcode: u8, stride: u8, record: &[u8]| {
        let mut stream = vec![opcode, stride, 17, 0];
        for _ in 0..17 {
            stream.extend(record);
        }
        stream.extend([11, 0, 0, 0]);
        let mut b = d
            .create_execute_buffer(offset as usize + stream.len())
            .unwrap();
        b.lock().unwrap()[offset as usize..].copy_from_slice(&stream);
        b.unlock().unwrap();
        b.set_data(ExecuteData {
            vertex_count: count,
            instruction_offset: offset,
            instruction_length: stream.len() as u32,
            ..Default::default()
        })
        .unwrap();
        d.execute(&mut Recorder::default(), &mut b, &vp)
    };
    let process = [2u32, 0, count, 0].map(u32::to_le_bytes).concat();
    assert_eq!(execute(9, 16, &process), Err(Direct3dError::OUT_OF_MEMORY));
    assert_eq!(execute(13, 4, &[255, 255, 0, 0]), Ok(()));
}

#[test]
fn bump_formats_require_two_stages_and_the_luminance_operation_requires_luminance() {
    let dd = factory();
    let mut old = device(&dd, Version::V2);
    let mut d = device(&dd, Version::V3);
    let source = dd
        .create_surface(SurfaceDesc::texture(1, 1, PixelFormat::V8U8))
        .unwrap();
    let env = dd
        .create_surface(SurfaceDesc::texture(1, 1, PixelFormat::Argb8888))
        .unwrap();
    assert!(
        !Version::V2
            .capabilities()
            .textures
            .contains(&PixelFormat::V8U8)
    );
    assert!(
        Version::V3
            .capabilities()
            .textures
            .contains(&PixelFormat::L6V5U5)
    );
    assert!(old.register_texture(&source).is_err());
    assert!(
        dd.create_surface(SurfaceDesc::render_target(1, 1, PixelFormat::V8U8))
            .is_err()
    );
    d.set_texture(0, Some(&source)).unwrap();
    d.set_stage_state(0, 1, 22).unwrap();
    assert_eq!(d.validate_device(), Err(Direct3dError::UNSUPPORTED));
    d.set_texture(1, Some(&env)).unwrap();
    d.set_stage_state(1, 1, 2).unwrap();
    assert_eq!(d.validate_device(), Ok(1));
    d.set_stage_state(0, 1, 23).unwrap();
    assert_eq!(d.validate_device(), Err(Direct3dError::UNSUPPORTED));
    assert_eq!(
        PixelFormat::V8U8.bump_bgra(&[0x80, 0x7f]),
        Some([255, 254, 0, 255])
    );
    assert_eq!(
        PixelFormat::L6V5U5.bump_bgra(&(21u16 << 10 | 15 << 5 | 16).to_le_bytes()),
        Some([84, 240, 0, 255])
    );
}

#[test]
fn clipped_execute_uses_the_homogeneous_table_only_for_marked_tl_vertices() {
    let mut d = device(&factory(), Version::V1);
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    let mut bytes = triangle();
    let homogeneous = bytes.len();
    // The first record is clipped at x/w = -1.5. The other screen-space
    // entries are authoritative despite unusable homogeneous coordinates.
    for (flags, x) in [(1u32, -3f32), (0, f32::NAN), (0, f32::NAN)] {
        for n in [flags, x.to_bits(), 0f32.to_bits(), 1f32.to_bits()] {
            bytes.extend(n.to_le_bytes());
        }
    }
    bytes[12..16].copy_from_slice(&0.5f32.to_le_bytes());
    let offset = bytes.len();
    bytes.extend([9, 16, 1, 0]);
    bytes.extend([2u32, 0, 3, 0].map(u32::to_le_bytes).concat());
    bytes.extend([3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 11, 0, 0, 0]);
    let mut b = d.create_execute_buffer(bytes.len()).unwrap();
    b.lock().unwrap().copy_from_slice(&bytes);
    b.unlock().unwrap();
    b.set_data(ExecuteData {
        vertex_count: 3,
        homogeneous_vertex_offset: homogeneous as u32,
        instruction_offset: offset as u32,
        instruction_length: (bytes.len() - offset) as u32,
        ..Default::default()
    })
    .unwrap();
    let mut r = Recorder::default();
    let mut v1 = d.immediate1().unwrap();
    v1.begin_scene().unwrap();
    assert_eq!(
        v1.execute_with_flags(&mut r, &mut b, &vp, 3),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    v1.execute_with_flags(&mut r, &mut b, &vp, 1).unwrap();
    v1.execute_with_flags(&mut r, &mut b, &vp, 2).unwrap();
    v1.end_scene().unwrap();
    assert_eq!(r.vertices[0].len(), 6);
    let left = r.vertices[0]
        .iter()
        .map(|v| v.clip_position[0] / v.clip_position[3])
        .fold(f32::INFINITY, f32::min);
    assert!((left - (-1. + 1. / 32.)).abs() < 1e-5);
    assert_eq!(r.vertices[1].len(), 3);
    assert_eq!(r.vertices[1][0].clip_position, [-1.6875, 1.6875, 1., 2.]);
}

#[test]
fn d3d7_value_descriptors_roundtrip_and_reject_partial_writes() {
    let mut d = device(&factory(), Version::V7);
    let mut v = d.immediate7().unwrap();
    let viewport = [1, 2, 15, 16, 0.25f32.to_bits(), 0.75f32.to_bits()]
        .map(u32::to_le_bytes)
        .concat();
    let material = (0..17)
        .flat_map(|i| (i as f32 * 0.05).to_le_bytes())
        .collect::<Vec<_>>();
    let mut lamp = [(0f32).to_bits(); 26];
    lamp[0] = 2;
    lamp[1] = 1f32.to_bits();
    lamp[18] = 1f32.to_bits();
    lamp[19] = 10f32.to_bits();
    lamp[20] = 1f32.to_bits();
    lamp[22] = 0.125f32.to_bits();
    lamp[24] = 0.5f32.to_bits();
    lamp[25] = 1f32.to_bits();
    let mut legacy = lamp;
    legacy[0] = 4;
    assert_eq!(
        v.set_light_native(4, &legacy.map(u32::to_le_bytes).concat()),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    let lamp = lamp.map(u32::to_le_bytes).concat();
    v.set_viewport_native(&viewport).unwrap();
    v.set_material_native(&material).unwrap();
    v.set_light_native(4, &lamp).unwrap();
    let mut out = [0xddu8; 108];
    assert!(v.get_light_native(4, &mut out[..103]).is_err());
    assert!(v.set_light_native(4, &lamp[..103]).is_err());
    assert!(v.get_light_native(5, &mut out).is_err());
    assert_eq!(out, [0xdd; 108]);
    v.get_light_native(4, &mut out).unwrap();
    assert_eq!(&out[..104], lamp);
    assert_eq!(&out[104..], &[0xdd; 4]);
    v.get_material_native(&mut out).unwrap();
    assert_eq!(&out[..68], material);
    v.get_viewport_native(&mut out).unwrap();
    assert_eq!(&out[..24], viewport);
}
