use super::*;
use crate::directdraw::{Access, AdapterSelector, DisplaySession, IID_DIRECTDRAW7};

fn debug_factory() -> DirectDraw {
    let dd = DisplaySession::default()
        .with_debug_runtime7()
        .create_ex(AdapterSelector::Default, IID_DIRECTDRAW7, 0)
        .unwrap();
    dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
        .unwrap();
    dd
}

fn info<const N: usize>(d: &mut Device, id: u32) -> [u32; N] {
    let mut output = [0xcdu8; 64];
    let identity = d.id();
    let view = d.immediate7().unwrap();
    assert_eq!(view.identity(), identity);
    let end = 7 + 4 * N;
    assert_eq!(
        view.get_info(id, &mut output[7..end - 1]),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    assert_eq!(output, [0xcd; 64]);
    assert_eq!(view.get_info(id, &mut output[7..end]), Ok(true));
    assert_eq!(&output[..7], &[0xcd; 7]);
    assert!(output[end..].iter().all(|&b| b == 0xcd));
    let exact = output;
    output.fill(0xcd);
    assert_eq!(view.get_info(id, &mut output[7..]), Ok(true));
    assert_eq!(output, exact);
    std::array::from_fn(|i| u32::from_le_bytes(output[7 + 4 * i..11 + 4 * i].try_into().unwrap()))
}

#[test]
fn debug_info_distinguishes_loads_locks_dcs_and_texture_lifetime() {
    let dd = debug_factory();
    let mut device7 = device(&dd, Version::V7);
    assert_eq!(info(&mut device7, 3), [0; 10]);
    let desc = SurfaceDesc {
        managed: true,
        mip_levels: 2,
        ..SurfaceDesc::texture(4, 4, PixelFormat::Xrgb8888)
    };
    let a = dd.create_surface(desc).unwrap();
    let b = dd.create_surface(desc).unwrap();
    let level = b.mip_level(1).unwrap();
    let mut renderer = Recorder::default();
    device7.load(&mut renderer, &b, None, &a, None, 0).unwrap();
    assert!(
        device7
            .load(&mut renderer, &level, None, &a, None, 0)
            .is_err()
    );
    assert!(device7.set_texture(8, Some(&a)).is_err());
    device7.set_texture(0, Some(&a)).unwrap();
    let lock = a.lock(None, Access::Read).unwrap();
    assert!(a.acquire_dc(23).is_err());
    assert!(a.lock(None, Access::Read).is_err());
    lock.unlock().unwrap();
    a.acquire_dc(42).unwrap().release().unwrap();
    a.set_priority(8).unwrap();
    assert!(level.set_priority(7).is_err());
    b.set_lod(1).unwrap();
    drop(b);
    drop(a);
    assert_eq!(info(&mut device7, 3), [1, 80, 0, 1, 2, 0, 1, 1, 1, 1]);
    assert_eq!(info(&mut device7, 1), [0, 0, 0, 0, 0, 0, 0, 0, 2, 160, 0]);
    drop(level);
    device7.set_texture(0, None).unwrap();
    assert_eq!(info(&mut device7, 3), [1, 80, 0, 2, 2, 2, 1, 1, 1, 1]);
    assert_eq!(info(&mut device7, 2), [0; 11]);
    let mut untouched = [0xcd; 48];
    assert_eq!(
        device7.get_info(4, &mut untouched),
        Err(Direct3dError::UNSUPPORTED)
    );
    assert_eq!(
        device(&dd, Version::V3).get_info(1, &mut untouched),
        Err(Direct3dError::NO_INTERFACE)
    );
    assert_eq!(untouched, [0xcd; 48]);
}

#[test]
fn debug_manager_tracks_real_residency_and_only_completed_draws() {
    let dd = debug_factory();
    let mut d = device(&dd, Version::V7);
    let texture = dd
        .create_surface(SurfaceDesc {
            managed: true,
            ..SurfaceDesc::texture(2, 2, PixelFormat::Xrgb8888)
        })
        .unwrap();
    let alias = dd.duplicate_surface(&texture).unwrap();
    let img = texture.backing_image().unwrap();
    let draw = |d: &mut Device| {
        d.draw_primitive(
            &mut Recorder::default(),
            Primitive::Triangles,
            FVF_TLVERTEX,
            &triangle(),
            3,
            None,
        )
    };
    d.set_texture(0, Some(&texture)).unwrap();
    assert_eq!(draw(&mut d), Err(Direct3dError::NOT_IN_SCENE));
    d.begin_scene().unwrap();
    let resident = img.reserve_video_memory().unwrap().unwrap();
    img.record_upload(16);
    let pin = alias
        .backing_image()
        .unwrap()
        .reserve_video_memory()
        .unwrap()
        .unwrap();
    draw(&mut d).unwrap();
    d.set_texture(0, Some(&alias)).unwrap();
    draw(&mut d).unwrap();
    drop(resident);
    d.end_scene().unwrap();
    let first = [0, 16, 0, 1, 1, 1, 1, 16, 1, 16, 0];
    assert_eq!(info(&mut d, 1), first);
    assert_eq!(info(&mut d, 2), first);
    d.begin_scene().unwrap();
    draw(&mut d).unwrap();
    alias.set_priority(123).unwrap();
    drop(pin);
    let again = img.reserve_video_memory().unwrap().unwrap();
    img.record_upload(4);
    d.end_scene().unwrap();
    assert_eq!(info(&mut d, 1), [1, 4, 1, 1, 1, 1, 1, 16, 1, 16, 123]);
    d.begin_scene().unwrap();
    d.end_scene().unwrap();
    assert_eq!(info(&mut d, 1), [0, 0, 0, 0, 0, 0, 1, 16, 1, 16, 123]);
    drop(again);
    d.set_texture(0, None).unwrap();
    drop(texture);
    drop(alias);
    assert_eq!(info(&mut d, 2), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 123]);
}

#[test]
fn debug_preload_retries_one_cube_without_inflating_logical_counts() {
    use crate::directdraw::CubeFace;
    use crate::graphics::{Image, VideoReservation};
    #[derive(Default)]
    struct Upload(Vec<VideoReservation>, bool);
    impl Renderer for Upload {
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn preload(&mut self, image: &Image) -> std::result::Result<(), RenderError> {
            if self.0.len() == 1 && !std::mem::replace(&mut self.1, true) {
                return Err(RenderError::WouldBlock);
            }
            self.0.push(image.reserve_video_memory().unwrap().unwrap());
            Ok(())
        }
    }
    let dd = debug_factory();
    let mut d = device(&dd, Version::V7);
    let mask = CubeFace::PositiveX.caps() | CubeFace::NegativeY.caps();
    let cube = dd
        .create_surface(SurfaceDesc {
            managed: true,
            mip_levels: 2,
            ..SurfaceDesc::cube_texture(4, PixelFormat::Argb8888, mask)
        })
        .unwrap();
    let mut uploads = Upload::default();
    assert_eq!(
        d.preload(&mut uploads, &cube),
        Err(RenderError::WouldBlock.into())
    );
    assert_eq!(info(&mut d, 3), [0, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
    assert_eq!(info(&mut d, 1), [0, 0, 0, 1, 0, 0, 1, 64, 1, 160, 0]);
    d.preload(&mut uploads, &cube).unwrap();
    assert_eq!(uploads.0.len(), 4);
    assert_eq!(info(&mut d, 3), [0, 0, 1, 0, 1, 0, 0, 0, 0, 0]);
    assert_eq!(info(&mut d, 1), [0, 0, 0, 1, 0, 0, 1, 160, 1, 160, 0]);
    drop(uploads.0.pop());
    assert_eq!(info(&mut d, 2), [0, 0, 0, 1, 0, 0, 1, 144, 1, 160, 0]);
    drop(cube);
    assert_eq!(info(&mut d, 3), [0, 0, 1, 0, 1, 1, 0, 0, 0, 0]);
    drop(uploads);
    assert_eq!(info(&mut d, 1), [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn runtime_choice_survives_com_activation_and_keeps_retail_isolated() {
    let retail = DisplaySession::default();
    let debug = retail.clone().with_debug_runtime7();
    let activated = debug
        .class_factory(directdraw::CLSID_DIRECTDRAW7)
        .unwrap()
        .create_instance(IID_DIRECTDRAW7, 0)
        .unwrap();
    activated.initialize_draw(AdapterSelector::Default).unwrap();
    let dd = activated.draw().unwrap();
    let other = retail
        .create_ex(AdapterSelector::Default, IID_DIRECTDRAW7, 0)
        .unwrap();
    for factory in [&dd, &other] {
        factory
            .set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
    }
    let mut d = device(&dd, Version::V7);
    let mut out = [0xcd; 48];
    assert_eq!(
        device(&other, Version::V7)
            .immediate7()
            .unwrap()
            .get_info(3, &mut out),
        Ok(false)
    );
    d.begin_scene().unwrap();
    assert_eq!(
        d.get_info(1, &mut out),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    assert_eq!(out, [0xcd; 48]);
    d.end_scene().unwrap();
    assert_eq!(info(&mut d, 3), [0; 10]);
}
