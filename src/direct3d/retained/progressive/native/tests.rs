use super::*;

fn word(dst: &mut Vec<u8>, n: u32) {
    dst.extend(n.to_le_bytes());
}
fn short(dst: &mut Vec<u8>, n: u16) {
    dst.extend(n.to_le_bytes());
}
fn floats(dst: &mut Vec<u8>, v: &[f32]) {
    for &x in v {
        word(dst, x.to_bits());
    }
}

// Original open triangle with a boundary split followed by a two-face split.
// The little-endian fields and binary token framing match the SDK pm_*.x files.
fn payload(texture: &str) -> Vec<u8> {
    let mut b = Vec::new();
    for x in [5, 5, 4, 1, if texture.is_empty() { 1 } else { 2 }, 3, 4] {
        word(&mut b, x);
    }
    floats(&mut b, &[0., 0., 0., 1., 1., 1.]);
    b.extend([0; 20]);
    for (total, first) in [(4, 1.), (5, 3.)] {
        short(&mut b, 2);
        word(&mut b, total);
        word(&mut b, 3);
        floats(&mut b, &[first]);
        word(&mut b, 5);
        floats(&mut b, &[total as f32]);
    }
    b.extend([0; 8]);
    for x in [3, 3, 1, 1] {
        word(&mut b, x);
    }
    b.extend([0; 16]);
    floats(
        &mut b,
        &[0.2, 0.3, 0.4, 1., 16., 1., 1., 1., 1., 0., 0., 0., 1.],
    );
    b.extend(texture.as_bytes());
    b.push(0);
    short(&mut b, 0);
    for i in 0..3 {
        word(&mut b, i);
    }
    for i in 0..3 {
        word(&mut b, i);
        floats(&mut b, &[0., 0., 1., 0., 0.]);
    }
    floats(&mut b, &[0., 0., 0., 1., 0., 0., 0., 1., 0.]);
    for (offset, code, large, small) in [
        (1, 0x01a8, [0., 0., 1.], [0.125, 0., 0.]),
        (2, 0x03d8, [1., 0., 0.], [0., 0., 0.]),
    ] {
        word(&mut b, 0);
        short(&mut b, offset);
        short(&mut b, code);
        floats(&mut b, &large);
        floats(&mut b, &small);
        floats(&mut b, &[0., 0., 0., 0.25, 0.5]);
    }
    b
}
fn wrap(data: &[u8], framed: bool) -> Vec<u8> {
    let mut v = b"xof 0303bin 0032".to_vec();
    fn name(v: &mut Vec<u8>, s: &str) {
        short(v, 1);
        word(v, s.len() as u32);
        v.extend(s.as_bytes());
    }
    name(&mut v, "Header");
    short(&mut v, 10);
    short(&mut v, 6);
    for n in [3, 1, 0, 0] {
        word(&mut v, n);
    }
    short(&mut v, 11);
    if framed {
        name(&mut v, "Frame");
        name(&mut v, "Room");
        short(&mut v, 10);
    }
    name(&mut v, "ProgressiveMesh");
    name(&mut v, "Fan");
    short(&mut v, 10);
    name(&mut v, "InlineData");
    short(&mut v, 10);
    short(&mut v, 10);
    short(&mut v, 54);
    name(&mut v, "pmxtox");
    short(&mut v, 11);
    short(&mut v, 254);
    let address = v.len();
    v.extend([0; 8]);
    v.extend((data.len() as u64).to_le_bytes());
    if framed {
        let mime = b"X-File/progressive-mesh";
        short(&mut v, mime.len() as u16);
        v.extend(mime);
    } else {
        short(&mut v, 0);
    }
    short(&mut v, 11);
    short(&mut v, 11);
    if framed {
        short(&mut v, 11);
    }
    short(&mut v, 55);
    let n = v.len() as u64;
    v[address..address + 8].copy_from_slice(&n.to_le_bytes());
    v.extend(data);
    v
}

fn factory() -> Result<Factory> {
    Direct3DRMCreate()?.query_interface(Class::Factory.iids()[1])
}

#[test]
fn sdk_binary_inline_data_tracks_detail_in_selected_and_nested_scenes() -> Result<()> {
    let f = factory()?;
    let bytes = wrap(&payload(""), true);
    let scene = f.load_x(&bytes)?;
    let nodes = scene.root.children();
    let [Visual::Progressive(pm)] = &nodes[0].visuals()[..] else {
        panic!()
    };
    let pm = pm.clone();
    assert_eq!(pm.name(), "Fan");
    assert_eq!(pm.counts()?, (3, 1));
    assert_eq!(pm.vertex_range()?, 3..=5);
    assert_eq!(pm.face_range()?, 1..=4);
    let held = pm.active_mesh()?.face(0)?;
    let original = held.corners();
    let base = pm.create_mesh()?;
    let copy = pm.duplicate()?;
    pm.set_vertex_detail(4)?;
    assert_eq!(pm.counts()?, (4, 2));
    assert_eq!(held.corners()[0].vertex, 3);
    assert_eq!(held.corners()[0].uv, [0.25, 0.5]);
    assert_eq!(pm.create_mesh()?.vertices()[0], [0.125, 0., 0.]);
    pm.set_detail(1.)?;
    assert_eq!(pm.counts()?, (5, 4));
    assert_eq!(pm.active_mesh()?.face(0)?, held);
    assert_eq!(scene.root.hierarchy_bounds()?.max, [1., 1., 1.]);
    assert_eq!(copy.counts()?, (3, 1));
    assert_eq!(base.face_count(), 1);
    pm.set_detail(0.)?;
    assert_eq!(held.corners(), original);
    assert_eq!(pm.create_mesh()?.vertices(), base.vertices());
    let selected = f.load(
        xfile::Source::Memory(&bytes),
        xfile::Selection::Name("Fan"),
        18,
        &mut (),
    )?;
    let pm = f.resolve::<ProgressiveData>(selected.selected[0])?;
    assert_eq!(selected.root.visuals(), [Visual::Progressive(pm)]);
    Ok(())
}

#[test]
fn truncated_and_invalid_native_streams_do_not_replace_a_committed_mesh() -> Result<()> {
    let pm = factory()?.create_progressive_mesh()?;
    let data = payload("");
    let bytes = wrap(&data, false);
    pm.load_x(&bytes, &mut ())?;
    pm.set_detail(1.)?;
    let current = pm.active_mesh()?;
    for n in 0..bytes.len() {
        assert_eq!(pm.load_x(&bytes[..n], &mut ()), Err(BAD), "prefix {n}");
    }
    for n in 0..data.len() {
        assert_eq!(
            pm.load_x(&data[..n], &mut ()),
            Err(BAD),
            "payload prefix {n}"
        );
    }
    // Count, bounds, attribute domain, base wedge, face, valence and split code.
    for (i, value) in [
        (0, u32::MAX),
        (28, f32::NAN.to_bits()),
        (74, 2),
        (78, 1),
        (211, 8),
        (data.len() - 104, 9),
        (data.len() - 100, 0x01a8_0010),
        (data.len() - 100, 0x01ab_0001),
        (data.len() - 48, 0x03d8_0004),
        (data.len() - 4, f32::INFINITY.to_bits()),
    ] {
        let mut bad = data.clone();
        bad[i..i + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(pm.load_x(&bad, &mut ()), Err(BAD), "offset {i}");
    }
    // InlineData may only point into the binary tail.
    let mut bad = bytes.clone();
    let offset = bytes.len() - data.len() - 24;
    bad[offset..offset + 8].copy_from_slice(&1u64.to_le_bytes());
    assert_eq!(pm.load_x(&bad, &mut ()), Err(BAD));
    assert_eq!(pm.active_mesh()?, current);
    assert_eq!(pm.counts()?, (5, 4));
    Ok(())
}

struct Host {
    called: Vec<String>,
    callback: Box<dyn Fn()>,
}
impl xfile::Files for Host {
    fn texture(&mut self, name: &str) -> Result<Pixels> {
        self.called.push(name.to_owned());
        (self.callback)();
        Ok(Pixels {
            width: 1,
            height: 1,
            argb: vec![0xff0000ff],
        })
    }
}

#[test]
fn native_events_can_abort_at_the_base_and_restart_without_stale_delivery() -> Result<()> {
    let pm = factory()?.create_progressive_mesh()?;
    let bytes = wrap(&payload("fan.ppm"), false);
    let events = Rc::new(RefCell::new(vec![]));
    let mut host = Host {
        called: vec![],
        callback: Box::new(|| {}),
    };
    let result = pm.load_x_registered(&bytes, &mut host, |generation| {
        let target = pm.clone();
        let seen = events.clone();
        pm.register_events(generation, EventHandle(1), 3, 0, move |event| {
            seen.borrow_mut()
                .push((event.0, target.load_status().flags));
            assert_eq!(target.counts().unwrap(), (3, 1));
            target.abort(0).unwrap();
        })
    });
    assert_eq!(result, Err(Error::LOAD_ABORTED));
    assert_eq!(pm.load_status().error, Some(Error::LOAD_ABORTED));
    assert_eq!(pm.counts()?, (3, 1));
    assert_eq!(
        pm.create_mesh()?
            .face(0)?
            .appearance()
            .texture
            .unwrap()
            .name(),
        "fan.ppm"
    );
    pm.load_x_registered(&bytes, &mut host, |generation| {
        let target = pm.clone();
        let seen = events.clone();
        pm.register_events(generation, EventHandle(2), 3, 0, move |event| {
            seen.borrow_mut()
                .push((event.0, target.load_status().flags));
        })
    })?;
    assert_eq!(host.called, ["fan.ppm", "fan.ppm"]);
    assert_eq!(*events.borrow(), [(1, 21), (2, 21), (2, 29)]);
    pm.set_detail(1.)?;
    assert_eq!(pm.counts()?, (5, 4));
    Ok(())
}

#[test]
fn reentrant_texture_loader_keeps_the_newer_generation() -> Result<()> {
    let pm = factory()?.create_progressive_mesh()?;
    let target = pm.clone();
    let mut host = Host {
        called: vec![],
        callback: Box::new(move || {
            target.load_x(&payload(""), &mut ()).unwrap();
            target.set_detail(1.).unwrap();
        }),
    };
    assert_eq!(
        pm.load_x(&payload("stale.ppm"), &mut host),
        Err(Error::LOAD_ABORTED)
    );
    assert_eq!(pm.counts()?, (5, 4));
    assert!(pm.create_mesh()?.face(0)?.appearance().texture.is_none());
    Ok(())
}
