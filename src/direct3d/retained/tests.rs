use super::*;
#[test]
fn typed_views_snapshots_and_clients() -> Result<()> {
    let old = Direct3DRMCreate()?;
    let factory = old.query_interface(0x4516ec838f2011d09b6d0000c0781bc3)?;
    assert_eq!(old.id(), factory.id());
    let other = Direct3DRMCreate()?;
    let root = factory.create_frame(None)?;
    let child = factory.create_frame(Some(&root))?;
    let id = child.id();
    assert_eq!(child.version(), Version::V3);
    assert_eq!(child.query_interface(Class::Frame.iids()[0])?, child);
    assert_eq!(other.resolve::<FrameData>(id), Err(Error::BAD_OBJECT));
    assert_eq!(
        child.query_interface(Class::Device.iids()[0]),
        Err(Error::NO_INTERFACE)
    );
    child.set_name("camera")?;
    assert_eq!(old.named("camera")?, id);
    let a = factory.register_client(42)?;
    let b = factory.register_client(42)?;
    child.set_client_data(a, u64::MAX, 0)?;
    child.set_client_data(b, 7, 0)?;
    assert_eq!(old.resolve::<FrameData>(id)?.client_data(a)?, u64::MAX);
    assert_eq!(
        child.set_client_data(other.register_client(42)?, 0, 0),
        Err(Error::CLIENT_NOT_REGISTERED)
    );
    factory.unregister_client(a)?;
    assert_eq!(child.client_data(a), Err(Error::CLIENT_NOT_REGISTERED));
    assert_eq!(child.client_data(b)?, 7);
    let calls = Rc::new(RefCell::new(vec![]));
    for i in [1, 2] {
        let calls = calls.clone();
        let f = factory.clone();
        child.on_destroy(move |id, _| {
            assert!(f.resolve::<FrameData>(id).is_err());
            calls.borrow_mut().push(i);
        })?;
    }
    let held = root.children();
    drop(child);
    drop(root);
    assert_eq!(held[0].parent(), None);
    assert_eq!(held[0].ref_count(), 1);
    drop(held);
    assert_eq!(*calls.borrow(), [1, 2]);
    assert!(old.resolve::<FrameData>(id).is_err());
    Ok(())
}

#[test]
fn reparent_and_transform_without_draw() -> Result<()> {
    let f = Direct3DRMCreate()?;
    let a = f.create_frame(None)?;
    let b = f.create_frame(Some(&a))?;
    let c = f.create_frame(Some(&b))?;
    a.set_position([1., 2., 3.])?;
    b.set_position([4., 5., 6.])?;
    assert_eq!(c.transform([0.; 3]), [5., 7., 9.]);
    let revision = c.world().revision;
    assert_eq!(c.world().revision, revision);
    assert_eq!(c.add_child(&a), Err(Error::BAD_OBJECT));
    assert_eq!(b.parent(), Some(a.clone()));
    a.add_child(&c)?;
    assert!(b.children().is_empty());
    assert_eq!(c.inverse_transform([3., 4., 5.])?, [2., 2., 2.]);
    a.set_orientation(Quaternion {
        s: 0.,
        v: [0., 0., -5.],
    })?;
    let mut points = [[1., 1., 1.], [2., 3., 4.]];
    c.transform_vectors(&mut points, false)?;
    assert_eq!(points, [[0., 1., 4.], [-1., -1., 7.]]);
    c.transform_vectors(&mut points, true)?;
    assert_eq!(points, [[1., 1., 1.], [2., 3., 4.]]);
    drop(a);
    assert_eq!(c.world_matrix(), IDENTITY);
    Ok(())
}

#[test]
fn mip_callbacks_publish_only_after_success() -> Result<()> {
    use crate::directdraw::{DirectDraw, Version as DD};
    let dd = DirectDraw::new(DD::V7);
    dd.set_cooperative_level(crate::directdraw::CooperativeLevel::Exclusive { window: 1 })?;
    let f = Direct3DRMCreate()?;
    let t = f.create_texture(Pixels {
        width: 4,
        height: 4,
        argb: vec![42; 16],
    })?;
    let s = t.resolve_surface(&dd)?;
    let m = s.mip_level(1)?.texture_image()?;
    let before = m.revision();
    let mut calls = 0;
    assert_eq!(
        t.generate_mips(
            &dd,
            &mut Recorder::default(),
            Some(&mut |_, out| {
                calls += 1;
                out.fill(1);
                if calls == 2 {
                    Err(Error::BAD_VALUE)
                } else {
                    Ok(())
                }
            })
        ),
        Err(Error::BAD_VALUE)
    );
    assert_eq!(m.revision(), before);
    t.set_color_key(Some(0));
    assert_eq!(t.generate_mips(&dd, &mut Recorder::default(), None)?, 2);
    assert_eq!(t.generate_mips(&dd, &mut Recorder::default(), None)?, 0);
    assert_eq!(f.texture_from_surface(&s)?.original_surface()?.id(), s.id());
    let mut pixels = t.pixels()?;
    pixels.argb[1] = 43;
    t.set_pixels(pixels)?;
    assert_eq!(t.generate_mips(&dd, &mut Recorder::default(), None)?, 2);
    Ok(())
}

use crate::graphics::{Clear, Draw, PreparedDraw, PreparedGeometryId, RenderError, Renderer};
#[derive(Default)]
struct Recorder {
    draws: Vec<(u64, usize, [f32; 4])>,
    clears: Vec<u64>,
    prepared: Vec<PreparedGeometryId>,
}
impl Renderer for Recorder {
    fn draw(&mut self, d: Draw<'_>) -> std::result::Result<(), RenderError> {
        self.draws
            .push((d.target.id(), d.indices.len(), d.vertices[0].color));
        Ok(())
    }
    fn draw_prepared(&mut self, p: PreparedDraw<'_>) -> std::result::Result<(), RenderError> {
        let (d, id) = p.into_parts();
        self.prepared.push(id);
        self.draw(d)
    }
    fn clear(&mut self, c: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.clears.push(c.target.id());
        Ok(())
    }
}

fn triangle(f: &Factory) -> Result<Mesh> {
    let m = f.create_mesh_builder()?;
    m.add_vertices(&[[-1., -1., 2.], [0., 1., 2.], [1., -1., 2.]])?;
    m.add_face(&[0, 1, 2].map(Corner::new), Appearance::default())?;
    Ok(m)
}

#[test]
fn indexed_mesh_edits_validate_before_publication() -> Result<()> {
    let f = Direct3DRMCreate()?;
    let m = f.create_mesh_builder()?;
    m.add_vertices(&[
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [1., 1., 0.],
        [0., 2., 0.],
    ])?;
    let face = m.add_face(&[0, 1, 2, 3, 4].map(Corner::new), Appearance::default())?;
    assert_eq!(face.triangles().len(), 3);
    let vertices = m.vertices();
    for [a, b, c] in face.triangles().into_iter().map(|t| t.map(|i| vertices[i])) {
        assert!(cross(sub(b, a), sub(c, a))[2] > 0.);
    }
    assert_eq!(m.truncate_vertices(4), Err(Error::ELEMENT_IN_USE));
    assert_eq!(m.set_vertices(2, &[vertices[1]]), Err(Error::BAD_VALUE));
    assert_eq!(m.vertices(), vertices);
    m.generate_normals(0.5, 2)?;
    assert_eq!(face.corners()[0].normal, Some([0., 0., 1.]));
    let nested = triangle(&f)?;
    let held = nested.face(0)?;
    m.add_submesh(&nested)?;
    assert_eq!(nested.add_submesh(&m), Err(Error::BAD_OBJECT));
    m.remove_submesh(&nested)?;
    drop(nested);
    assert_eq!(held.triangles(), [[0, 1, 2]]);
    m.take_changes();
    m.set_vertices(1, &[[3., 0., 0.]])?;
    assert_eq!(m.take_changes().vertices, Some(1..2));
    assert_eq!(m.bounds().unwrap().max, [3., 2., 0.]);
    Ok(())
}

#[test]
fn clear_render_update_flip_render_and_pick() -> Result<()> {
    use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc, Version as DD};
    use crate::graphics::PixelFormat;
    let dd = DirectDraw::new(DD::V7);
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })?;
    let front = dd.create_surface(SurfaceDesc::flip_chain(32, 32, PixelFormat::Xrgb8888, 1))?;
    let back = front.back_buffer(0)?;
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[2])?;
    let d = f.device_from_surface(&back)?;
    let first = back.render_image()?.id();
    assert!(Rc::ptr_eq(&d.immediate2()?, &d.immediate()));
    let root = f.create_frame(None)?;
    let node = f.create_frame(Some(&root))?;
    let mesh = triangle(&f)?;
    let camera = f.create_frame(None)?;
    let v = f.create_viewport(&d, &camera, crate::direct3d::Viewport::full(32, 32))?;
    node.add_visual(Visual::Mesh(mesh.clone()))?;
    let light = f.create_light(Default::default())?;
    root.add_light(&light)?;
    let mut r = Recorder::default();
    v.clear(&mut r, &root, 7)?;
    let count = Rc::new(Cell::new(0));
    let n = count.clone();
    d.on_update(move |_| {
        n.set(n.get() + 1);
        Ok(())
    })?;
    assert_eq!(v.render(&mut r, &root)?.triangles, 1);
    d.update()?;
    front.flip(None)?;
    let second = back.render_image()?.id();
    assert_ne!(first, second);
    let stats = v.render(&mut r, &root)?;
    assert_eq!(stats.reused, 1);
    assert_eq!(stats.transformed, 0);
    assert_eq!(r.draws[0].0, first);
    assert_eq!(r.draws[1].0, second);
    assert_eq!(r.clears, [first]);
    assert_eq!(r.prepared[0], r.prepared[1]);
    assert_eq!(count.get(), 1);
    let hit = v.pick(&root, 16., 16., 28)?.remove(0);
    assert_eq!(hit.frame, node);
    assert_eq!(hit.face, Some(mesh.face(0)?));
    assert_eq!(hit.uv, Some([0.; 2]));
    assert_eq!(hit.normal, Some([0., 0., -1.]));
    assert!(v.pick(&root, 0., 0., 0)?.is_empty());
    assert!(v.pick(&root, 32., 0., 0).is_err());
    let s = f.create_shadow(&mesh, &light, [0., 0., 1., -3.])?;
    node.add_visual(Visual::Shadow(s))?;
    assert_eq!(v.render(&mut r, &root)?.draws, 2);
    let hits = v.pick(&root, 16., 16., 0)?;
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1].point[2], 3.);
    Ok(())
}
#[test]
fn callbacks_clip_and_material_only_change() -> Result<()> {
    let f = Direct3DRMCreate()?;
    let d = f.create_device(64, 64)?;
    let root = f.create_frame(None)?;
    let v = f.create_viewport(&d, &root, crate::direct3d::Viewport::full(64, 64))?;
    let mesh = triangle(&f)?;
    let clipped = f.create_clipped_visual(&mesh)?;
    let plane = clipped.add_plane([1., 0., 0., 0.])?;
    let material = f.create_material(Default::default())?;
    root.set_appearance(
        Appearance {
            material: Some(material.clone()),
            texture: None,
        },
        true,
    )?;
    root.add_visual(Visual::Clipped(clipped.clone()))?;
    let mut r = Recorder::default();
    v.clear(&mut r, &root, 7)?;
    assert_eq!(v.render(&mut r, &root)?.triangles, 1);
    material.set_material(crate::direct3d::Material {
        diffuse: [0., 1., 0., 1.],
        ..Default::default()
    })?;
    assert_eq!(v.render(&mut r, &root)?.prepared_bytes, 0);
    clipped.replace_plane(plane, [1., 0., 0., -2.])?;
    assert_eq!(v.render(&mut r, &root)?.culled, 1);
    assert!(v.pick(&root, 32., 32., 0)?.is_empty());
    clipped.remove_plane(plane)?;
    let calls = Rc::new(Cell::new(0));
    let n = calls.clone();
    let u = f.create_user_visual(move |reason, frame, _| {
        n.set(n.get() + 1);
        if reason == VisualReason::CanSee {
            frame.remove_visual(&frame.visuals()[1])?
        }
        Ok(true)
    })?;
    root.add_visual(Visual::User(u))?;
    v.render(&mut r, &root)?;
    v.render(&mut r, &root)?;
    assert_eq!(calls.get(), 2);
    Ok(())
}
#[test]
fn keys_tick_in_set_order_then_call_snapshot() -> Result<()> {
    let f = Direct3DRMCreate()?;
    let parent = f.create_frame(None)?;
    let child = f.create_frame(Some(&parent))?;
    let animation = f.create_animation(Some(&child))?;
    let end = animation.add_key(2., KeyValue::Position([1.; 3]))?;
    let snapshot = animation.keys();
    assert_eq!(animation.add_key(2., KeyValue::Position([2.; 3]))?, end);
    assert_eq!(snapshot[0].value, KeyValue::Position([1.; 3]));
    animation.add_key(0., KeyValue::Position([0.; 3]))?;
    animation.add_key(0., KeyValue::Rotation(Quaternion { s: 1., v: [0.; 3] }))?;
    animation.add_key(2., KeyValue::Rotation(Quaternion { s: -1., v: [0.; 3] }))?;
    assert_eq!(
        animation.modify_key(Key {
            id: end,
            time: 3.,
            value: KeyValue::Scale([0.; 3])
        }),
        Err(Error::INCOMPATIBLE_KEY)
    );
    let set = f.create_animation_set()?;
    set.add(&animation)?;
    let order = Rc::new(RefCell::new(vec![]));
    for (frame, post, i) in [(&parent, false, 1), (&parent, true, 3), (&child, false, 2)] {
        let calls = order.clone();
        frame.on_move(post, move |frame, _| {
            if i == 1 {
                frame.remove_child(&frame.children()[0])?
            }
            if i == 2 {
                assert_eq!(frame.transform([0.; 3]), [1.; 3]);
            }
            calls.borrow_mut().push(i);
            Ok(())
        })?;
    }
    f.tick(1.)?;
    assert_eq!(*order.borrow(), [1, 2, 3]);
    animation.set_options(6)?;
    set.set_time(2.)?;
    assert_eq!(child.local_matrix(), IDENTITY);
    animation.delete_key(end)?;
    assert_eq!(animation.delete_key(end), Err(Error::NO_SUCH_KEY));
    Ok(())
}

const SCENE: &[u8] = br#"xof 0303txt 0032
template Extra {<58c1384c-3aed-11d1-a943-00a0c90f0a5e> DWORD marker;}
Extra Skip {8;}
Material Red {1;0;0;1;; 4; 0;0;0;; 0;0;0;;}
Frame Body {
 Frame Child {
  Mesh Tri {
   3; -1;-1;2;, 0;1;2;, 1;-1;2;; 1; 3;0,1,2;;
   MeshNormals {1;0;0;-1;;1;3;0,0,0;;}
   MeshTextureCoords {3;0;0;,0.5;1;,1;0;;}
   MeshMaterialList {1;1;0;;{Red}}
  }
 }
}
AnimationSet Steps {
 Animation Forward {
  {Child}
  AnimationKey {2;2;0;3;0,0,0;;,2;3;0,0,2;;;}
 }
}
"#;
#[test]
fn bounded_x_file_codecs_and_named_references() -> Result<()> {
    use xfile::*;
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[2])?;
    let scene = f.load_x(SCENE)?;
    assert_eq!(scene.templates, ["Extra"]);
    assert_eq!(scene.animations.len(), 1);
    let ray = |root: &Frame| root.ray_pick([0.; 3], [0., 0., 1.], 28);
    let hit = ray(&scene.root)?.remove(0);
    assert_eq!(hit.point, [0., 0., 2.]);
    assert_eq!(hit.uv, Some([0.5, 0.5]));
    assert_eq!(hit.color, Some([1., 0., 0., 1.]));
    scene.animations[0].set_time(1.)?;
    assert_eq!(ray(&scene.root)?[0].point, [0., 0., 3.]);
    for format in [Format::Text, Format::Binary, Format::Compressed] {
        let mut bytes = vec![];
        scene.root.save_x(format, 15, &mut bytes)?;
        let copy = f.load(
            Source::Stream(&mut bytes.as_slice()),
            Selection::Name("Body"),
            20,
            &mut (),
        )?;
        let hit = ray(&copy.root)?.remove(0);
        assert_eq!(hit.distance, 3.);
        assert_eq!(hit.normal, Some([0., 0., -1.]));
        assert_eq!(hit.color, Some([1., 0., 0., 1.]));
        let before = f.objects::<FrameData>().len();
        for len in [0, 10, 16, 21, bytes.len() - 3] {
            assert!(f.load_x(&bytes[..len]).is_err());
        }
        if format == Format::Compressed {
            bytes[24] = 0;
            assert!(f.load_x(&bytes).is_err());
        }
        assert_eq!(before, f.objects::<FrameData>().len());
    }
    let bad = String::from_utf8(SCENE.to_vec()).unwrap();
    for invalid in [
        bad.replace("{Child}", "{Missing}"),
        bad.replace("3;0,1,2", "3;0,1,9"),
        bad.replace("3; -1", "4294967295; -1"),
    ] {
        let count = f.objects::<MeshData>().len();
        assert!(matches!(f.load_x(invalid.as_bytes()), Err(Error::BAD_FILE)));
        assert_eq!(f.objects::<MeshData>().len(), count)
    }
    assert!(matches!(
        f.load(Source::Url("x"), Selection::All, 8, &mut ()),
        Err(Error::NO_INTERNET)
    ));
    Ok(())
}

fn pm_header() -> ProgressiveHeader {
    ProgressiveHeader {
        total_bytes: 256,
        base_bytes: 128,
        vertices: 4,
        faces: 2,
        bounds: Bounds {
            min: [-2.; 3],
            max: [2.; 3],
        },
    }
}
fn pm_split() -> VertexSplit {
    VertexSplit {
        from: 1,
        position: [1., 1., 2.],
        redirect: vec![0],
        added: vec![([0, 1, 3].map(Corner::new), Appearance::default())],
    }
}
#[test]
fn progressive_events_abort_reload_and_reversible_ranges() -> Result<()> {
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[1])?;
    let p = f.create_progressive_mesh()?;
    let m = triangle(&f)?;
    assert_eq!(p.create_mesh(), Err(Error::NOT_DONE_YET));
    let cancel = Rc::new(Cell::new(false));
    let flag = cancel.clone();
    let first = p.begin_load(pm_header(), move || flag.set(true))?;
    let events = Rc::new(RefCell::new(vec![]));
    let signal = events.clone();
    p.register_events(first, EventHandle(1), 3, 0, move |handle| {
        signal.borrow_mut().push(handle)
    })?;
    p.commit_base(first, &m)?;
    assert_eq!(p.load_status().flags, 21);
    p.abort(0)?;
    assert!(cancel.get());
    assert_eq!(p.load_status().error, Some(Error::LOAD_ABORTED));
    assert_eq!(p.create_mesh()?.face_count(), 1);
    let second = p.begin_load(pm_header(), || {})?;
    assert_eq!(
        p.complete(first, vec![pm_split()]),
        Err(Error::LOAD_ABORTED)
    );
    let signal = events.clone();
    p.register_events(second, EventHandle(2), 2, 0, move |handle| {
        signal.borrow_mut().push(handle)
    })?;
    p.commit_base(second, &m)?;
    let mut bad = pm_split();
    bad.redirect = vec![9];
    assert_eq!(p.complete(second, vec![bad]), Err(Error::BAD_PM_DATA));
    assert_eq!(p.counts()?, (3, 1));
    p.complete(second, vec![pm_split()])?;
    assert_eq!(p.load_status().flags, 29);
    assert_eq!(
        *events.borrow(),
        [EventHandle(1), EventHandle(1), EventHandle(2)]
    );
    assert_eq!(p.vertex_range()?, 3..=4);
    assert_eq!(p.face_range()?, 1..=2);
    let frozen = p.create_mesh()?;
    p.set_detail(1.)?;
    assert_eq!(p.counts()?, (4, 2));
    assert_eq!(p.take_changes()?.vertices, Some(3..4));
    assert_eq!(p.create_mesh()?.face(0)?.triangles(), [[0, 3, 2]]);
    assert_eq!(frozen.face(0)?.triangles(), [[0, 1, 2]]);
    p.set_face_detail(2)?;
    assert_eq!(p.take_changes()?, Changes::default());
    let copy = p.duplicate()?;
    p.set_vertex_detail(3)?;
    assert_eq!(p.create_mesh()?.face(0)?.triangles(), [[0, 1, 2]]);
    assert_eq!(copy.counts()?, (4, 2));
    let root = f.create_frame(None)?;
    root.add_visual(Visual::Progressive(p))?;
    assert_eq!(root.ray_pick([0.; 3], [0., 0., 1.], 0)?.len(), 1);
    Ok(())
}
#[test]
fn a_progressive_visual_waits_for_renderable_detail_and_skips_aborted_input() -> Result<()> {
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[1])?;
    let p = f.create_progressive_mesh()?;
    let root = f.create_frame(None)?;
    root.add_visual(Visual::Progressive(p.clone()))?;
    let first = p.begin_load(pm_header(), || {})?;
    let next = p.clone();
    p.register_events(first, EventHandle(1), 2, 0, move |_| {
        assert_eq!(next.load_status().error, Some(Error::LOAD_ABORTED));
        next.begin_load(pm_header(), || {}).unwrap();
    })?;
    p.register_events(first, EventHandle(2), 2, 0, move |_| {
        panic!("terminal notification from an obsolete generation")
    })?;
    p.abort(0)?;
    assert_eq!(p.load_status().flags, 1);
    p.abort(0)?;
    assert!(root.scene(1)?.geometry.is_empty());
    p.set_min_render_detail(1.)?;
    let generation = p.begin_load(pm_header(), || {})?;
    p.commit_base(generation, &triangle(&f)?)?;
    assert_eq!(p.vertex_range()?, 3..=4);
    assert_eq!(p.face_range()?, 1..=2);
    assert!(root.scene(1)?.geometry.is_empty());
    p.abort(0)?;
    assert_eq!(root.scene(1)?.geometry.len(), 1);
    assert_eq!(p.vertex_range()?, 3..=3);
    Ok(())
}

#[test]
fn stale_progressive_notifications_stop_at_reentry() -> Result<()> {
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[1])?;
    let p = f.create_progressive_mesh()?;
    let m = triangle(&f)?;
    let first = p.begin_load(pm_header(), || {})?;
    let q = p.clone();
    p.register_events(first, EventHandle(1), 1, 0, move |_| {
        q.abort(0).unwrap();
        q.begin_load(pm_header(), || {}).unwrap();
    })?;
    p.register_events(first, EventHandle(2), 1, 0, move |_| {
        panic!("superseded event")
    })?;
    p.commit_base(first, &m)?;
    assert_eq!(p.load_status().flags, 1);
    assert_eq!(
        p.complete(first, vec![pm_split()]),
        Err(Error::LOAD_ABORTED)
    );
    Ok(())
}

#[test]
fn edit_in_one_mesh_block_keeps_other_resident_geometry() -> Result<()> {
    let f = Direct3DRMCreate()?;
    let root = f.create_frame(None)?;
    let mesh = f.create_mesh_builder()?;
    for _ in 0..300 {
        let i = mesh.add_vertices(&[[-1., -1., 2.], [0., 1., 2.], [1., -1., 2.]])?;
        mesh.add_face(&[i, i + 1, i + 2].map(Corner::new), Appearance::default())?;
    }
    root.add_visual(Visual::Mesh(mesh.clone()))?;
    let v = f.create_viewport(
        &f.create_device(64, 64)?,
        &root,
        crate::direct3d::Viewport::full(64, 64),
    )?;
    let r = &mut Recorder::default();
    let before = v.render(r, &root)?;
    assert_eq!(before.triangles, 300);
    assert_eq!(v.render(r, &root)?.prepared_bytes, 0);
    mesh.set_vertices(899, &[[0.75, -1., 2.]])?;
    let changed = v.render(r, &root)?;
    assert_eq!(changed.reused, 1);
    assert!(changed.prepared_bytes > 0 && changed.prepared_bytes < before.prepared_bytes / 2);
    assert_eq!(r.prepared[0], r.prepared[4]);
    assert_ne!(r.prepared[1], r.prepared[5]);
    Ok(())
}

#[test]
fn user_visuals_keep_their_insertion_order_around_geometry() -> Result<()> {
    let factory = Direct3DRMCreate()?;
    let frame = factory.create_frame(None)?;
    let user = || factory.create_user_visual(|_, _, _| Ok(true));
    let first = user()?;
    let second = user()?;
    let last = user()?;
    let mesh = triangle(&factory)?;
    frame.add_visual(Visual::User(first.clone()))?;
    frame.add_visual(Visual::User(second.clone()))?;
    frame.add_visual(Visual::Mesh(mesh.clone()))?;
    frame.add_visual(Visual::User(last.clone()))?;
    let scene = frame.scene(1)?;
    frame.remove_visual(&Visual::User(second.clone()))?;
    let order = scene
        .items()
        .map(|item| match item {
            Item::User(_, callback) => callback.id(),
            Item::Geometry(g) => g.mesh.id(),
        })
        .collect::<Vec<_>>();
    assert_eq!(order, [first.id(), second.id(), mesh.id(), last.id()]);
    assert_eq!(scene.geometry.len(), 1);
    assert_eq!(frame.scene(1)?.callbacks.len(), 2);
    Ok(())
}

mod guest;
