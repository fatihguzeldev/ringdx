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
