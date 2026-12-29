mod immediate_contracts;
mod info;
mod legacy_views;
mod texture_load;
use super::*;
use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc};
use crate::graphics::{Clear, Draw, DrawVertex, PreparedDraw, PreparedGeometryId};
#[derive(Default)]
struct Recorder {
    prepared: Vec<PreparedGeometryId>,
    reject_prepared: bool,
    targets: Vec<u64>,
    vertices: Vec<Vec<DrawVertex>>,
    clear_targets: Vec<u64>,
    static_draws: Vec<(std::rc::Weak<[DrawVertex]>, u32)>,
}
impl Renderer for Recorder {
    fn draw_prepared(
        &mut self,
        prepared: PreparedDraw<'_>,
    ) -> std::result::Result<(), RenderError> {
        let (draw, id) = prepared.into_parts();
        self.prepared.push(id);
        if std::mem::take(&mut self.reject_prepared) {
            return Err(RenderError::WouldBlock);
        }
        self.draw(draw)
    }

    fn draw(&mut self, draw: Draw<'_>) -> std::result::Result<(), RenderError> {
        self.targets.push(draw.target.id());
        self.vertices.push(if draw.indices.is_empty() {
            draw.vertices.to_vec()
        } else {
            draw.indices
                .iter()
                .map(|&i| draw.vertices[i as usize])
                .collect()
        });
        Ok(())
    }
    fn draw_static(
        &mut self,
        draw: Draw<'_>,
        storage: &Rc<[DrawVertex]>,
        first: u32,
    ) -> std::result::Result<(), RenderError> {
        assert!(std::ptr::eq(
            draw.vertices,
            &storage[first as usize..first as usize + draw.vertices.len()]
        ));
        self.static_draws.push((Rc::downgrade(storage), first));
        self.draw(draw)?;
        Ok(())
    }
    fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.clear_targets.push(clear.target.id());
        Ok(())
    }
}
fn factory() -> DirectDraw {
    let dd = DirectDraw::new(directdraw::Version::V7);
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
        .unwrap();
    dd
}
fn device(dd: &DirectDraw, version: Version) -> Device {
    Device::new(
        version,
        dd.create_surface(SurfaceDesc::render_target(32, 32, PixelFormat::Xrgb8888))
            .unwrap(),
    )
    .unwrap()
}
fn triangle() -> Vec<u8> {
    let mut bytes = Vec::new();
    for (x, y, c) in [
        (2., 2., 0xffff0000u32),
        (17., 3., 0xff00ff00),
        (3., 18., 0xff0000ff),
    ] {
        for f in [x, y, 0.5f32, 1.] {
            bytes.extend(f.to_le_bytes());
        }
        bytes.extend(c.to_le_bytes());
        bytes.extend([0; 12]);
    }
    bytes
}
#[test]
fn legacy_views_and_vertex_buffers_resolve_the_flipped_surface_at_submission() {
    let dd = factory();
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(32, 32, PixelFormat::Xrgb8888, 1))
        .unwrap();
    let back = front.back_buffer(0).unwrap();
    let before = back.render_image().unwrap();
    let mut d = Device::new(Version::V3, back.clone()).unwrap();
    assert!(d.immediate7().is_err());
    let mut gpu = Recorder::default();
    let bytes = triangle();
    assert_eq!(
        d.immediate2().unwrap().render_target().version(),
        directdraw::Version::V1
    );
    assert_eq!(
        d.immediate3().unwrap().render_target().version(),
        directdraw::Version::V4
    );
    d.begin_scene().unwrap();
    d.begin_indexed(Primitive::Triangles, VertexType::Transformed, &bytes, 3)
        .unwrap();
    for i in [0, 1, 2] {
        d.index(i).unwrap();
    }
    d.end(&mut gpu).unwrap();
    d.clear(&mut gpu, &[], Some(0xffabcdef), None, None)
        .unwrap();
    front.flip(None).unwrap();
    let next = back.render_image().unwrap();
    let mut vb = VertexBuffer::new(VertexBufferDesc {
        size: 16,
        caps: 0,
        fvf: FVF_TLVERTEX,
        vertex_count: 3,
    })
    .unwrap();
    vb.lock().unwrap().copy_from_slice(&bytes);
    assert_eq!(
        d.draw_vertex_buffer(&mut gpu, Primitive::Triangles, &vb, 0, 3, None),
        Err(Direct3dError::BUFFER_LOCKED)
    );
    vb.unlock().unwrap();
    vb.optimize().unwrap();
    d.immediate3()
        .unwrap()
        .draw_indexed_buffer(&mut gpu, Primitive::Triangles, &vb, &[0, 1, 2])
        .unwrap();
    d.clear(&mut gpu, &[], Some(0xffabcdef), None, None)
        .unwrap();
    d.end_scene().unwrap();
    assert_eq!(d.render_target().id(), back.id());
    let mut d7 = Device::new(Version::V7, back).unwrap();
    assert!(d7.immediate3().is_err());
    assert!(d7.immediate7().is_ok());
    assert_ne!(before.id(), next.id());
    assert_eq!(gpu.targets, [before.id(), next.id()]);
    assert_eq!(gpu.clear_targets, gpu.targets);
    assert_eq!(gpu.vertices[0], gpu.vertices[1]);
    assert_eq!(gpu.vertices[0][0].color, [1., 0., 0., 1.]);
    assert_eq!(
        gpu.vertices[0][0].clip_position,
        [-0.84375, 0.84375, 0.5, 1.]
    );
}
fn execute_buffer(stream: &[u8]) -> ExecuteBuffer {
    let mut bytes = triangle();
    let offset = bytes.len();
    bytes.extend_from_slice(stream);
    let mut b = ExecuteBuffer::new(bytes.len()).unwrap();
    b.lock().unwrap().copy_from_slice(&bytes);
    b.unlock().unwrap();
    b.set_data(ExecuteData {
        vertex_count: 3,
        instruction_offset: offset as u32,
        instruction_length: stream.len() as u32,
        ..Default::default()
    })
    .unwrap();
    b
}
#[test]
fn execute_validates_live_handles_before_submission_and_picks_without_drawing() {
    let dd = factory();
    let mut d = device(&dd, Version::V1);
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    d.begin_scene().unwrap();
    let mut r = Recorder::default();
    let triangle = [3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0];
    let mut ops = triangle.to_vec();
    ops.extend([11, 0, 0, 0]);
    let mut buf = execute_buffer(&ops);
    buf.optimize().unwrap();
    let hits = d
        .pick(
            &buf,
            &vp,
            Rect {
                left: 6,
                top: 6,
                right: 7,
                bottom: 7,
            },
        )
        .unwrap();
    assert_eq!(
        hits,
        [PickRecord {
            opcode: 3,
            instruction_offset: 4,
            depth: 0.5
        }]
    );
    assert_eq!(d.pick_record_count(), 1);
    let mut out = hits.clone();
    assert_eq!(d.get_pick_records(&mut out).unwrap(), 1);
    d.execute(&mut r, &mut buf, &vp).unwrap();
    assert_eq!(r.targets.len(), 1);
    let removed = d.register_matrix(IDENTITY).unwrap();
    d.delete_matrix(removed).unwrap();
    let mut bad = triangle.to_vec();
    bad.extend([4, 8, 1, 0]);
    bad.extend(removed.to_le_bytes());
    bad.extend(removed.to_le_bytes());
    bad.extend([11, 0, 0, 0]);
    let mut invalid = execute_buffer(&bad);
    assert_eq!(
        d.execute(&mut r, &mut invalid, &vp),
        Err(Direct3dError::INVALID_MATRIX)
    );
    assert_eq!(r.targets.len(), 1);
    buf.lock().unwrap()[96] = 255;
    buf.unlock().unwrap();
    assert_eq!(buf.validate().unwrap_err().offset, 0);
}
#[test]
fn explicit_state_blocks_capture_only_written_keys_and_reject_foreign_handles() {
    let dd = factory();
    let mut d = device(&dd, Version::V7);
    d.begin_state_block().unwrap();
    d.set_render_state(22, 1).unwrap();
    let block = d.end_state_block().unwrap();
    assert_eq!(d.render_state(22).unwrap(), 3);
    d.set_render_state(14, 0).unwrap();
    d.apply_state_block(block).unwrap();
    assert_eq!(d.render_state(22).unwrap(), 1);
    assert_eq!(d.render_state(14).unwrap(), 0);
    d.set_render_state(22, 2).unwrap();
    d.capture_state_block(block).unwrap();
    d.set_render_state(22, 3).unwrap();
    d.apply_state_block(block).unwrap();
    assert_eq!(d.render_state(22).unwrap(), 2);
    assert!(device(&dd, Version::V7).apply_state_block(block).is_err());
    d.delete_state_block(block).unwrap();
    assert!(d.apply_state_block(block).is_err());
}
#[test]
fn load_matches_mip_levels_and_handles_overlapping_coordinates() {
    let dd = factory();
    let d = device(&dd, Version::V7);
    let s = dd
        .create_surface(SurfaceDesc {
            mip_levels: 3,
            ..SurfaceDesc::texture(8, 8, PixelFormat::Xrgb8888)
        })
        .unwrap();
    let t = dd
        .create_surface(SurfaceDesc {
            mip_levels: 2,
            ..SurfaceDesc::texture(4, 4, PixelFormat::Xrgb8888)
        })
        .unwrap();
    for level in 0..3 {
        s.mip_level(level)
            .unwrap()
            .texture_image()
            .unwrap()
            .try_write(|b| {
                for (i, row) in b.chunks_exact_mut(4).enumerate() {
                    row[0] = (i + level as usize) as u8;
                }
            })
            .unwrap();
    }
    let mut r = Recorder::default();
    d.load(&mut r, &t, None, &s, None, 0).unwrap();
    for i in 0..2 {
        let expected = s
            .mip_level(i + 1)
            .unwrap()
            .texture_image()
            .unwrap()
            .try_read(|b| b.to_vec())
            .unwrap();
        let actual = t
            .mip_level(i)
            .unwrap()
            .texture_image()
            .unwrap()
            .try_read(|b| b.to_vec())
            .unwrap();
        assert_eq!(actual, expected);
    }
    let source = dd
        .create_surface(SurfaceDesc::texture(4, 1, PixelFormat::Xrgb8888))
        .unwrap();
    let img = source.texture_image().unwrap();
    img.try_write(|b| {
        for (i, p) in b.chunks_mut(4).enumerate() {
            p[0] = i as u8;
        }
    })
    .unwrap();
    d.load(
        &mut r,
        &source,
        Some([1, 0]),
        &source,
        Some(Rect {
            left: 0,
            top: 0,
            right: 3,
            bottom: 1,
        }),
        0,
    )
    .unwrap();
    assert_eq!(
        img.try_read(|b| b.chunks(4).map(|v| v[0]).collect::<Vec<_>>())
            .unwrap(),
        [0, 0, 1, 2]
    );
}

#[test]
fn visibility_uses_revision_specific_masks_and_tangency() {
    let d = device(&factory(), Version::V7);
    let spheres = [
        ([0., 0., 0.5], 0.125),
        ([-2., 0., 0.5], 0.125),
        ([-0.75, 0., 0.5], 0.25),
    ];
    assert_eq!(
        d.compute_sphere_visibility(Version::V3, &spheres).unwrap(),
        [0, 2 | (2 << 2), 1 | (1 << 2)]
    );
    assert_eq!(
        d.compute_sphere_visibility(Version::V7, &spheres).unwrap(),
        [0, 0x1001, 0]
    );
}
#[test]
fn a_blocked_submission_resumes_without_replaying_accepted_primitives() {
    struct BlockOnce {
        next: usize,
        blocked: usize,
        submitted: usize,
    }
    impl Renderer for BlockOnce {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            self.next += 1;
            if self.next == self.blocked {
                return Err(RenderError::WouldBlock);
            }
            self.submitted += 1;
            Ok(())
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            Ok(())
        }
    }
    let dd = factory();
    let mut d = device(&dd, Version::V2);
    let v = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&v).unwrap();
    d.begin_scene().unwrap();
    let tri = [3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0];
    let mut bytes = tri.to_vec();
    bytes.extend(tri);
    bytes.extend([11, 0, 0, 0]);
    let mut buf = execute_buffer(&bytes);
    let mut r = BlockOnce {
        next: 0,
        blocked: 2,
        submitted: 0,
    };
    assert_eq!(
        d.execute(&mut r, &mut buf, &v),
        Err(RenderError::WouldBlock.into())
    );
    assert_eq!(r.submitted, 1);
    d.set_render_state(14, 0).unwrap();
    d.execute(&mut r, &mut buf, &v).unwrap();
    assert_eq!(r.submitted, 2);
    assert_eq!(d.render_state(14).unwrap(), 0);
    d.begin(Primitive::Triangles, VertexType::Transformed)
        .unwrap();
    for v in triangle().chunks_exact(32) {
        d.vertex(v).unwrap();
    }
    r.blocked = r.next + 1;
    assert_eq!(d.end(&mut r), Err(RenderError::WouldBlock.into()));
    d.end(&mut r).unwrap();
    assert_eq!(r.submitted, 3);
}
#[test]
fn later_runtime_execute_ignores_obsolete_span_and_zero_offset_branch_exits() {
    let mut d = device(&factory(), Version::V1);
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    let mut ops = vec![13, 4, 1, 0, 1, 0, 0, 0, 12, 16, 1, 0];
    ops.extend([0; 16]);
    ops.extend([3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 11, 0, 0, 0]);
    let mut buf = execute_buffer(&ops);
    let mut r = Recorder::default();
    d.begin_scene().unwrap();
    d.execute(&mut r, &mut buf, &vp).unwrap();
    assert_eq!(r.targets.len(), 0);
    let buf = execute_buffer(&[3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 11, 0, 0, 0]);
    assert!(
        d.pick(
            &buf,
            &vp,
            Rect {
                left: 0,
                top: 0,
                right: 16,
                bottom: 16
            }
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        d.pick(
            &buf,
            &vp,
            Rect {
                left: 6,
                top: 6,
                right: 0,
                bottom: 0
            }
        )
        .unwrap()
        .len(),
        1
    );
}
#[test]
fn original_spans_join_integer_pixels_only_on_the_same_row() {
    let dd = factory();
    let target = dd
        .create_surface(SurfaceDesc::render_target(32, 32, PixelFormat::Xrgb8888))
        .unwrap();
    let mut d =
        Device::with_execute_runtime(Version::V1, target, ExecuteRuntime::DirectX3).unwrap();
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    let mut b = execute_buffer(&[13, 4, 1, 0, 3, 0, 0, 0, 11, 0, 0, 0]);
    let data = b.lock().unwrap();
    for (i, [x, y]) in [[2f32, 2.], [5., 2.], [10., 3.]].into_iter().enumerate() {
        data[i * 32..i * 32 + 4].copy_from_slice(&x.to_le_bytes());
        data[i * 32 + 4..i * 32 + 8].copy_from_slice(&y.to_le_bytes());
    }
    b.unlock().unwrap();
    let mut r = Recorder::default();
    d.begin_scene().unwrap();
    d.execute(&mut r, &mut b, &vp).unwrap();
    assert_eq!(r.vertices[0].len(), 5);
    let coords = r.vertices[0]
        .iter()
        .map(|v| {
            let [x, y, _, w] = v.clip_position;
            [
                ((x / w + 1.) * 32. - 1.) / 2.,
                ((1. - y / w) * 32. - 1.) / 2.,
            ]
        })
        .collect::<Vec<_>>();
    assert_eq!(coords, [[2., 2.], [3., 2.], [4., 2.], [5., 2.], [10., 3.]]);
}
#[test]
fn caps_use_native_descriptor_boundaries_and_retail_info_preserves_output() {
    let mut old = [0xcdu8; 256];
    for size in [172u32, 204, 252] {
        old.fill(0xcd);
        old[..4].copy_from_slice(&size.to_le_bytes());
        assert_eq!(
            Version::V3.write_device_caps(&mut old).unwrap(),
            size as usize
        );
        assert_eq!(&old[44..48], &56u32.to_le_bytes());
        assert_eq!(old[size as usize], 0xcd);
    }
    old[..4].copy_from_slice(&200u32.to_le_bytes());
    let unchanged = old;
    assert!(Version::V3.write_device_caps(&mut old).is_err());
    assert_eq!(old, unchanged);
    assert_eq!(Version::V7.write_device_caps(&mut old).unwrap(), 236);
    assert_eq!(&old[196..212], &HAL_GUID);
    assert_eq!(&old[184..188], &[2, 0, 2, 0]);
    let d = device(&factory(), Version::V7);
    let mut info = [0xcd; 40];
    assert_eq!(d.get_info(3, &mut info), Ok(false));
    assert_eq!(info, [0xcd; 40]);
}

#[test]
fn find_device_matches_selected_native_primitive_masks_before_writing_output() {
    let dd = factory();
    let d = Direct3D::from_directdraw(&dd, Version::V2).unwrap();
    let mut s = [0u8; 92];
    let mut output = [0xcd; 525];
    s[..4].copy_from_slice(&92u32.to_le_bytes());
    output[..4].copy_from_slice(&524u32.to_le_bytes());
    let flags = 1u32 | 2 | 4 | 8 | 16 | 0x100 | 0x200;
    s[4..8].copy_from_slice(&flags.to_le_bytes());
    s[8] = 1;
    s[12] = 2;
    s[16..32].copy_from_slice(&HAL_GUID);
    s[52..56].copy_from_slice(&0x1000u32.to_le_bytes()); // BOTHSRCALPHA source blend
    s[60] = 0x80; // ALWAYS alpha comparison
    s[68..72].fill(0xff); // ignored texture capability field
    d.find_device_matching(&s, &mut output).unwrap();
    assert_eq!(&output[4..20], &HAL_GUID);
    assert_eq!(&output[20..24], &204u32.to_le_bytes());
    assert_eq!(&output[272..276], &204u32.to_le_bytes());
    assert_eq!(output[524], 0xcd);
    let unchanged = output;
    s[60..64].copy_from_slice(&0x100u32.to_le_bytes());
    assert_eq!(
        d.find_device_matching(&s, &mut output),
        Err(directdraw::Error::NotFound.into())
    );
    s[4..8].copy_from_slice(&0x1_0000u32.to_le_bytes());
    assert_eq!(
        d.find_device_matching(&s, &mut output),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    assert_eq!(output, unchanged);
}

#[test]
fn original_validate_snapshots_diagnostics_across_reentry_and_honors_cancellation() {
    let dd = factory();
    let target = dd
        .create_surface(SurfaceDesc::render_target(8, 8, PixelFormat::Xrgb8888))
        .unwrap();
    let d = Device::with_execute_runtime(Version::V1, target.clone(), ExecuteRuntime::DirectX2)
        .unwrap();
    let mut b = d.create_execute_buffer(20).unwrap();
    b.lock().unwrap()[4..].copy_from_slice(&[2, 4, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11, 0, 0, 0]);
    b.unlock().unwrap();
    b.set_data(ExecuteData {
        instruction_offset: 4,
        instruction_length: 16,
        ..Default::default()
    })
    .unwrap();
    let mut offset = 123;
    assert_eq!(
        b.validate_native(Some(&mut offset), None, 0),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    assert_eq!(offset, 8);
    offset = 321;
    let mut visited = vec![];
    let mut stop = |_: &mut ExecuteBuffer, n| {
        visited.push(n);
        false
    };
    assert!(
        b.validate_native(Some(&mut offset), Some(&mut stop), 0)
            .is_err()
    );
    assert_eq!(visited, [8]);
    visited.clear();
    let mut repair = |buffer: &mut ExecuteBuffer, n| {
        if visited.is_empty() {
            let data = buffer.lock().unwrap();
            data[4..].fill(0);
            data[4] = 11;
            buffer.unlock().unwrap();
        }
        visited.push(n);
        true
    };
    assert!(
        b.validate_native(Some(&mut offset), Some(&mut repair), 0)
            .is_err()
    );
    assert_eq!(visited, [8, 12]);
    assert_eq!(offset, 321);
    assert_eq!(b.validate_native(Some(&mut offset), None, 0), Ok(()));
    assert_eq!(offset, 321);
    let mut modern = Device::new(Version::V1, target)
        .unwrap()
        .create_execute_buffer(20)
        .unwrap();
    assert_eq!(
        modern.validate_native(Some(&mut offset), None, 0),
        Err(Direct3dError::UNSUPPORTED)
    );
}

#[test]
fn execute_matrix_handles_remain_bound_until_a_value_transform_replaces_them() {
    let dd = factory();
    let mut d = device(&dd, Version::V3);
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    let h = d.register_matrix(IDENTITY).unwrap();
    let mut bind = vec![6, 8, 2, 0];
    for state in [1u32, 2] {
        bind.extend(state.to_le_bytes());
        bind.extend(h.to_le_bytes());
    }
    bind.extend([11, 0, 0, 0]);
    let mut b = execute_buffer(&bind);
    d.begin_scene().unwrap();
    d.execute(&mut Recorder::default(), &mut b, &vp).unwrap();
    let mut m = IDENTITY;
    m[3][0] = 7.;
    d.update_matrix(h, m).unwrap();
    assert_eq!(d.transform(1).unwrap(), m);
    assert_eq!(d.transform(2).unwrap(), m);
    d.set_transform(1, IDENTITY).unwrap();
    m[3][0] = 8.;
    d.update_matrix(h, m).unwrap();
    assert_eq!(d.transform(1).unwrap(), IDENTITY);
    assert_eq!(d.transform(2).unwrap(), m);
    d.delete_matrix(h).unwrap();
    assert_eq!(d.transform(2).unwrap(), m);
    assert!(d.execute(&mut Recorder::default(), &mut b, &vp).is_err());
}

#[test]
fn flat_strips_and_fans_use_the_d3d_leading_vertex_for_diffuse_and_specular() {
    let dd = factory();
    let mut d = device(&dd, Version::V7);
    d.set_render_state(9, 1).unwrap();
    d.set_render_state(22, 1).unwrap();
    d.begin_scene().unwrap();
    let mut bytes = triangle();
    let mut fourth = bytes[..32].to_vec();
    fourth[..4].copy_from_slice(&17f32.to_le_bytes());
    fourth[4..8].copy_from_slice(&17f32.to_le_bytes());
    bytes.extend(fourth);
    for item in bytes.chunks_exact_mut(32) {
        let diffuse = item[16..20].to_vec();
        item[20..24].copy_from_slice(&diffuse);
    }
    let mut r = Recorder::default();
    for primitive in [Primitive::TriangleStrip, Primitive::TriangleFan] {
        d.draw_primitive(&mut r, primitive, FVF_TLVERTEX, &bytes, 4, None)
            .unwrap();
    }
    for (batch, expected) in r
        .vertices
        .iter()
        .zip([[[1., 0., 0.], [0., 1., 0.]], [[0., 1., 0.], [0., 0., 1.]]])
    {
        for (triangle, color) in batch.chunks_exact(3).zip(expected) {
            assert!(
                triangle
                    .iter()
                    .all(|v| v.color[..3] == color && v.specular_fog[..3] == color)
            );
        }
    }
}

#[test]
fn optimized_vertex_ranges_keep_storage_until_a_write_or_layout_change() {
    let mut d = device(&factory(), Version::V3);
    let mut vb = VertexBuffer::new(VertexBufferDesc {
        size: 16,
        caps: 0,
        fvf: FVF_TLVERTEX,
        vertex_count: 6,
    })
    .unwrap();
    vb.lock().unwrap().copy_from_slice(&triangle().repeat(2));
    vb.unlock().unwrap();
    vb.optimize().unwrap();
    d.begin_scene().unwrap();
    let mut r = Recorder::default();
    let issue = |d: &mut Device, r: &mut Recorder, b: &VertexBuffer, first| {
        d.draw_vertex_buffer(r, Primitive::Triangles, b, first, 3, None)
            .unwrap()
    };
    issue(&mut d, &mut r, &vb, 3);
    issue(&mut d, &mut r, &vb, 0);
    assert_eq!((r.static_draws[0].1, r.static_draws[1].1), (3, 0));
    assert!(r.static_draws[0].0.ptr_eq(&r.static_draws[1].0));
    vb.lock().unwrap()[16..20].copy_from_slice(&0xff330000u32.to_le_bytes());
    vb.unlock().unwrap();
    issue(&mut d, &mut r, &vb, 0);
    assert!(r.static_draws[0].0.upgrade().is_none());
    assert_ne!(r.vertices[1][0].color, r.vertices[2][0].color);
    d.set_render_state(28, 1).unwrap();
    issue(&mut d, &mut r, &vb, 0);
    assert!(r.static_draws[2].0.upgrade().is_none());
    assert_eq!(r.static_draws.len(), 4);
}

#[test]
fn background_depth_preserves_stencil_exterior_and_retained_surface_views() {
    let dd = factory();
    let mut d = device(&dd, Version::V3);
    let make = |fmt| dd.create_surface(SurfaceDesc::depth(32, 32, fmt)).unwrap();
    let dest = make(PixelFormat::Z24S8);
    let source = make(PixelFormat::Z16);
    d.render_target().attach_depth(&dest).unwrap();
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.set_background_depth(&vp, Some(&source)).unwrap();
    assert_eq!(vp.background_depth().unwrap().id(), source.id());
    assert_eq!(
        vp.background_depth().unwrap().version(),
        directdraw::Version::V1
    );
    assert_eq!(
        vp.background_depth2().unwrap().version(),
        directdraw::Version::V4
    );
    assert!(d.set_background_depth(&vp, Some(&dest)).is_err());
    d.add_viewport(&vp).unwrap();
    let image = dest.backing_image().unwrap();
    image.try_write(|b| b.fill(0x42)).unwrap();
    source
        .backing_image()
        .unwrap()
        .try_write(|b| b[2..4].fill(0xff))
        .unwrap();
    let r = [Rect {
        left: 1,
        top: 0,
        right: 2,
        bottom: 1,
    }];
    d.clear_viewport(&mut Recorder::default(), &vp, &r, false, true)
        .unwrap();
    image
        .try_read(|b| {
            assert_eq!(
                &b[..12],
                &[
                    0x42, 0x42, 0x42, 0x42, 0x42, 255, 255, 255, 0x42, 0x42, 0x42, 0x42
                ]
            );
        })
        .unwrap();
    d.set_background_depth2(&vp, None).unwrap();
    assert!(vp.background_depth().is_none());
}

#[test]
fn viewport_native_transform_honors_strides_clip_intersection_and_failure_atomicity() {
    let dd = factory();
    let mut d = device(&dd, Version::V2);
    let vp = ViewportObject::new(Viewport {
        projection: ViewportProjection::Scale {
            x: 2.,
            y: 2.,
            max_x: 100.,
            max_y: 100.,
        },
        ..Viewport::full(8, 8)
    })
    .unwrap();
    d.add_viewport(&vp).unwrap();
    let mut input = [0u8; 68];
    input[16..32].fill(0x62);
    input[36..40].copy_from_slice(&3f32.to_le_bytes());
    input[44..48].copy_from_slice(&(-1f32).to_le_bytes());
    let mut out = [0x55; 72];
    let mut h = [0x66; 36];
    let mut data = TransformData {
        size: 52,
        input: &input,
        input_stride: 36,
        output: &mut out,
        output_stride: 40,
        homogeneous: Some(&mut h),
        clip_intersection: 0,
        clip_union: 0,
        extent: [10, 10, -1, -1],
    };
    assert_eq!(
        d.transform_vertices_native(&vp, 2, 1, &mut data).unwrap(),
        0
    );
    assert_eq!(data.clip_union, 2 | 16);
    assert_eq!(data.extent, [4, 4, 4, 4]);
    assert_eq!(&data.output[16..32], &[0x62; 16]);
    assert_eq!(&data.output[32..40], &[0x55; 8]);
    let homogeneous = data.homogeneous.as_deref().unwrap();
    assert_eq!(&homogeneous[16..20], &18u32.to_le_bytes());
    assert_eq!(&homogeneous[20..24], &3f32.to_le_bytes());
    assert_eq!(&homogeneous[32..], &[0x66; 4]);
    data.input = &input[36..];
    data.input_stride = 0;
    data.output_stride = 4;
    assert_eq!(
        d.transform_vertices_native(&vp, 2, 1, &mut data).unwrap(),
        18
    );
    assert_eq!(data.clip_intersection, 18 << 12);
    let last = data.output.to_vec();
    data.input = &input[37..];
    assert_eq!(
        d.transform_vertices_native(&vp, 2, 1, &mut data),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    assert_eq!(data.output, last);
}

#[test]
fn drawing_and_processing_validate_only_the_selected_vertex_buffer_range() {
    let mut dev = device(&factory(), Version::V7);
    let desc = VertexBufferDesc {
        size: 16,
        caps: 0,
        fvf: FVF_TLVERTEX,
        vertex_count: 6,
    };
    let mut source = VertexBuffer::new(desc).unwrap();
    let triangle = triangle();
    // The unused prefix retains its initial RHW of zero.
    source.lock().unwrap()[triangle.len()..].copy_from_slice(&triangle);
    source.unlock().unwrap();
    let mut gpu = Recorder::default();
    dev.begin_scene().unwrap();
    dev.draw_vertex_buffer(&mut gpu, Primitive::Triangles, &source, 3, 3, None)
        .unwrap();
    source.optimize().unwrap();
    dev.draw_vertex_buffer(&mut gpu, Primitive::Triangles, &source, 3, 3, None)
        .unwrap();
    let mut dest = VertexBuffer::new(desc).unwrap();
    dest.process_vertices(&dev, 0, &source, 3, 3, false)
        .unwrap();
    dev.draw_vertex_buffer(&mut gpu, Primitive::Triangles, &dest, 0, 3, None)
        .unwrap();
    assert_eq!(gpu.vertices[0], gpu.vertices[1]);
    assert_eq!(gpu.vertices[0], gpu.vertices[2]);
    assert_eq!(
        dev.draw_vertex_buffer(&mut gpu, Primitive::Points, &source, 0, 1, None),
        Err(Direct3dError::INVALID_VERTEX)
    );
    let previous = dest.revision();
    assert_eq!(
        dest.process_vertices(&dev, 0, &source, 2, 2, false),
        Err(Direct3dError::INVALID_VERTEX)
    );
    assert_eq!(previous, dest.revision());
    assert_eq!(gpu.vertices.len(), 3);
}

#[test]
fn repeated_strided_draws_observe_edits_to_vertices_indices_and_viewport() {
    let dd = factory();
    let mut device = device(&dd, Version::V7);
    let mut renderer = Recorder::default();
    let triangle = triangle();
    let mut streams = StridedVertices {
        position: Some(Stream {
            stride: 32,
            bytes: triangle.clone(),
        }),
        diffuse: Some(Stream {
            stride: 32,
            bytes: triangle[16..].to_vec(),
        }),
        ..Default::default()
    };
    let mut frame = |device: &mut Device, streams: &StridedVertices, indices: &[u16]| {
        device.begin_scene().unwrap();
        let result = device.draw_strided(
            &mut renderer,
            Primitive::Triangles,
            0x44,
            streams,
            3,
            Some(indices),
        );
        device.end_scene().unwrap();
        result
    };
    frame(&mut device, &streams, &[0, 1, 2]).unwrap();
    frame(&mut device, &streams, &[0, 1, 2]).unwrap();
    frame(&mut device, &streams, &[2, 1, 0]).unwrap();
    streams.diffuse.as_mut().unwrap().bytes[..4].copy_from_slice(&0xffffffffu32.to_le_bytes());
    frame(&mut device, &streams, &[2, 1, 0]).unwrap();
    let mut viewport = device.viewport();
    viewport.width = 1;
    device.set_viewport(viewport).unwrap();
    frame(&mut device, &streams, &[2, 1, 0]).unwrap();
    streams.position.as_mut().unwrap().bytes[12..16].fill(0);
    assert_eq!(
        frame(&mut device, &streams, &[2, 1, 0]),
        Err(Direct3dError::INVALID_VERTEX)
    );
    assert_eq!(renderer.vertices.len(), 4);
    assert_eq!(renderer.vertices[0], renderer.vertices[1]);
    assert_eq!(renderer.vertices[2][2], renderer.vertices[0][0]);
    assert_eq!(renderer.vertices[3][2].color, [1.; 4]);

    // Reuse a valid draw with depth, then detach it between scenes and retry in place.
    let target = device.render_target();
    let depth = dd
        .create_surface(SurfaceDesc::depth(32, 32, PixelFormat::Z16))
        .unwrap();
    target.attach_depth(&depth).unwrap();
    device.set_render_state(7, 1).unwrap();
    device.set_viewport(Viewport::full(32, 32)).unwrap();
    streams.position.as_mut().unwrap().bytes[12..16].copy_from_slice(&1f32.to_le_bytes());
    let draw = |d: &mut Device, r: &mut Recorder| {
        d.draw_strided(r, Primitive::Triangles, 0x44, &streams, 3, Some(&[0, 1, 2]))
    };
    device.begin_scene().unwrap();
    draw(&mut device, &mut renderer).unwrap();
    device.end_scene().unwrap();
    target.detach_depth().unwrap();
    device.begin_scene().unwrap();
    assert_eq!(
        draw(&mut device, &mut renderer),
        Err(Direct3dError::DEPTH_MISSING)
    );
    target.attach_depth(&depth).unwrap();
    device.begin_state_block().unwrap();
    device.set_render_state(8, 2).unwrap(); // wireframe
    let block = device.end_state_block().unwrap();
    device.apply_state_block(block).unwrap();
    assert_eq!(
        draw(&mut device, &mut renderer),
        Err(Direct3dError::UNSUPPORTED)
    );
    device.set_render_state(8, 3).unwrap();
    draw(&mut device, &mut renderer).unwrap();
    device.end_scene().unwrap();
}

#[test]
fn prepared_geometry_ids_survive_retries_and_change_with_the_snapshot() {
    let dd = factory();
    let mut first = device(&dd, Version::V7);
    let mut second = device(&dd, Version::V7);
    let mut gpu = Recorder::default();
    let bytes = triangle();
    let mut streams = StridedVertices {
        position: Some(Stream {
            bytes: bytes.clone(),
            stride: 32,
        }),
        diffuse: Some(Stream {
            bytes: bytes[16..].to_vec(),
            stride: 32,
        }),
        ..Default::default()
    };
    let draw = |d: &mut Device, gpu: &mut Recorder, streams: &StridedVertices| {
        d.draw_strided(
            gpu,
            Primitive::Triangles,
            0x44,
            streams,
            3,
            Some(&[0, 1, 2]),
        )
    };
    let frame = |d: &mut Device, gpu: &mut Recorder, streams: &StridedVertices| {
        d.begin_scene().unwrap();
        draw(d, gpu, streams).unwrap();
        d.end_scene().unwrap();
        *gpu.prepared.last().unwrap()
    };

    let original = frame(&mut first, &mut gpu, &streams);
    assert_eq!(original, frame(&mut first, &mut gpu, &streams));
    streams.diffuse.as_mut().unwrap().bytes[..4].copy_from_slice(&0xff123456u32.to_le_bytes());
    first.begin_scene().unwrap();
    gpu.reject_prepared = true;
    assert_eq!(
        draw(&mut first, &mut gpu, &streams),
        Err(RenderError::WouldBlock.into())
    );
    let edited = *gpu.prepared.last().unwrap();
    assert_ne!(original, edited);
    draw(&mut first, &mut gpu, &streams).unwrap();
    assert_eq!(gpu.prepared.last(), Some(&edited));
    first.end_scene().unwrap();

    // An empty scene drops the cache entry; the same source now gets a fresh identity.
    first.begin_scene().unwrap();
    first.end_scene().unwrap();
    let recreated = frame(&mut first, &mut gpu, &streams);
    assert_ne!(recreated, edited);
    assert_ne!(recreated, frame(&mut second, &mut gpu, &streams));
}

#[test]
fn strided_diffuse_edits_follow_flat_shading_and_clipping() {
    let dd = factory();
    for (shade, x) in [(1, 2.), (2, -6.), (2, 2.)] {
        let mut d = device(&dd, Version::V7);
        d.set_render_state(9, shade).unwrap();
        let mut gpu = Recorder::default();
        let mut bytes = triangle();
        bytes[..4].copy_from_slice(&f32::to_le_bytes(x));
        let mut streams = StridedVertices {
            position: Some(Stream {
                bytes: bytes.clone(),
                stride: 32,
            }),
            diffuse: Some(Stream {
                bytes: bytes[16..].to_vec(),
                stride: 32,
            }),
            ..Default::default()
        };
        for color in [0xff123456_u32, 0xffabcdef] {
            bytes[16..20].copy_from_slice(&color.to_le_bytes());
            streams.diffuse.as_mut().unwrap().bytes[..4].copy_from_slice(&color.to_le_bytes());
            d.begin_scene().unwrap();
            d.draw_strided(
                &mut gpu,
                Primitive::Triangles,
                0x44,
                &streams,
                3,
                Some(&[0, 1, 2]),
            )
            .unwrap();
            d.draw_primitive(
                &mut gpu,
                Primitive::Triangles,
                FVF_TLVERTEX,
                &bytes,
                3,
                Some(&[0, 1, 2]),
            )
            .unwrap();
            d.end_scene().unwrap();
            let draws = &gpu.vertices[gpu.vertices.len() - 2..];
            assert_eq!(draws[0], draws[1]);
        }
    }
}

#[test]
fn fan_cache_reuses_identical_orders_and_preserves_outstanding_draws() {
    let mut fan = draw::FanCache::default();
    let old = fan.indices(64, None).unwrap();
    assert_eq!(&old[..3], &[1, 2, 0]);
    assert_eq!(&old[old.len() - 3..], &[62, 63, 0]);
    for _ in 0..1000 {
        assert!(Rc::ptr_eq(&old, &fan.indices(64, None).unwrap()));
    }
    let reordered = fan.indices(4, Some(&[3, 0, 1, 2])).unwrap();
    assert_eq!(&**reordered, &[0, 1, 3, 1, 2, 3]);
    assert!(Rc::ptr_eq(
        &reordered,
        &fan.indices(4, Some(&[3, 0, 1, 2])).unwrap()
    ));
    assert_eq!(
        fan.indices(3, Some(&[3, 0, 1, 2])),
        Err(Direct3dError::INVALID_VERTEX)
    );
    assert!(fan.indices(4, Some(&[1, 2])).unwrap().is_empty());
    assert_eq!(&old[old.len() - 3..], &[62, 63, 0]);
    assert_eq!(&**reordered, &[0, 1, 3, 1, 2, 3]);
}

#[test]
fn light_elements_validates_every_input_before_writing_strided_dx2_colors() {
    for runtime in [
        ExecuteRuntime::DirectX2,
        ExecuteRuntime::DirectX3,
        ExecuteRuntime::DirectX7,
    ] {
        let dd = factory();
        let surface = dd
            .create_surface(SurfaceDesc::render_target(32, 32, PixelFormat::Xrgb8888))
            .unwrap();
        let mut device = Device::with_execute_runtime(Version::V1, surface, runtime).unwrap();
        let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
        device.add_viewport(&vp).unwrap();
        vp.attach_light(Light {
            diffuse: [1., 0., 0., 1.],
            ..Light::default()
        })
        .unwrap();
        let input = [
            0f32,
            0.,
            0.5,
            0.,
            0.,
            -1.,
            2.,
            0.,
            0.,
            0.5,
            0.,
            0.,
            f32::NAN,
        ]
        .map(f32::to_le_bytes);
        let mut bytes = [0xcdu8; 72];
        let mut data = LightData {
            size: 20,
            input: input.as_flattened(),
            input_stride: 28,
            output: &mut bytes,
            output_stride: 40,
        };
        let result = device.light_elements_native(&vp, 2, &mut data);
        assert_eq!(data.output, [0xcd; 72]);
        if runtime != ExecuteRuntime::DirectX2 {
            assert_eq!(result, Err(Direct3dError::UNSUPPORTED));
            continue;
        }
        assert_eq!(result, Err(Direct3dError::INVALID_VERTEX));
        let mut good = input;
        good[12] = 1f32.to_le_bytes();
        data.input = good.as_flattened();
        data.size = 24;
        assert_eq!(
            device.light_elements_native(&vp, 2, &mut data),
            Err(Direct3dError::INVALID_PARAMETERS)
        );
        assert_eq!(data.output, [0xcd; 72]);
        for size in [20, 40] {
            data.size = size;
            device.light_elements_native(&vp, 2, &mut data).unwrap();
            assert_eq!(&data.output[16..20], &0xffff0000u32.to_le_bytes());
            assert_eq!(&data.output[56..60], &0xff000000u32.to_le_bytes());
            assert_eq!(&data.output[..16], &[0xcd; 16]);
            assert_eq!(&data.output[24..56], &[0xcd; 32]);
            assert_eq!(&data.output[64..], &[0xcd; 8]);
        }
    }
}

#[test]
fn retail_info_rejects_short_and_unknown_records_without_writing_any_bytes() {
    let d = device(&factory(), Version::V7);
    for (id, size) in [(1, 44), (2, 44), (3, 40)] {
        let mut output = [0xcdu8; 64];
        assert_eq!(
            d.get_info(id, &mut output[..size - 1]),
            Err(Direct3dError::INVALID_PARAMETERS)
        );
        assert_eq!(d.get_info(id, &mut output[..size]), Ok(false));
        assert_eq!(d.get_info(id, &mut output), Ok(false));
        assert_eq!(output, [0xcd; 64]);
    }
    let mut output = [0xcdu8; 64];
    assert_eq!(d.get_info(4, &mut output), Err(Direct3dError::UNSUPPORTED));
    assert_eq!(
        device(&factory(), Version::V3).get_info(1, &mut output),
        Err(Direct3dError::NO_INTERFACE)
    );
    assert_eq!(output, [0xcd; 64]);
}
