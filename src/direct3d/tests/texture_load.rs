use super::*;
use crate::graphics::{Image, WeakImage};

#[test]
fn execute_forwards_keys_across_loads_and_retries_the_exact_gpu_backing() {
    struct GpuCopy {
        dest: u64,
        copies: usize,
        coverage: Vec<Option<Vec<u8>>>,
        mask: Option<WeakImage>,
    }
    impl Renderer for GpuCopy {
        fn draw(&mut self, draw: Draw<'_>) -> std::result::Result<(), RenderError> {
            let stage = &draw.stages[0];
            assert_eq!(stage.program.color_key, stage.coverage.is_some());
            self.coverage.push(stage.coverage.map(|mask| {
                self.mask = Some(mask.downgrade());
                mask.try_read(|bytes| bytes[..8].to_vec()).unwrap()
            }));
            Ok(())
        }
        fn copy_rect(
            &mut self,
            source: &Image,
            _: Rect,
            dest: &Image,
            _: u32,
            _: u32,
        ) -> std::result::Result<(), RenderError> {
            self.copies += 1;
            if dest.id() != self.dest {
                return Err(RenderError::Unsupported);
            }
            // Preserve the copied native X bits as the real GPU transfer does.
            source
                .try_read(|src| dest.try_write(|dst| dst.copy_from_slice(src)).unwrap())
                .unwrap();
            dest.mark_gpu_write();
            Ok(())
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }
    let dd = factory();
    let make = || {
        dd.create_surface(SurfaceDesc::texture(2, 1, PixelFormat::Xrgb8888))
            .unwrap()
    };
    let (source, middle, dest) = (make(), make(), make());
    source
        .set_color_key(true, Some((0x1112_3456, 0x1112_3456)))
        .unwrap();
    source
        .texture_image()
        .unwrap()
        .try_write(|bytes| {
            bytes[..8].copy_from_slice(&[0x56, 0x34, 0x12, 0x11, 0x56, 0x34, 0x12, 0x22])
        })
        .unwrap();
    middle.set_color_key(false, Some((50, 70))).unwrap();
    let mut d = device(&dd, Version::V1);
    let vp = ViewportObject::new(Viewport::full(32, 32)).unwrap();
    d.add_viewport(&vp).unwrap();
    let a = d.register_texture(&source).unwrap();
    let b = d.register_texture(&middle).unwrap();
    let c = d.register_texture(&dest).unwrap();
    d.set_render_state(1, c).unwrap();
    d.set_render_state(41, 1).unwrap();
    let point = [1, 4, 1, 0, 1, 0, 0, 0];
    let mut ops = point.to_vec();
    ops.extend([10, 8, 2, 0]);
    for handle in [b, a, c, b] {
        ops.extend(handle.to_le_bytes());
    }
    ops.extend(point);
    ops.extend([11, 0, 0, 0]);
    let mut buffer = execute_buffer(&ops);
    let mut r = GpuCopy {
        dest: dest.texture_image().unwrap().id(),
        copies: 0,
        coverage: Vec::new(),
        mask: None,
    };
    d.begin_scene().unwrap();
    assert_eq!(
        d.execute(&mut r, &mut buffer, &vp),
        Err(RenderError::WouldBlock.into())
    );
    assert_eq!(r.coverage, [None]);
    assert_eq!(dest.color_key(true), source.color_key(true));
    assert_eq!(dest.color_key(false), Ok((50, 70)));

    let image = d.take_texture_readback().unwrap();
    assert_eq!(image.id(), r.dest);
    assert!(image.accept_readback(
        image.revision(),
        vec![0x56, 0x34, 0x12, 0xff, 0x56, 0x34, 0x12, 0xff]
    ));
    d.execute(&mut r, &mut buffer, &vp).unwrap();
    assert_eq!(r.copies, 2);
    assert_eq!(
        r.coverage,
        [None, Some(vec![0, 0, 0, 0, 255, 255, 255, 255])]
    );
    assert!(d.take_texture_readback().is_none());
    let mask = r.mask.unwrap();
    assert!(mask.upgrade().is_some());
    d.set_render_state(1, 0).unwrap();
    assert!(mask.upgrade().is_none());
}

#[test]
fn device7_load_selects_cube_faces_and_validates_before_the_first_copy() {
    use crate::directdraw::CubeFace::{NegativeY, PositiveX};

    #[derive(Default)]
    struct Uploads(Vec<u64>);
    impl Renderer for Uploads {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn preload(&mut self, image: &Image) -> std::result::Result<(), RenderError> {
            self.0.push(image.id());
            Ok(())
        }
    }
    let dd = factory();
    let d = device(&dd, Version::V7);
    let cube = |faces| {
        let mut desc = SurfaceDesc::cube_texture(4, PixelFormat::Argb8888, faces);
        desc.mip_levels = 3;
        dd.create_surface(desc).unwrap()
    };
    let mask = PositiveX.caps() | NegativeY.caps();
    let src = cube(mask);
    let dst = cube(mask);
    let partial = cube(PositiveX.caps());
    let mut r = Uploads::default();
    let mut expected_uploads = Vec::new();
    for (f, face) in src.cube_faces() {
        for n in 0..3 {
            let image = face.mip_level(n).unwrap().texture_image().unwrap();
            expected_uploads.push(image.id());
            let color = if f == PositiveX { 1 } else { 11 } + n as u8;
            image.try_write(|pixels| pixels.fill(color)).unwrap();
        }
    }
    d.preload(&mut r, &src.cube_face(NegativeY).unwrap())
        .unwrap();
    assert_eq!(r.0, expected_uploads);
    d.load(&mut r, &dst, None, &src, None, 0).unwrap();
    let word = |surface: &Surface, face, level| {
        surface
            .cube_face(face)
            .unwrap()
            .mip_level(level)
            .unwrap()
            .texture_image()
            .unwrap()
            .try_read(|bytes| bytes[0])
            .unwrap()
    };
    assert_eq!(word(&dst, NegativeY, 2), 0);
    d.load(&mut r, &dst, None, &src, None, NegativeY.caps())
        .unwrap();
    for n in 0..3 {
        assert_eq!(word(&dst, NegativeY, n), 11 + n as u8);
        assert_eq!(word(&dst, PositiveX, n), 0);
    }
    assert_eq!(
        d.load(&mut r, &partial, None, &src, None, mask),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    assert_eq!(word(&partial, PositiveX, 0), 0);
    assert_eq!(
        d.load(&mut r, &dst.mip_level(1).unwrap(), None, &src, None, mask),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    d.load(&mut r, &dst, None, &partial, None, mask).unwrap();
    assert_eq!(word(&dst, NegativeY, 2), 13);
}

#[test]
fn device7_resumes_overlapping_faces_and_replaces_only_a_valid_load() {
    use crate::directdraw::{Access, CubeFace};
    struct Copy {
        defer: Option<u64>,
        issued: Vec<u64>,
    }
    impl Renderer for Copy {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn copy_rect(
            &mut self,
            _: &Image,
            _: Rect,
            dest: &Image,
            _: u32,
            _: u32,
        ) -> std::result::Result<(), RenderError> {
            if self.defer == Some(dest.id()) {
                self.defer = None;
                return Err(RenderError::WouldBlock);
            }
            self.issued.push(dest.id());
            Err(RenderError::Unsupported)
        }
    }
    let dd = factory();
    let d = device(&dd, Version::V7);
    let mask = CubeFace::PositiveX.caps() | CubeFace::NegativeZ.caps();
    let desc = SurfaceDesc::cube_texture(4, PixelFormat::Index8, mask);
    let tex = dd.create_surface(desc).unwrap();
    let other = dd.create_surface(desc).unwrap();
    let x = tex.texture_image().unwrap();
    let z = tex.cube_face(CubeFace::NegativeZ).unwrap();
    let zid = z.texture_image().unwrap().id();
    let area = Rect {
        left: 0,
        top: 0,
        right: 3,
        bottom: 1,
    };
    let shift = |r: &mut Copy| d.load(r, &tex, Some([1, 0]), &tex, Some(area), mask);
    let mut r = Copy {
        defer: Some(zid),
        issued: Vec::new(),
    };
    x.try_write(|b| b[..4].copy_from_slice(&[1, 2, 3, 4]))
        .unwrap();
    assert_eq!(shift(&mut r), Err(RenderError::WouldBlock.into()));
    let invalid = Rect { right: 5, ..area };
    assert_eq!(
        d.load(&mut r, &other, None, &tex, Some(invalid), mask),
        Err(Direct3dError::INVALID_PARAMETERS)
    );
    // The completed face can be locked while the other face resumes.
    let held = tex.lock(None, Access::Read).unwrap();
    shift(&mut r).unwrap();
    drop(held);
    assert_eq!(x.try_read(|b| b[..4].to_vec()).unwrap(), [1, 1, 2, 3]);
    assert_eq!(r.issued, [x.id(), zid]);

    // A locked unselected face must not prevent a new request on +X.
    let held = z.lock(None, Access::Read).unwrap();
    d.load(&mut r, &other, None, &tex, None, CubeFace::PositiveX.caps())
        .unwrap();
    assert_eq!(
        other
            .texture_image()
            .unwrap()
            .try_read(|b| b[..4].to_vec())
            .unwrap(),
        [1, 1, 2, 3]
    );
    drop(held);
    r.defer = Some(zid);
    assert_eq!(shift(&mut r), Err(RenderError::WouldBlock.into()));
    d.load(&mut r, &tex, None, &other, None, CubeFace::PositiveX.caps())
        .unwrap();
    shift(&mut r).unwrap();
    assert_eq!(x.try_read(|b| b[..4].to_vec()).unwrap(), [1, 1, 1, 2]);
}

#[test]
fn preload_from_a_retained_plain_mip_uses_the_resource_lod() {
    #[derive(Default)]
    struct Uploads(Vec<u64>, Option<u64>);
    impl Renderer for Uploads {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn preload(&mut self, image: &Image) -> std::result::Result<(), RenderError> {
            if self.1 == Some(image.id()) {
                self.1 = None;
                return Err(RenderError::WouldBlock);
            }
            self.0.push(image.id());
            Ok(())
        }
    }
    let dd = factory();
    let d = device(&dd, Version::V7);
    let mut desc = SurfaceDesc::texture(8, 8, PixelFormat::Argb8888);
    desc.managed = true;
    desc.mip_levels = 4;
    let top = dd.create_surface(desc).unwrap();
    let ids: Vec<_> = (0..4)
        .map(|n| top.mip_level(n).unwrap().texture_image().unwrap().id())
        .collect();
    let weak = top.texture_image().unwrap().downgrade();
    let mip = top.mip_level(2).unwrap();
    drop(top);
    let mut r = Uploads::default();
    mip.set_lod(3).unwrap();
    d.preload(&mut r, &mip).unwrap();
    assert_eq!(r.0, &ids[3..]);
    mip.set_lod(0).unwrap();
    r.0.clear();
    r.1 = Some(ids[2]);
    assert_eq!(d.preload(&mut r, &mip), Err(RenderError::WouldBlock.into()));
    assert_eq!(r.0, &ids[..2]);
    d.preload(&mut r, &mip).unwrap();
    assert_eq!(r.0, ids);
    drop(mip);
    assert!(weak.upgrade().is_none());
}
