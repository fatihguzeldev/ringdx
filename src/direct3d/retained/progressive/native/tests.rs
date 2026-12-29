use super::*;

use super::super::fixture::{payload, wrap};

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
    assert_eq!(pm.counts()?, (5, 4));
    pm.set_detail(0.)?;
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
    assert_eq!(pm.counts()?, (5, 4));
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
            if target.load_status().error.is_none() {
                target.abort(0).unwrap();
            }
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
    assert_eq!(*events.borrow(), [(1, 21), (1, 23), (2, 21), (2, 29)]);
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
