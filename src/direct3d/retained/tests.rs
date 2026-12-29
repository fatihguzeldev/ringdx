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
