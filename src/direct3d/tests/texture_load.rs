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
