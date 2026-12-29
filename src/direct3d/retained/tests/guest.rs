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
fn guest_x_sources_render_two_storage_generations_through_immediate2() -> Result<()> {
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
        for mode in [0, 1, 2, 4] {
            let mut r = Recorder::default();
            let first = back.render_image()?.id();
            draw_file(&mut r, &front, &back, bytes, width, mode)?;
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
