use super::{Class, Recorder, Version, abi};
use crate as ringdx;
include!("../../../../tests/support/retained_host.rs");

#[test]
fn frame_views_keep_identity_and_children_on_failed_publication() -> Result<()> {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let p = abi::Process::default();
        let mut r = Recorder::default();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
            call!($this,$slot,&[$($args,)*64])?;
            h.pointer(64)
        }}}
        p.direct3drm_create(&mut h, 64)?;
        let old = h.pointer(64);
        h.memory[80..96].copy_from_slice(&[
            0x83, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0x00, 0, 0xc0, 0x78, 0x1b,
            0xc3,
        ]);
        let factory = get!(old, 0, 80);
        assert_eq!(h.interface(factory)?.version, Version::V3);
        h.memory[80..96].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
        assert_eq!(get!(factory, 0, 80), old);
        assert_eq!(call!(old, 2, &[])?, 2);
        let root = get!(factory, 4, 0);
        let root_view = h.interface(root)?;
        assert_eq!(root_view.signature(60).unwrap().float_mask, 14);
        assert_eq!(root_view.signature(29).unwrap().arguments, 2);
        assert!(root_view.signature(89).is_none());
        assert_eq!(call!(factory, 4, &[root, 4095]), Err(Error::BAD_VALUE));
        let first = get!(factory, 4, root);
        let snapshot = get!(root, 19,);
        assert_eq!(call!(snapshot, 3, &[])?, 1);
        let v1 = get!(snapshot, 4, 0);
        assert_eq!(h.interface(v1)?.object, h.interface(first)?.object);
        assert_eq!(h.interface(v1)?.version, Version::V1);
        assert_eq!(get!(first, 0, 80), v1);
        assert_eq!(get!(first, 23,), root);
        assert_eq!(call!(first, 11, &[root]), Err(Error::BAD_OBJECT));
        p.direct3drm_create(&mut h, 64)?;
        let foreign = h.pointer(64);
        assert_eq!(call!(foreign, 4, &[root, 64]), Err(Error::BAD_OBJECT));
        assert_eq!(h.pointer(64), foreign);
        assert_eq!(call!(foreign, 2, &[])?, 0);
        let ux = 2f32.to_bits() as u64;
        call!(root, 15, &[0, ux, 0, 0])?;
        call!(first, 60, &[root, 0, ux, 0])?;
        call!(v1, 68, &[128, 128])?;
        assert_eq!(
            &h.memory[128..140],
            [2f32, 2., 0.].map(f32::to_le_bytes).as_flattened()
        );
        call!(first, 33, &[128, 128])?;
        assert_eq!(&h.memory[128..140], &[0; 12]);
        call!(first, 81, &[root, 2, 128, 128])?;
        assert_eq!(
            &h.memory[128..152],
            [0f32, 2., 0., 0., 2., 0.]
                .map(f32::to_le_bytes)
                .as_flattened()
        );
        h.memory[96..100].copy_from_slice(b"arm\0");
        call!(first, 8, &[96])?;
        let named = get!(factory, 31, 96);
        assert_eq!(h.interface(named)?.class, Class::Object);
        call!(named, 6, &[0x1234])?;
        assert_eq!(call!(first, 7, &[])?, 0x1234);
        call!(first, 9, &[112, 0])?;
        assert_eq!(h.memory[112], 4);
        call!(v1, 9, &[112, 116])?;
        assert_eq!(&h.memory[116..120], b"arm\0");
        h.memory[80..96].copy_from_slice(&root_view.iid());
        let clone = get!(first, 3, 0, 80);
        assert_ne!(h.interface(clone)?.object, h.interface(first)?.object);
        assert_eq!(get!(clone, 23,), 0);
        assert_eq!(call!(clone, 2, &[])?, 0);
        assert_eq!(call!(clone, 7, &[]), Err(Error::BAD_OBJECT));
        assert_eq!(call!(root, 2, &[])?, 1);
        assert_eq!(call!(root, 2, &[])?, 0);
        assert_eq!(get!(first, 23,), 0);
        assert_eq!(call!(snapshot, 3, &[])?, 1);
        for obj in [named, v1, v1, first, snapshot, factory, old] {
            call!(obj, 2, &[])?;
        }
        assert!(h.views.iter().all(Option::is_none));
    }
    Ok(())
}

#[test]
fn guest_builders_and_x_sources_render_two_storage_generations_through_immediate2() -> Result<()> {
    use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc, Version as V};
    use crate::graphics::PixelFormat;
    let dd = DirectDraw::new(V::V7);
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })?;
    let front = dd.create_surface(SurfaceDesc::flip_chain(32, 32, PixelFormat::Argb8888, 1))?;
    let back = front.back_buffer(0)?;
    let bytes = b"xof 0303txt 0032\nFrame Node { Mesh M { 3;-1;-1;2;,0;1;2;,1;-1;2;;1;3;0,1,2;;
    MeshNormals { 3;0;0;-1;,0;0;-1;,0;0;-1;;1;3;0,1,2;; }
    MeshTextureCoords { 3;0;0;,0.5;1;,1;0;; }
    MeshMaterialList {1;1;0;; Material Red {1;0;0;1;;1;0;0;0;;0;0;0;;} }
    } }";
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for mode in [None, Some(0), Some(1), Some(2), Some(4)] {
            let mut r = Recorder::default();
            let first = back.render_image()?.id();
            draw_scene(&mut r, &front, &back, bytes, width, mode)?;
            let second = back.render_image()?.id();
            assert_ne!(first, second);
            assert_eq!(r.clears, [first, second]);
            assert_eq!(
                r.draws.iter().map(|d| d.0).collect::<Vec<_>>(),
                [first, second]
            );
        }
    }
    Ok(())
}

#[test]
fn animated_guest_keeps_client_cookie_and_callback_order_through_reentry() -> Result<()> {
    use std::{cell::Cell, rc::Rc};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let p = abi::Process::default();
        let mut r = Recorder::default();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
            call!($this,$slot,&[$($args,)*64])?;
            h.pointer(64)
        }}}
        p.direct3drm_create(&mut h, 64)?;
        let old = h.pointer(64);
        h.memory[80..96].copy_from_slice(&[
            0x83, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0, 0, 0xc0, 0x78, 0x1b,
            0xc3,
        ]);
        let factory = get!(old, 0, 80);
        let root = get!(factory, 4, 0);
        let frame = get!(factory, 4, root);
        let anim = get!(factory, 8,);
        let set = get!(factory, 9,);
        h.memory[80..96].copy_from_slice(&[
            0x7c, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0, 0, 0xc0, 0x78, 0x1b,
            0xc3,
        ]);
        let object = get!(frame, 0, 80);
        call!(factory, 36, &[80, 96])?;
        let client = u32::from_le_bytes(h.memory[96..100].try_into().unwrap()) as u64;
        let cookie = match width {
            PointerWidth::Bits32 => 0xcafe0001,
            PointerWidth::Bits64 => 0xfedcba98cafe0001,
        };
        call!(object, 9, &[client, cookie, 0])?;
        call!(object, 6, &[client, 112])?;
        assert_eq!(h.pointer(112), cookie);
        call!(factory, 37, &[client])?;
        assert_eq!(
            call!(object, 6, &[client, 112]),
            Err(Error::CLIENT_NOT_REGISTERED)
        );
        assert_eq!(h.pointer(112), cookie);
        let one = 1f32.to_bits() as u64;
        let two = 2f32.to_bits() as u64;
        call!(anim, 16, &[frame])?;
        call!(set, 11, &[anim])?;
        for (time, x) in [(0, 0), (two, one), (two, two)] {
            call!(anim, 13, &[time, x, 0, 0])?;
        }
        call!(anim, 23, &[0, two, 128, 0])?;
        assert_eq!(h.memory[128], 2);
        call!(anim, 23, &[0, two, 128, 144])?;
        assert_eq!(h.memory[180], 3);
        assert_eq!(&h.memory[192..196], &2f32.to_le_bytes());
        let moves = Rc::new(Cell::new(0));
        let counter = moves.clone();
        h.movement = Some(Rc::new(move |node, dt| {
            assert_eq!(dt, 1.);
            assert_eq!(node.transform([0.; 3]), [1., 0., 0.]);
            node.parent().unwrap().remove_child(node)?;
            node.set_app_data(123);
            counter.set(counter.get() + 1);
            Ok(())
        }));
        let gone = Rc::new(Cell::new(None));
        let count = gone.clone();
        h.destroyed = Some(Box::new(move |id, data| count.set(Some((id, data)))));
        let id = h.interface(frame)?.object;
        call!(frame, 13, &[640, 672, 1])?;
        call!(object, 3, &[656, 688])?;
        call!(factory, 34, &[one])?;
        assert_eq!(moves.get(), 1);
        assert_eq!(get!(frame, 23,), 0);
        call!(frame, 39, &[640, 672])?;
        call!(factory, 34, &[one])?;
        assert_eq!(moves.get(), 1);
        for o in [frame, object, anim, root] {
            call!(o, 2, &[])?;
        }
        assert!(gone.get().is_none());
        call!(set, 2, &[])?;
        assert_eq!(gone.get(), Some((id, 123)));
        for o in [factory, old] {
            call!(o, 2, &[])?;
        }
        assert!(h.views.iter().all(Option::is_none));
    }
    Ok(())
}
mod progressive;

#[test]
fn viewport_vectors_use_homogeneous_coordinates_and_stage_overlaps() -> Result<()> {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let p = abi::Process::default();
        let mut r = Recorder::default();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
            call!($this,$slot,&[$($args,)*64])?;
            h.pointer(64)
        }}}
        p.direct3drm_create(&mut h, 64)?;
        let old = h.pointer(64);
        h.memory[80..96].copy_from_slice(&[
            0x83, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0, 0, 0xc0, 0x78, 0x1b,
            0xc3,
        ]);
        let f = get!(old, 0, 80);
        let d = get!(f, 14, 100, 72);
        let c = get!(f, 4, 0);
        let v = get!(f, 20, d, c, 8, 6, 64, 32);
        let read = |h: &Guest, i: usize| f32::from_le_bytes(h.memory[i..i + 4].try_into().unwrap());
        call!(v, 39, &[0, 0, 0])?;
        for kind in 0..4 {
            call!(v, 19, &[kind])?;
            assert_eq!(call!(v, 37, &[])?, kind);
            let z = if kind >= 2 { -2f32 } else { 2. };
            let values = [0., 0., z, 1., -1., z];
            h.memory[100..124].copy_from_slice(values.map(f32::to_le_bytes).as_flattened());
            call!(v, 20, &[160, 100])?;
            call!(v, 39, &[2, 104, 100])?;
            assert_eq!(&h.memory[104..120], &h.memory[160..176]);
            let w = if kind % 2 == 0 { 2. } else { 1. };
            assert_eq!(
                [read(&h, 104), read(&h, 108), read(&h, 116)],
                [40. * w, 22. * w, w]
            );
            assert_eq!(
                [read(&h, 120), read(&h, 124)],
                [40. * w + 16., 22. * w + 16.]
            );
            call!(v, 40, &[2, 104, 104])?;
            for (i, value) in values.into_iter().enumerate() {
                assert!((read(&h, 104 + i * 4) - value).abs() < 1e-4);
            }
        }
        h.memory[116..120].copy_from_slice(&f32::NAN.to_le_bytes());
        h.memory[200..232].fill(0xa5);
        assert!(call!(v, 39, &[2, 200, 104]).is_err());
        assert_eq!(&h.memory[200..232], &[0xa5; 32]);
        for o in [v, c, d, f, old] {
            call!(o, 2, &[])?;
        }
    }
    Ok(())
}

#[test]
fn device3_preference_and_state_notifications_share_immediate2() -> Result<()> {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let p = abi::Process::default();
        let mut r = Recorder::default();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        p.direct3drm_create(&mut h, 64)?;
        let old = h.pointer(64);
        h.memory[80..96].copy_from_slice(&[
            0x83, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0, 0, 0xc0, 0x78, 0x1b,
            0xc3,
        ]);
        call!(old, 0, &[80, 64])?;
        let factory = h.pointer(64);
        call!(factory, 14, &[32, 32, 64])?;
        let d = h.pointer(64);
        call!(d, 38, &[64])?;
        let im = h.immediate.clone().unwrap();
        h.memory[126..162].fill(0xa5);
        assert_eq!(
            call!(d, 39, &[0x400, 1, 128]),
            Err(Error::TEXTURE_FORMAT_NOT_FOUND)
        );
        assert_eq!(call!(d, 39, &[0, 3, 128]), Err(Error::BAD_VALUE));
        assert_eq!(&h.memory[126..162], &[0xa5; 36]);
        call!(d, 39, &[0x100, 9, 128])?;
        let expected = [32u32, 0x41, 0, 32, 0xff0000, 0xff00, 0xff, 0xff000000];
        assert_eq!(
            &h.memory[128..160],
            expected.map(u32::to_le_bytes).as_flattened()
        );
        assert_eq!([h.memory[127], h.memory[160]], [0xa5; 2]);
        call!(d, 39, &[0x800, 4, 128])?;
        assert_eq!(h.memory[132], 0x60);
        call!(d, 42, &[32, 22, 128])?;
        assert_eq!(h.memory[128], 2);
        call!(d, 43, &[32, 0, 4])?;
        call!(d, 42, &[32, 22, 128])?;
        assert_eq!(h.memory[128], 4);
        call!(d, 40, &[22, 2, 0])?;
        assert_eq!(im.borrow().render_state(22).unwrap(), 2);
        im.borrow_mut().set_render_state(22, 1).unwrap();
        call!(d, 40, &[22, 2, 0])?;
        assert_eq!(im.borrow().render_state(22).unwrap(), 1);
        call!(d, 40, &[22, 1, 1])?;
        call!(d, 40, &[22, 2, 0])?;
        assert_eq!(im.borrow().render_state(22).unwrap(), 2);
        call!(d, 41, &[2, 0xff801234, 1])?;
        assert_ne!(im.borrow().light_state(2).unwrap(), 0xff801234);
        call!(d, 41, &[2, 0xff801234, 0])?;
        assert_eq!(im.borrow().light_state(2).unwrap(), 0xff801234);
        assert_eq!(call!(d, 41, &[9, 1, 1]), Err(Error::BAD_VALUE));
        assert_eq!(call!(d, 43, &[64, 2, 6]), Err(Error::BAD_VALUE));
        assert_eq!(call!(d, 42, &[32, 42, 128]), Err(Error::BAD_VALUE));
        assert_eq!(h.memory[128], 4);
        for o in [d, factory, old] {
            call!(o, 2, &[])?;
        }
    }
    Ok(())
}
mod texture;

#[test]
fn v2_guests_share_device_views_and_render_user_visuals_without_holding_a_borrow() -> Result<()> {
    use super::VisualReason;
    use std::{cell::RefCell, rc::Rc};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let p = abi::Process::default();
        let mut r = Recorder::default();
        macro_rules! call {
            ($this:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, &mut r, $this, $slot, $args)
            };
        }
        macro_rules! get {($this:expr,$slot:expr,$($args:expr),*)=>{{
            call!($this,$slot,&[$($args,)*64])?;
            h.pointer(64)
        }}}
        p.direct3drm_create(&mut h, 64)?;
        let old = h.pointer(64);
        h.memory[80..96].copy_from_slice(&[
            0xc8, 0xec, 0x16, 0x45, 0x20, 0x8f, 0xd0, 0x11, 0x9b, 0x6d, 0, 0, 0xc0, 0x78, 0x1b,
            0xc3,
        ]);
        let f = get!(old, 0, 80);
        let d = get!(f, 14, 32, 32);
        let im = get!(d, 38,);
        let device = get!(f, 16, 544, im);
        let root = get!(f, 4, 0);
        let camera = get!(f, 4, root);
        for o in [d, device, root, camera] {
            assert_eq!(h.interface(o)?.version, Version::V2);
        }
        let view = get!(f, 20, device, camera, 0, 0, 32, 32);
        let v1 = get!(view, 26,);
        assert_eq!(h.interface(v1)?.version, Version::V1);
        assert_eq!(h.interface(v1)?.object, h.interface(device)?.object);
        assert_eq!(get!(device, 38,), im);
        h.memory[128..152].copy_from_slice(
            [-1f32, -2., -3., 1., 2., 3.]
                .map(f32::to_le_bytes)
                .as_flattened(),
        );
        call!(root, 76, &[128])?;
        call!(root, 70, &[160])?;
        assert_eq!(&h.memory[128..152], &h.memory[160..184]);
        let events = Rc::new(RefCell::new(Vec::new()));
        let observed = events.clone();
        h.visual = Some(Rc::new(move |id, reason, d, v| {
            assert_eq!(d.version(), Version::V1);
            assert_eq!(d.id(), v.device().id());
            assert!(d.immediate().try_borrow_mut().is_ok());
            let mut log = observed.borrow_mut();
            log.push((id, reason));
            Ok(log.len() != 1)
        }));
        let visual = get!(f, 22, 704, 720);
        let id = h.interface(visual)?.object;
        call!(root, 18, &[visual])?;
        call!(visual, 2, &[])?;
        call!(view, 13, &[root])?;
        call!(view, 13, &[root])?;
        assert_eq!(
            &*events.borrow(),
            &[
                (id, VisualReason::CanSee),
                (id, VisualReason::CanSee),
                (id, VisualReason::Render)
            ]
        );
        for o in [view, v1, camera, root, device, d, f, old] {
            call!(o, 2, &[])?;
        }
        assert!(h.views.iter().all(Option::is_none));
    }
    Ok(())
}
