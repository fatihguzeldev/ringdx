use super::*;
use crate::{
    direct2d::Error as D2,
    graphics::{Image, Rect},
};

#[test]
fn bitmap_map_layout_permissions_and_lifetime_are_shared_across_interface_views() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, target) = drawable(width);
        let out = h.base + 64;
        let pointer = memory::pointer_bytes(&h) as u64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let dims = 2 | 2u64 << 32;
        let pixels = h.store(
            420,
            &[
                1, 2, 3, 4, 5, 6, 7, 8, 55, 55, 55, 55, 9, 10, 11, 12, 13, 14, 15, 16,
            ],
        );
        let props = h.store(
            224,
            [87u32, 1, 0, 0, 0, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 74, &[target]).unwrap();
        assert_eq!(call!(target, 14, &[1, out]), Err(Error::INVALID_ARGUMENT));
        for flags in [4u32, 5, 7] {
            h.store(240, &flags.to_le_bytes());
            assert_eq!(
                call!(ctx, 57, &[dims, 0, 0, props, out]),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        h.store(240, &6u32.to_le_bytes());
        call!(ctx, 57, &[dims, pixels, 12, props, out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(bitmap, 12, &[]), Ok(6));
        call!(bitmap, 13, &[out]).unwrap();
        let surface = memory::pointer(&h, out).unwrap();
        call!(ctx, 62, &[surface, 0, out]).unwrap();
        let second = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(second, 12, &[]), Ok(6));
        assert_ne!(
            h.interface(second).unwrap().id,
            h.interface(bitmap).unwrap().id
        );
        let iid = h.store(128, &Interface::D2dBitmap.iid());
        call!(bitmap, 0, &[iid, out]).unwrap();
        let alias = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(alias).unwrap().id,
            h.interface(bitmap).unwrap().id
        );
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 26, &[bitmap, 0, 1f32.to_bits().into(), 0, 0]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(D2::BITMAP_CANNOT_DRAW.into()));
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 74, &[bitmap]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(D2::INVALID_TARGET.into()));
        for mode in [0, 2, 3, 4, 5] {
            assert_eq!(
                call!(bitmap, 14, &[mode, out]),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        assert_eq!(call!(bitmap, 14, &[1, 0]), Err(POINTER));
        assert!(!h.mapped);
        if width == PointerWidth::Bits32 {
            // A host allocation crossing the last guest byte cannot be published.
            let base = h.base;
            h.base = u64::from(u32::MAX) - 904;
            let address = h.base + 64;
            assert_eq!(call!(bitmap, 14, &[1, address]), Err(POINTER));
            assert!(!h.mapped);
            h.base = base;
        }
        h.mapped = true;
        assert_eq!(call!(bitmap, 14, &[1, out]), Err(Error::OUT_OF_MEMORY));
        h.mapped = false;
        call!(bitmap, 14, &[1, out]).unwrap();
        assert_eq!(u32::from_le_bytes(memory::read(&h, out).unwrap()), 8);
        let data = memory::pointer(&h, out + pointer).unwrap();
        assert_eq!(
            memory::read::<16>(&h, data).unwrap(),
            std::array::from_fn(|i| (i + 1) as u8)
        );
        let wrong: Error = D2::WRONG_STATE.into();
        assert_eq!(call!(bitmap, 14, &[1, out]), Err(wrong));
        assert_eq!(call!(second, 14, &[1, out]), Err(wrong));
        assert_eq!(call!(target, 8, &[0, alias, 0]), Err(wrong));
        assert_eq!(call!(alias, 10, &[0, pixels, 12]), Err(wrong));
        call!(bitmap, 15, &[]).unwrap();
        assert!(!h.mapped);
        assert_eq!(call!(bitmap, 15, &[]), Err(wrong));
        call!(bitmap, 14, &[1, out]).unwrap();
        assert!(h.mapped);
        assert_eq!(call!(bitmap, 2, &[]), Ok(1));
        assert!(h.mapped);
        assert_eq!(call!(alias, 2, &[]), Ok(0));
        assert!(!h.mapped);
        call!(second, 14, &[1, out]).unwrap();
        let data = memory::pointer(&h, out + pointer).unwrap();
        assert_eq!(
            memory::read::<16>(&h, data).unwrap(),
            std::array::from_fn(|i| (i + 1) as u8)
        );
        call!(second, 15, &[]).unwrap();
    }
}

#[derive(Default)]
struct Transfers {
    reads: u8,
    lost: bool,
    late: Option<(Image, u64)>,
}
impl Renderer for Transfers {
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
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
        dest.mark_gpu_write();
        Ok(())
    }
    async fn synchronize_image(&mut self, image: &Image) -> std::result::Result<(), RenderError> {
        let revision = image.revision();
        let mut wait = true;
        std::future::poll_fn(|cx| {
            if std::mem::take(&mut wait) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        if self.lost {
            self.late = Some((image.clone(), revision));
            return Err(RenderError::DeviceLost);
        }
        self.reads += 1;
        assert!(image.accept_readback(
            revision,
            vec![self.reads; (image.pitch() * image.height()) as usize]
        ));
        Ok(())
    }
}

#[test]
fn bitmap_map_suspends_only_for_gpu_writes_and_cancellation_releases_the_grant() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, _, ctx, target) = drawable(width);
        let mut gpu = Transfers::default();
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        let props = h.store(
            224,
            [87u32, 1, 0, 0, 6, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 57, &[2 | 2u64 << 32, 0, 0, props, out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        let rect = h.store(320, [0u32, 0, 2, 2].map(u32::to_le_bytes).as_flattened());
        let mut cx = Context::from_waker(Waker::noop());
        let args = [1, out];
        for expected in [1u8, 2] {
            call!(bitmap, 8, &[0, target, rect]).unwrap();
            {
                let mut map = pin!(p.invoke(&mut h, &mut gpu, bitmap, 14, &args));
                assert!(map.as_mut().poll(&mut cx).is_pending());
            }
            assert!(!h.mapped);
            {
                let mut map = pin!(p.invoke(&mut h, &mut gpu, bitmap, 14, &args));
                assert!(map.as_mut().poll(&mut cx).is_pending());
                assert_eq!(map.as_mut().poll(&mut cx), Poll::Ready(Ok(0)));
            }
            assert!(h.mapped);
            call!(bitmap, 15, &[]).unwrap();
            call!(bitmap, 14, &args).unwrap();
            assert_eq!(gpu.reads, expected);
            assert_eq!(
                memory::read::<16>(&h, h.base + 896).unwrap(),
                [expected; 16]
            );
            call!(bitmap, 15, &[]).unwrap();
        }
        call!(bitmap, 8, &[0, target, rect]).unwrap();
        gpu.lost = true;
        use std::sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        };
        #[derive(Default)]
        struct Wakes(AtomicU32);
        impl std::task::Wake for Wakes {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let wakes = Arc::new(Wakes::default());
        let wake = Waker::from(wakes.clone());
        let mut cx = Context::from_waker(&wake);
        {
            let mut map = pin!(p.invoke(&mut h, &mut gpu, bitmap, 14, &args));
            assert!(map.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                map.as_mut().poll(&mut cx),
                Poll::Ready(Err(D2::DEVICE_LOST.into()))
            );
        }
        assert!(!h.mapped);
        let data = h.store(400, &[42; 16]);
        call!(bitmap, 10, &[0, data, 8]).unwrap();
        call!(bitmap, 14, &args).unwrap();
        // Both the output structure and the guest allocation have been reused
        // by the time the old GPU transfer returns successfully.
        let address = memory::pointer(&h, out + memory::pointer_bytes(&h) as u64).unwrap();
        assert_eq!(address, h.base + 896);
        let published = memory::read::<16>(&h, out).unwrap();
        let (image, revision) = gpu.late.take().unwrap();
        assert_ne!(image.revision(), revision);
        assert!(!image.accept_readback(revision, vec![99; 16]));
        assert_eq!(memory::read::<16>(&h, address).unwrap(), [42; 16]);
        assert_eq!(memory::read::<16>(&h, out).unwrap(), published);
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
        p.retire(&mut h);
        assert!(!h.mapped);
    }
}
