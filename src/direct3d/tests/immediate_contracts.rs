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
