use super::*;
use crate::graphics::PixelFormat::*;

fn factory() -> DirectDraw {
    let dd = DirectDraw::new(Version::V7);
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
        .unwrap();
    dd
}
fn fill(surface: &Surface, color: u32) {
    surface
        .blt(
            None,
            None,
            None,
            Blit {
                op: RasterOp::Fill(color),
                ..Default::default()
            },
        )
        .unwrap();
}
fn bytes(s: &Surface) -> Vec<u8> {
    s.read_image().unwrap().read(|b| b.to_vec())
}
#[test]
fn d3d_binding_remains_on_the_back_surface_after_two_flips() {
    let dd = factory();
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(2, 1, Xrgb8888, 1))
        .unwrap();
    let back = front.back_buffer(0).unwrap();
    let first = back.render_image().unwrap();
    first.write(|bytes| bytes[..4].copy_from_slice(&0x00ff0000u32.to_le_bytes()));
    let red = front.flip(None).unwrap();
    assert_eq!(red.id(), first.id());
    let second = back.render_image().unwrap();
    assert_ne!(first.id(), second.id());
    second.write(|bytes| bytes[..4].copy_from_slice(&0x0000ff00u32.to_le_bytes()));
    assert_eq!(
        front.read_image().unwrap().read(|b| b[..4].to_vec()),
        [0, 0, 255, 0]
    );
    let green = front.flip(None).unwrap();
    assert_eq!(green.id(), second.id());
    assert_eq!(&bytes(&front)[..4], &[0, 255, 0, 0]);
    assert_eq!(&bytes(&back)[..4], &[0, 0, 255, 0]);
    assert_eq!(dd.present_count(), 2);
}
#[test]
fn busy_back_buffer_rejects_flip_without_changing_a_role() {
    let dd = factory();
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(2, 1, Xrgb8888, 2))
        .unwrap();
    let original = front.backing_image().unwrap();
    let back = front.back_buffer(1).unwrap();
    let lease = back.lock(None, Access::Read).unwrap();
    assert!(matches!(front.flip(None), Err(Error::SurfaceBusy)));
    assert_eq!(original.id(), front.backing_image().unwrap().id());
    assert_eq!(dd.present_count(), 0);
    drop(lease);
    let target = back.render_image().unwrap().id();
    assert_eq!(front.flip(Some(&back)).unwrap().id(), target);
}
#[test]
fn memory_and_lock_lifetimes_follow_shared_storage() {
    let dd = factory();
    let a = dd
        .create_surface(SurfaceDesc::offscreen(3, 2, Bgr24))
        .unwrap();
    let free = dd.available_video_memory().1;
    let alias = dd.duplicate_surface(&a).unwrap();
    assert_ne!(a.id(), alias.id());
    assert_eq!(dd.available_video_memory().1, free);
    let mut lock = a.lock(Some(Rect::new(1, 0, 3, 2)), Access::Write).unwrap();
    assert_eq!(lock.pitch(), 12);
    lock.bytes_mut().unwrap().fill(3);
    assert!(matches!(alias.read_image(), Err(Error::SurfaceBusy)));
    lock.unlock().unwrap();
    assert_eq!(
        bytes(&alias),
        [
            0, 0, 0, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0, 0, 0, 3, 3, 3, 3, 3, 3, 0, 0, 0
        ]
    );
    let retained = alias.read_image().unwrap();
    drop(a);
    drop(alias);
    assert_eq!(dd.available_video_memory().1, free);
    drop(retained);
    assert_eq!(dd.available_video_memory().0, dd.available_video_memory().1);
}
#[test]
fn packed_color_key_is_tested_before_palette_expansion_and_scaling() {
    let dd = factory();
    let src = dd
        .create_surface(SurfaceDesc::offscreen(2, 1, Index8))
        .unwrap();
    let dst = dd
        .create_surface(SurfaceDesc::offscreen(4, 1, Rgb565))
        .unwrap();
    let mut entries = [PaletteEntry::default(); 256];
    entries[1].red = 255;
    entries[2].red = 255;
    src.set_palette(Some(Palette::new(4, &entries).unwrap()))
        .unwrap();
    let mut lease = src.lock(None, Access::Write).unwrap();
    lease.bytes_mut().unwrap()[..2].copy_from_slice(&[1, 2]);
    lease.unlock().unwrap();
    fill(&dst, 0x001f);
    src.set_color_key(true, Some((1, 1))).unwrap();
    let c = Clipper::new();
    c.set_clip_list(Some(&[Rect::new(1, 0, 4, 1), Rect::new(3, 0, 4, 1)]))
        .unwrap();
    dst.set_clipper(Some(c));
    dst.blt(
        None,
        Some(&src),
        None,
        Blit {
            source_key: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bytes(&dst), [31, 0, 31, 0, 0, 248, 0, 248]);
    assert_eq!(
        dst.blt_fast(0, 0, &src, None, false, false),
        Err(Error::CantClip)
    );
}
#[test]
fn aliased_rectangle_copies_preserve_original_pixels() {
    let dd = factory();
    let a = dd
        .create_surface(SurfaceDesc::offscreen(4, 1, Index8))
        .unwrap();
    let alias = dd.duplicate_surface(&a).unwrap();
    let mut lock = a.lock(None, Access::Write).unwrap();
    lock.bytes_mut().unwrap().copy_from_slice(&[1, 2, 3, 4]);
    lock.unlock().unwrap();
    a.blt(
        Some(Rect::new(1, 0, 4, 1)),
        Some(&alias),
        Some(Rect::new(0, 0, 3, 1)),
        Blit::default(),
    )
    .unwrap();
    assert_eq!(bytes(&a), [1, 1, 2, 3]);
    a.blt(
        None,
        Some(&alias),
        None,
        Blit {
            mirror_x: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bytes(&a), [3, 2, 1, 1]);
}
#[test]
fn mode_transitions_preserve_creator_views_and_expire_old_leases() {
    let dd = factory();
    let dd4 = dd.query_interface(Version::V4);
    let s = dd4
        .create_surface(SurfaceDesc::offscreen(2, 2, Rgb565))
        .unwrap()
        .query_interface(Version::V2);
    assert_eq!(s.creator().version(), Version::V4);
    assert_eq!(dd4.id(), s.creator().id());
    let l = s.lock(None, Access::Write).unwrap();
    assert_eq!(
        dd.set_display_mode(800, 600, 16, 60),
        Err(Error::SurfaceBusy)
    );
    assert_eq!(dd.display_mode(), DisplayMode::new(640, 480, 32, 60));
    dd.set_active(false);
    assert!(s.is_lost());
    dd.set_active(true);
    dd.restore_all_surfaces().unwrap();
    assert_eq!(l.unlock(), Err(Error::SurfaceLost));
    assert_eq!(bytes(&s), [0; 8]);
    s.set_private_data([3; 16], PrivateData::Bytes(vec![9]), true);
    fill(&s, 0x1234);
    assert!(matches!(s.private_data(&[3; 16]), Err(Error::Expired)));
}
#[test]
fn virtual_mode_test_advances_by_refresh_and_resolution() {
    let d = DisplayMode::new(640, 480, 16, 60);
    let hi = DisplayMode::new(640, 480, 16, 75);
    let next = DisplayMode::new(800, 600, 16, 60);
    let dd = DirectDraw::with_modes(Version::V7, d, vec![d, hi, next], 1 << 20).unwrap();
    assert_eq!(
        dd.start_mode_test(&[(640, 480), (800, 600)], 0),
        Ok(ModeTestResult::NewMode(hi))
    );
    assert_eq!(
        dd.evaluate_mode(ModeVote::Poll, 14001),
        Ok(ModeTestResult::Waiting(1))
    );
    assert_eq!(
        dd.evaluate_mode(ModeVote::Poll, 15000),
        Ok(ModeTestResult::NewMode(d))
    );
    assert_eq!(
        dd.evaluate_mode(ModeVote::Passed, 15001),
        Ok(ModeTestResult::NewMode(next))
    );
    assert_eq!(
        dd.evaluate_mode(ModeVote::Failed, 15002),
        Ok(ModeTestResult::Finished)
    );
}
#[test]
fn readback_and_alias_sensitive_gpu_copy_use_the_selected_images() {
    let dd = factory();
    let s = dd
        .create_surface(SurfaceDesc::render_target(2, 1, Argb8888))
        .unwrap();
    let d = dd
        .create_surface(SurfaceDesc::offscreen(2, 1, Argb8888))
        .unwrap();
    let gpu = s.render_image().unwrap();
    let generation = gpu.mark_gpu_write();
    assert!(matches!(s.lock(None,Access::Read),Err(Error::ReadbackRequired(id)) if id==gpu.id()));
    let rect = Rect::new(0, 0, 2, 1);
    let observed = d
        .copy_with(rect, &s, rect, |from, _, to, _| {
            assert_ne!(from.id(), to.id());
            Ok::<_, ()>(())
        })
        .unwrap();
    assert!(observed.is_ok());
    assert!(gpu.accept_readback(generation, vec![0xff; 8]));
    assert_eq!(bytes(&s), [0xff; 8]);
}

#[test]
fn exact_operation_flags_preserve_wait_defaults_and_error_domains() {
    assert_eq!(
        LockOptions::decode(Version::V1, 0).unwrap().wait,
        WaitPolicy::Poll
    );
    assert_eq!(
        LockOptions::decode(Version::V7, 0).unwrap().wait,
        WaitPolicy::Wait
    );
    assert_eq!(
        LockOptions::decode(Version::V7, 0x4001),
        Err(Error::InvalidParams)
    );
    assert_eq!(
        FlipOptions::decode(Version::V7, 0x02000008),
        Err(Error::InvalidParams)
    );
    assert_eq!(
        Blit::decode(Version::V7, 1, None),
        Err(Error::NoAlphaHardware)
    );
    assert_eq!(
        Blit::decode(Version::V7, 0x80000, None),
        Err(Error::NoDepthHardware)
    );
    let (op, wait) = Blit::decode(
        Version::V7,
        0x08020000,
        Some(BlitEffects {
            rop: 0x00cc0020,
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(op.op, RasterOp::Copy);
    assert_eq!(wait, WaitPolicy::Poll);
}

#[test]
fn a_reused_dc_handle_cannot_release_a_replacement_mapping() {
    let dd = factory();
    let s = dd
        .create_surface(SurfaceDesc::offscreen(2, 1, Xrgb8888))
        .unwrap();
    let first = s.acquire_dc(41).unwrap();
    assert_eq!(dd.surface_from_dc(41).unwrap().id(), s.id());
    s.lose();
    assert!(matches!(dd.surface_from_dc(41), Err(Error::NotFound)));
    s.restore().unwrap();
    let mut next = s.acquire_dc(41).unwrap();
    next.pixels()[0] = 23;
    assert_eq!(first.release(), Err(Error::SurfaceLost));
    assert_eq!(dd.surface_from_dc(41).unwrap().id(), s.id());
    next.release().unwrap();
    assert!(matches!(dd.surface_from_dc(41), Err(Error::NotFound)));
    assert_eq!(bytes(&s)[0], 23);
}

#[test]
fn full_write_lock_can_replace_gpu_authority_without_readback() {
    let dd = factory();
    let s = dd
        .create_surface(SurfaceDesc::render_target(1, 2, Bgr24))
        .unwrap();
    let image = s.render_image().unwrap();
    let rev = image.mark_gpu_write();
    let mut lock = s.lock(None, Access::DiscardWrite).unwrap();
    lock.bytes_mut()
        .unwrap()
        .copy_from_slice(&[0, 1, 2, 0, 3, 4, 5, 0]);
    lock.unlock().unwrap();
    assert!(!image.accept_readback(rev, vec![11; 8]));
    assert_eq!(bytes(&s), [0, 1, 2, 0, 3, 4, 5, 0]);
}

#[test]
fn duplicate_surfaces_share_the_restored_allocation() {
    let dd = factory();
    let s = dd
        .create_surface(SurfaceDesc::offscreen(1, 1, Xrgb8888))
        .unwrap();
    let alias = dd.duplicate_surface(&s).unwrap();
    let retired = s.backing_image().unwrap();
    s.lose();
    assert!(alias.is_lost());
    alias.restore().unwrap();
    let restored = alias.backing_image().unwrap();
    assert_ne!(retired.id(), restored.id());
    assert_eq!(restored.id(), s.backing_image().unwrap().id());
}

#[test]
fn reentry_on_a_borrowed_image_returns_busy_without_mutation() {
    let dd = factory();
    let s = dd
        .create_surface(SurfaceDesc::offscreen(4, 1, Index8))
        .unwrap();
    let img = s.read_image().unwrap();
    img.try_read(|_| {
        assert_eq!(
            s.blt(
                None,
                None,
                None,
                Blit {
                    op: RasterOp::White,
                    ..Default::default()
                }
            ),
            Err(Error::SurfaceBusy)
        )
    })
    .unwrap();
    img.try_write(|_| {
        assert!(matches!(
            s.lock(None, Access::Read),
            Err(Error::SurfaceBusy)
        ))
    })
    .unwrap();
    assert_eq!(bytes(&s), [0; 4]);
}

#[test]
fn overlay_and_palette_are_composited_without_rewriting_the_indexed_primary() {
    let dd = factory();
    let primary = dd
        .create_surface(SurfaceDesc::primary(2, 1, Index8))
        .unwrap();
    let mut entries = [PaletteEntry::default(); 256];
    entries[1].green = 255;
    let palette = Palette::new(4, &entries).unwrap();
    primary.set_palette(Some(palette.clone())).unwrap();
    fill(&primary, 1);
    let overlay = dd
        .create_surface(SurfaceDesc {
            role: Role::Overlay,
            ..SurfaceDesc::offscreen(1, 1, Rgb565)
        })
        .unwrap();
    fill(&overlay, 0xf800);
    overlay
        .update_overlay(
            &primary,
            Rect::new(0, 0, 1, 1),
            Rect::new(1, 0, 2, 1),
            false,
            false,
        )
        .unwrap();
    let before = primary.display_frame().unwrap();
    palette
        .set_entries(
            1,
            &[PaletteEntry {
                blue: 255,
                ..Default::default()
            }],
        )
        .unwrap();
    let after = primary.display_frame().unwrap();
    assert_eq!(before.rgba8().unwrap(), [0, 255, 0, 255, 255, 0, 0, 255]);
    assert_eq!(after.rgba8().unwrap(), [0, 0, 255, 255, 255, 0, 0, 255]);
    assert_eq!(bytes(&primary)[..2], [1, 1]);
    let second = dd.create_surface(overlay.descriptor()).unwrap();
    let rect = Rect::new(0, 0, 1, 1);
    second
        .update_overlay(&primary, rect, rect, false, false)
        .unwrap();
    let mut order = Vec::new();
    primary
        .enum_overlay_z_orders(0, PointerWidth::Bits32, |surface, bytes| {
            assert_eq!(
                u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize,
                bytes.len()
            );
            order.push(surface.id());
            true
        })
        .unwrap();
    assert_eq!(order, [overlay.id(), second.id()]);
    primary
        .enum_overlay_z_orders(1, PointerWidth::Bits32, |front, _| {
            assert_eq!(front.id(), second.id());
            front.hide_overlay().unwrap();
            false
        })
        .unwrap();
    overlay.hide_overlay().unwrap();
    assert_eq!(primary.display_frame().unwrap().overlays.len(), 0);
}

#[test]
fn renderer_blt_uses_clipped_coordinates_and_preserves_retryable_failures() {
    use crate::graphics::{Clear, Draw, Image, Rect as GpuRect, RenderError, Renderer};
    struct Backend {
        copies: Vec<(GpuRect, u32, u32)>,
        outcome: Result<(), RenderError>,
    }
    impl Renderer for Backend {
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            Err(RenderError::Unsupported)
        }
        fn copy_rect(
            &mut self,
            _: &Image,
            src: GpuRect,
            dst: &Image,
            x: u32,
            y: u32,
        ) -> Result<(), RenderError> {
            self.copies.push((src, x, y));
            self.outcome?;
            dst.mark_gpu_write();
            Ok(())
        }
    }
    let dd = factory();
    let src = dd
        .create_surface(SurfaceDesc::render_target(4, 4, Argb8888))
        .unwrap();
    let dst = dd
        .create_surface(SurfaceDesc::offscreen(4, 4, Argb8888))
        .unwrap();
    let gpu = src.render_image().unwrap();
    gpu.mark_gpu_write();
    let clips = Clipper::new();
    clips.set_clip_list(Some(&[Rect::new(0, 1, 2, 3)])).unwrap();
    dst.set_clipper(Some(clips.clone()));
    let mut backend = Backend {
        copies: vec![],
        outcome: Err(RenderError::WouldBlock),
    };
    let region = Some(Rect::new(-1, 0, 3, 4));
    assert_eq!(
        dst.blt_with_renderer(&mut backend, region, Some(&src), None, Blit::default()),
        Err(Error::WasStillDrawing)
    );
    assert!(dst.read_image().is_ok());
    backend.outcome = Err(RenderError::Unsupported);
    assert_eq!(
        dst.blt_with_renderer(&mut backend, region, Some(&src), None, Blit::default()),
        Err(Error::ReadbackRequired(gpu.id()))
    );
    backend.outcome = Ok(());
    dst.blt_with_renderer(&mut backend, region, Some(&src), None, Blit::default())
        .unwrap();
    assert_eq!(
        backend.copies[2],
        (
            GpuRect {
                left: 1,
                top: 1,
                right: 3,
                bottom: 3
            },
            0,
            1
        )
    );
    assert!(matches!(dst.read_image(), Err(Error::ReadbackRequired(_))));
    clips.set_clip_list(Some(&[])).unwrap();
    dst.blt_with_renderer(&mut backend, region, Some(&src), None, Blit::default())
        .unwrap();
    assert_eq!(backend.copies.len(), 3);
}

#[test]
fn disjoint_guest_locks_merge_writes_and_reject_wrong_unlock_keys() {
    let dd = factory();
    let s = dd
        .create_surface(SurfaceDesc {
            pitch: Some(8),
            ..SurfaceDesc::offscreen(5, 2, Index8)
        })
        .unwrap();
    let alias = dd.duplicate_surface(&s).unwrap();
    let image = s.backing_image().unwrap();
    image.try_write(|bytes| bytes.fill(13)).unwrap();
    let a = Some(Rect::new(0, 0, 2, 2));
    let b = Some(Rect::new(2, 0, 5, 2));
    let mut first = s.lock(a, Access::Write).unwrap();
    let mut second = alias.lock(b, Access::Write).unwrap();
    assert!(matches!(
        s.lock(Some(Rect::new(1, 0, 3, 1)), Access::Read),
        Err(Error::SurfaceBusy)
    ));
    assert!(matches!(s.read_image(), Err(Error::SurfaceBusy)));
    assert!(matches!(
        image.replace_bytes(&[7; 16]),
        Err(crate::graphics::ImageError::Busy)
    ));
    first.bytes_mut().unwrap()[0] = 24;
    second.bytes_mut().unwrap()[8] = 53;
    assert_eq!(
        first.unlock_as(&alias, UnlockKey::Rect(a)),
        Err(Error::NotLocked)
    );
    assert_eq!(
        first.unlock_as(&s, UnlockKey::Rect(None)),
        Err(Error::InvalidRect)
    );
    second.unlock_as(&alias, UnlockKey::Rect(b)).unwrap();
    assert!(image.leased());
    first.bind_guest_address(0x4000).unwrap();
    let old = s.query_interface(Version::V2);
    assert_eq!(
        first.unlock_as(&old, UnlockKey::Pointer(0x4001)),
        Err(Error::InvalidParams)
    );
    first.unlock_as(&old, UnlockKey::Pointer(0x4000)).unwrap();
    assert_eq!(
        first.unlock_as(&old, UnlockKey::Pointer(0x4000)),
        Err(Error::NotLocked)
    );
    assert_eq!(
        bytes(&s),
        [
            24, 13, 13, 13, 13, 13, 13, 13, 13, 13, 53, 13, 13, 13, 13, 13
        ]
    );
    let full = Some(Rect::new(0, 0, 5, 2));
    let mut exact = s.lock(full, Access::Read).unwrap();
    assert_eq!(
        exact.unlock_as(&s, UnlockKey::Rect(None)),
        Err(Error::InvalidRect)
    );
    exact.unlock_as(&s, UnlockKey::Rect(full)).unwrap();
}

#[test]
fn lock_waits_retain_original_backing_and_writeonly_preserves_native_bytes() {
    let dd = factory();
    let surface = dd
        .create_surface(SurfaceDesc::flip_chain(2, 1, Argb8888, 1))
        .unwrap();
    let back = surface.back_buffer(0).unwrap();
    let image = back.backing_image().unwrap();
    let rev = image.mark_gpu_write();
    let LockAttempt::Readback(wait) = back.lock_native(None, 0x20, 0).unwrap() else {
        panic!("expected pending write-only lock")
    };
    assert_eq!(wait.wait, WaitPolicy::Wait);
    let LockAttempt::Readback(poll) = back.lock_native(None, 0x4000, 0).unwrap() else {
        panic!("expected non-waiting readback")
    };
    assert_eq!(poll.wait, WaitPolicy::Poll);
    assert!(matches!(
        back.lock_native(None, 0, 17),
        Err(Error::InvalidParams)
    ));
    assert!(image.accept_readback(rev, vec![5; 8]));
    let mut lease = wait.retry().unwrap();
    lease.bytes_mut().unwrap()[1] = 9;
    lease.unlock_as(&back, UnlockKey::Rect(None)).unwrap();
    assert_eq!(bytes(&back), [5, 9, 5, 5, 5, 5, 5, 5]);
    surface.flip(None).unwrap();
    assert!(matches!(poll.retry(), Err(Error::SurfaceLost)));
}

#[test]
fn alpha_palette_requires_a_texture_and_reaches_both_native_conversion_paths() {
    let dd = factory();
    let texture = dd
        .create_surface(SurfaceDesc::texture(1, 1, Index8))
        .unwrap();
    let destination = dd
        .create_surface(SurfaceDesc::offscreen(1, 1, Argb8888))
        .unwrap();
    let plain = dd
        .create_surface(SurfaceDesc::offscreen(1, 1, Index8))
        .unwrap();
    let mut entries = [PaletteEntry::default(); 256];
    entries[3] = PaletteEntry {
        red: 0x11,
        green: 0x22,
        blue: 0x33,
        flags: 0x7f,
    };
    fill(&texture, 3);
    for (caps, alpha) in [(4, 255), (0x404, 0x7f)] {
        let palette = Palette::new(caps, &entries).unwrap();
        if caps == 4 {
            plain.set_palette(Some(palette.clone())).unwrap();
        } else {
            assert_eq!(
                plain.set_palette(Some(palette.clone())),
                Err(Error::InvalidSurfaceType)
            );
        }
        texture.set_palette(Some(palette.clone())).unwrap();
        for (i, expected) in [alpha, if caps == 4 { 255 } else { 9 }]
            .into_iter()
            .enumerate()
        {
            if i == 1 {
                palette
                    .set_entries(
                        3,
                        &[PaletteEntry {
                            flags: 9,
                            ..entries[3]
                        }],
                    )
                    .unwrap();
            }
            destination
                .blt(None, Some(&texture), None, Blit::default())
                .unwrap();
            assert_eq!(&bytes(&destination)[..4], &[0x33, 0x22, 0x11, expected]);
            assert_eq!(palette.image().try_read(|b| b[15]).unwrap(), expected);
        }
    }
}

#[test]
fn native_source_keys_keep_cpu_sprites_aliases_and_unused_bits_on_the_exact_path() {
    use crate::graphics::{Clear, Draw, RenderError, Renderer, SourceKeyBlit};
    #[derive(Default)]
    struct Backend(usize);
    impl Renderer for Backend {
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn blit_source_key(&mut self, _: SourceKeyBlit<'_>) -> Result<(), RenderError> {
            self.0 += 1;
            Err(RenderError::WouldBlock)
        }
    }
    let dd = factory();
    let keyed = Blit {
        source_key: true,
        ..Default::default()
    };
    let mut backend = Backend::default();
    for format in [Argb8888, Xrgb8888] {
        let desc = SurfaceDesc::offscreen(4, 1, format);
        let src = dd.create_surface(desc).unwrap();
        let dst = dd.create_surface(desc).unwrap();
        src.set_color_key(true, Some((0x7f00_0042, 0x7f00_0042)))
            .unwrap();
        let image = src.backing_image().unwrap();
        let initial = [0x7f00_0042u32, 0x8000_0042, 3, 4];
        image.write(|bytes| {
            for (word, out) in initial.into_iter().zip(bytes.chunks_exact_mut(4)) {
                out.copy_from_slice(&word.to_le_bytes());
            }
        });
        dst.blt_with_renderer(&mut backend, None, Some(&src), None, keyed)
            .unwrap();
        assert_eq!(
            bytes(&dst),
            [0u32, 0x8000_0042, 3, 4].map(u32::to_le_bytes).concat()
        );
        assert_eq!(backend.0, 0);
        let alias = dd.duplicate_surface(&src).unwrap();
        alias
            .blt_fast_with_renderer(&mut backend, [1, 0], &src, Some(Rect::new(0, 0, 3, 1)), 1)
            .unwrap();
        assert_eq!(
            bytes(&src),
            [0x7f00_0042u32, 0x8000_0042, 0x8000_0042, 3]
                .map(u32::to_le_bytes)
                .concat()
        );
        image.mark_gpu_write();
        assert_eq!(
            alias.blt_fast_with_renderer(
                &mut backend,
                [1, 0],
                &src,
                Some(Rect::new(0, 0, 3, 1)),
                1
            ),
            Err(Error::ReadbackRequired(image.id()))
        );
        let result = dst.blt_with_renderer(&mut backend, None, Some(&src), None, keyed);
        if format == Argb8888 {
            assert_eq!(result, Err(Error::WasStillDrawing));
            assert_eq!(backend.0, 1);
            backend.0 = 0;
        } else {
            assert_eq!(result, Err(Error::ReadbackRequired(image.id())));
            assert_eq!(backend.0, 0);
        }
    }
}

#[test]
fn cooperative_level_separates_ownership_from_a_lost_primary_and_partial_restore() {
    let dd = factory();
    let first = dd
        .create_surface(SurfaceDesc::offscreen(2, 2, Rgb565))
        .unwrap();
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(2, 2, Xrgb8888, 1))
        .unwrap();
    let back = front.back_buffer(0).unwrap();
    dd.set_display_mode(800, 600, 16, 60).unwrap();
    assert_eq!(dd.test_cooperative_level(), Err(Error::WrongMode));
    assert_eq!(
        dd.query_interface(Version::V4).restore_all_surfaces(),
        Err(Error::WrongMode)
    );
    assert!(!first.is_lost());
    assert!(front.is_lost() && back.is_lost());
    assert_eq!(back.restore(), Err(Error::ImplicitlyCreated));
    dd.set_active(false);
    assert_eq!(dd.test_cooperative_level(), Err(Error::NoExclusiveMode));
    assert_eq!(front.restore(), Err(Error::NoExclusiveMode));
    dd.set_active(true);
    assert_eq!(dd.test_cooperative_level(), Err(Error::WrongMode));
    dd.restore_display_mode().unwrap();
    dd.test_cooperative_level().unwrap();
    dd.restore_all_surfaces().unwrap();
    assert!(!first.is_lost() && !front.is_lost() && !back.is_lost());
}

#[test]
fn mode_deadline_overrides_explicit_votes_for_each_refresh() {
    let low = DisplayMode::new(640, 480, 16, 60);
    let high = DisplayMode::new(640, 480, 16, 75);
    let next = DisplayMode::new(800, 600, 16, 60);
    let dd = DirectDraw::with_modes(Version::V7, low, vec![low, high, next], 1 << 20).unwrap();
    for refresh in [75, 60] {
        for elapsed in [14999, 15000, 15001] {
            for vote in [ModeVote::Poll, ModeVote::Failed, ModeVote::Passed] {
                assert_eq!(
                    dd.start_mode_test(&[(640, 480), (800, 600)], 100),
                    Ok(ModeTestResult::NewMode(high))
                );
                let start = if refresh == 60 {
                    assert_eq!(
                        dd.evaluate_mode(ModeVote::Failed, 110),
                        Ok(ModeTestResult::NewMode(low))
                    );
                    110
                } else {
                    100
                };
                let expected = if vote == ModeVote::Poll && elapsed < 15000 {
                    ModeTestResult::Waiting(1)
                } else if (elapsed < 15000 && vote == ModeVote::Passed) || refresh == 60 {
                    ModeTestResult::NewMode(next)
                } else {
                    ModeTestResult::NewMode(low)
                };
                assert_eq!(
                    dd.evaluate_mode(vote, start + elapsed),
                    Ok(expected),
                    "{refresh} Hz, {elapsed} ms, {vote:?}"
                );
            }
        }
    }
}

#[test]
fn evaluate_mode_preserves_the_v7_test_across_invalid_calls_and_restarts_each_timer() {
    let low = DisplayMode::new(640, 480, 16, 60);
    let high = DisplayMode::new(640, 480, 16, 75);
    let dd = DirectDraw::with_modes(Version::V7, low, vec![low, high], 1 << 20).unwrap();
    let legacy = dd.query_interface(Version::V4);
    assert_eq!(dd.id(), legacy.id());
    dd.start_mode_test(&[(640, 480)], 100).unwrap();
    assert_eq!(legacy.evaluate_mode_flags(1, 100), Err(Error::Unsupported));
    for flag in [3, u32::MAX] {
        assert_eq!(
            dd.evaluate_mode_flags(flag, 15100),
            Err(Error::InvalidParams)
        );
    }
    let status = dd.evaluate_mode_flags(1, 15101).unwrap();
    assert_eq!(status, ModeTestResult::NewMode(low));
    assert_eq!(status.hresult() as u32, 0x8876_02b5);
    assert_eq!(
        dd.evaluate_mode_flags(0, 15101),
        Ok(ModeTestResult::Waiting(15))
    );
    assert_eq!(dd.evaluate_mode_flags(0, 30100).unwrap().hresult(), 0);
    let status = dd.evaluate_mode_flags(2, 30101).unwrap();
    assert_eq!(status, ModeTestResult::Finished);
    assert_eq!(status.hresult() as u32, 0x8876_02b4);
    assert_eq!(dd.evaluate_mode_flags(0, 30101), Err(Error::InvalidParams));

    dd.start_mode_test(&[(640, 480)], u64::MAX - 1).unwrap();
    assert_eq!(
        dd.evaluate_mode_flags(0, u64::MAX),
        Ok(ModeTestResult::Waiting(15))
    );
    dd.set_active(false);
    dd.set_active(true);
    assert_eq!(
        dd.evaluate_mode_flags(0, u64::MAX),
        Err(Error::InvalidParams)
    );
}

#[test]
fn managed_eviction_uses_live_priorities_and_counts_aliases_once() {
    let mode = DisplayMode::new(640, 480, 32, 60);
    let dd = DirectDraw::with_modes(Version::V7, mode, vec![mode], 32).unwrap();
    dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
        .unwrap();
    let texture = |levels| {
        dd.create_surface(SurfaceDesc {
            managed: true,
            mip_levels: levels,
            ..SurfaceDesc::texture(2, 2, Xrgb8888)
        })
        .unwrap()
    };
    let a = texture(1);
    let alias = dd.duplicate_surface(&a).unwrap();
    let b = texture(2);
    let c = texture(1);
    b.set_lod(1).unwrap();
    fill(&b, 0x112233);
    let [ia, other, ib, ic] = [&a, &alias, &b, &c].map(|s| s.backing_image().unwrap());
    let charge_a = ia.reserve_video_memory().unwrap().unwrap();
    let pin = other.reserve_video_memory().unwrap().unwrap();
    let charge_b = ib.reserve_video_memory().unwrap().unwrap();
    assert_eq!(dd.available_video_memory(), (32, 0));
    assert!(ic.reserve_video_memory().is_err());
    let select = || ic.eviction_candidates([ia.clone(), other.clone(), ib.clone()].into_iter());
    alias.set_priority(1).unwrap();
    b.set_priority(20).unwrap();
    assert_eq!(select(), [ib.id()]); // a is in use
    drop(pin);
    assert_eq!(select(), [ia.id()]);
    a.set_priority(30).unwrap();
    assert_eq!(select(), [ib.id()]);
    let lock = b.lock(None, Access::Read).unwrap();
    assert_eq!(select(), [ia.id()]);
    drop(lock);
    assert_eq!(select(), [ib.id()]);
    drop(charge_b);
    let charge_c = ic.reserve_video_memory().unwrap().unwrap();
    assert_eq!(dd.available_video_memory().1, 0);
    assert_eq!(b.lod(), Ok(1));
    assert_eq!(b.backing_image().unwrap().id(), ib.id());
    drop(charge_c);
    let restored = ib.reserve_video_memory().unwrap().unwrap();
    assert_eq!(&bytes(&b)[..4], &[0x33, 0x22, 0x11, 0]);
    drop((charge_a, restored));
    assert_eq!(dd.available_video_memory().1, 32);
}

#[test]
fn gpu_native_blit_keeps_unclipped_coordinates_and_selected_physical_generation() {
    use crate::graphics::{Clear, Draw, NativeBlit, RenderError, Renderer};
    struct Backend(u64);
    impl Renderer for Backend {
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn blit_native(&mut self, op: NativeBlit<'_>) -> Result<(), RenderError> {
            assert_eq!(op.source.unwrap().id(), self.0);
            assert_eq!(op.destination.id(), self.0);
            assert_eq!(op.destination_rect, [-2, -1, 8, 7]);
            assert_eq!(op.source_rect.right, 4);
            assert_eq!(op.clips.len(), 2);
            assert_eq!(op.mirror, [true, true]);
            assert_eq!((op.table, op.pattern), (0x66, 0xff00));
            assert_eq!(op.source_key, Some((3, 7)));
            assert_eq!(op.destination_key, Some((0, 8)));
            Err(RenderError::WouldBlock)
        }
    }
    let dd = factory();
    let src = dd
        .create_surface(SurfaceDesc::offscreen(4, 4, Xrgb8888))
        .unwrap();
    let alias = dd.duplicate_surface(&src).unwrap();
    let clipper = Clipper::new();
    clipper
        .set_clip_list(Some(&[Rect::new(0, 0, 2, 4), Rect::new(3, 0, 4, 4)]))
        .unwrap();
    alias.set_clipper(Some(clipper));
    src.set_color_key(true, Some((3, 7))).unwrap();
    alias.set_color_key(false, Some((0, 8))).unwrap();
    let image = src.backing_image().unwrap();
    let rev = image.mark_gpu_write();
    let mut renderer = Backend(image.id());
    assert_eq!(
        alias.blt_fast_with_renderer(&mut renderer, [0, 0], &src, None, 0),
        Err(Error::CantClip)
    );
    assert_eq!(
        alias.blt_with_renderer(
            &mut renderer,
            Some(Rect::new(-2, -1, 8, 7)),
            Some(&src),
            None,
            Blit {
                op: RasterOp::Rop3 {
                    table: 0x66,
                    pattern: 0xff00
                },
                source_key: true,
                destination_key: true,
                mirror_x: true,
                mirror_y: true,
            }
        ),
        Err(Error::WasStillDrawing)
    );
    assert_eq!(image.revision(), rev);
    assert!(!image.cpu_is_current());
}

#[test]
fn overlay_keys_compare_x_bits_before_reordering_moving_and_hiding() {
    for (format, x, blue, red, green) in [
        (Xrgb8888, 0x70000000, 0xff, 0xff0000, 0xff00),
        (Rgb555, 0x8000, 31, 0x7c00, 0x3e0),
    ] {
        let dd = factory();
        let primary = dd
            .create_surface(SurfaceDesc::primary(3, 1, format))
            .unwrap();
        let layer = || {
            dd.create_surface(SurfaceDesc {
                role: Role::Overlay,
                ..SurfaceDesc::offscreen(2, 1, format)
            })
            .unwrap()
        };
        let a = layer();
        let b = layer();
        fill(&primary, x | blue);
        fill(&a, red);
        fill(&b, green);
        let first = Rect::new(0, 0, 1, 1);
        let pair = Rect::new(0, 0, 2, 1);
        a.blt(
            Some(first),
            None,
            None,
            Blit {
                op: RasterOp::Fill(x | red),
                ..Default::default()
            },
        )
        .unwrap();
        primary
            .set_color_key(false, Some((x | blue, x | blue)))
            .unwrap();
        a.set_color_key(true, Some((x | red, x | red))).unwrap();
        a.update_overlay(&primary, pair, pair, true, true).unwrap();
        b.update_overlay(&primary, pair, pair, false, true).unwrap();
        let colors = || {
            primary
                .display_frame()
                .unwrap()
                .rgba8()
                .unwrap()
                .chunks_exact(4)
                .map(|px| px[..3].iter().position(|c| *c == 255).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(colors(), [1, 1, 2]);
        b.reorder_overlay(OverlayZ::Back).unwrap();
        assert_eq!(colors(), [1, 0, 2]);
        a.set_overlay_position(1, 0).unwrap();
        assert_eq!(colors(), [1, 1, 0]);
        b.hide_overlay().unwrap();
        assert_eq!(colors(), [2, 2, 0]);
    }
}

#[test]
fn native_plane_readback_respects_stride_padding_and_revision() {
    let image = Image::with_pitch(2, 2, Rgb555, 8).unwrap();
    image.write(|b| b.fill(0x5a));
    let rev = image.mark_gpu_write();
    let plane = [128, 0, 0, 0, 0, 128, 0, 0];
    assert!(!image.accept_native_readback(rev - 1, vec![0; 16], Some((&plane, 4))));
    assert!(image.accept_native_readback(rev, vec![0; 16], Some((&plane, 4))));
    image.read(|bytes| {
        assert_eq!(
            bytes,
            [0, 128, 0, 0, 90, 90, 90, 90, 0, 0, 0, 128, 90, 90, 90, 90]
        )
    });
}

#[test]
fn get_dd_interface_retains_exactly_the_creating_view() {
    let dd = factory();
    for creator in [Version::V1, Version::V2, Version::V4] {
        let view = dd.query_interface(creator);
        let before = Rc::strong_count(&dd.inner);
        let surface = view
            .create_surface(SurfaceDesc::offscreen(2, 2, Argb8888))
            .unwrap();
        assert_eq!(
            surface.version(),
            if creator == Version::V4 {
                Version::V4
            } else {
                Version::V1
            }
        );
        let second = surface.query_interface(Version::V2);
        drop(surface);
        assert_eq!(Rc::strong_count(&dd.inner), before + 1);
        let returned = second.creator();
        assert_eq!(returned.version(), creator);
        assert!(Rc::ptr_eq(&view.inner, &returned.inner));
        assert_eq!(Rc::strong_count(&dd.inner), before + 2);
        drop(returned);
        assert_eq!(Rc::strong_count(&dd.inner), before + 1);
        drop(second);
        assert_eq!(Rc::strong_count(&dd.inner), before);
    }
}

#[test]
fn advertised_rops_match_all_truth_tables_and_missing_operands() {
    let dd = factory().query_interface(Version::V1);
    let mut hal = [0; 380];
    hal[..4].copy_from_slice(&380u32.to_le_bytes());
    let mut hel = hal;
    dd.get_caps(Some(&mut hal), Some(&mut hel)).unwrap();
    let advertised =
        |caps: &[u8], table: u8| (caps[100 + usize::from(table / 8)] & (1 << (table % 8))) != 0;
    for offset in [184, 228, 272] {
        assert_eq!(&hel[offset..offset + 32], &hel[100..132]);
    }
    let desc = SurfaceDesc::offscreen(1, 1, Argb8888);
    let src = dd.create_surface(desc).unwrap();
    let dst = dd.create_surface(desc).unwrap();
    // Each bit position selects a different (pattern, source, destination)
    // combination, so the result byte is exactly the ROP truth table.
    fill(&src, 0xcccccccc);
    for table in 0..=u8::MAX {
        let decode = |pattern| {
            Blit::decode(
                Version::V1,
                0x20000,
                Some(BlitEffects {
                    rop: u32::from(table) << 16,
                    pattern,
                    ..Default::default()
                }),
            )
            .map(|(blit, _)| blit)
        };
        assert_eq!(advertised(&hal, table), matches!(table, 0 | 0xcc | 0xff));
        let plain = decode(None);
        assert_eq!(advertised(&hel, table), plain.is_ok());
        if table % 17 != 0 {
            assert_eq!(plain, Err(Error::NoRasterOp));
        } else {
            plain.unwrap();
        }
        fill(&dst, 0xaaaaaaaa);
        let blit = decode(Some(0xf0f0f0f0)).unwrap();
        let absent = dst.blt(None, None, None, blit);
        if (0..8).any(|i| (table >> i) & 1 != (table >> (i ^ 2)) & 1) {
            assert_eq!(absent, Err(Error::InvalidParams));
            assert_eq!(bytes(&dst), [0xaa; 4]);
        } else {
            absent.unwrap();
            assert_eq!(bytes(&dst), [table; 4]);
        }
        fill(&dst, 0xaaaaaaaa);
        dst.blt(None, Some(&src), None, blit).unwrap();
        assert_eq!(bytes(&dst), [table; 4], "ROP {table:#x}");
    }
}

#[test]
fn window_visibility_reclips_the_original_stretch_without_masking_operand_errors() {
    let dd = factory();
    let src = dd
        .create_surface(SurfaceDesc::offscreen(3, 1, Index8))
        .unwrap();
    let dst = dd
        .create_surface(SurfaceDesc::offscreen(8, 1, Index8))
        .unwrap();
    src.backing_image()
        .unwrap()
        .write(|b| b[..3].copy_from_slice(&[1, 2, 3]));
    let clip = Clipper::new();
    clip.set_window(Some(42)).unwrap();
    dst.set_clipper(Some(clip.clone()));
    let stretch = || dst.blt(None, Some(&src), None, Blit::default());
    assert_eq!(stretch(), Err(Error::NoClipList));
    assert_eq!(
        dst.blt(None, None, None, Blit::default()),
        Err(Error::InvalidParams)
    );
    for (visible, expected) in [
        (vec![Rect::new(2, 0, 6, 1)], [0, 0, 1, 2, 2, 2, 0, 0]),
        (
            vec![Rect::new(1, 0, 2, 1), Rect::new(6, 0, 8, 1)],
            [0, 1, 1, 2, 2, 2, 3, 3],
        ),
        (vec![], [0, 1, 1, 2, 2, 2, 3, 3]),
    ] {
        clip.update_window_region(42, &visible).unwrap();
        assert!(clip.is_changed());
        assert_eq!(
            clip.update_window_region(44, &[]),
            Err(Error::InvalidParams)
        );
        assert!(!clip.is_changed());
        stretch().unwrap();
        assert_eq!(bytes(&dst), expected);
        assert_eq!(
            dst.blt(None, None, None, Blit::default()),
            Err(Error::InvalidParams)
        );
    }
}

#[test]
fn enumeration_and_set_surface_desc_follow_the_called_view() {
    let dd = factory();
    let surface = dd
        .create_surface(SurfaceDesc {
            system_memory: true,
            ..SurfaceDesc::offscreen(2, 2, Argb8888)
        })
        .unwrap();
    for (width, base, extended, at) in [
        (PointerWidth::Bits32, 108usize, 124usize, 36),
        (PointerWidth::Bits64, 120, 136, 40),
    ] {
        for version in [Version::V1, Version::V2, Version::V3, Version::V4] {
            let size = if version == Version::V4 {
                extended
            } else {
                base
            };
            let mut calls = 0;
            dd.query_interface(version)
                .enum_surfaces(17, width, None, |s, bytes| {
                    calls += 1;
                    let s = s.unwrap();
                    assert_eq!(s.id(), surface.id());
                    assert_eq!(
                        s.version(),
                        if version == Version::V4 {
                            version
                        } else {
                            Version::V1
                        }
                    );
                    assert_eq!(bytes.len(), size);
                    assert_eq!(&bytes[..4], &(size as u32).to_le_bytes());
                    false
                })
                .unwrap();
            assert_eq!(calls, 1);
            let view = surface.query_interface(version);
            let mut bytes = vec![0; extended];
            bytes[..4].copy_from_slice(
                &(if size == base { extended } else { base } as u32).to_le_bytes(),
            );
            bytes[4..8].copy_from_slice(&0x800u32.to_le_bytes());
            bytes[at..at + 4].copy_from_slice(&0x4000u32.to_le_bytes());
            assert_eq!(
                view.set_descriptor_memory(width, &bytes, 0, |_| unreachable!()),
                Err(Error::InvalidParams)
            );
            bytes[..4].copy_from_slice(&(size as u32).to_le_bytes());
            let image = Image::with_pitch(2, 2, Argb8888, 8).unwrap();
            let result = view.set_descriptor_memory(width, &bytes[..size], 0, |span| {
                assert_eq!((span.address, span.byte_len), (0x4000, 16));
                Ok(image.clone())
            });
            if version < Version::V3 {
                assert_eq!(result, Err(Error::InvalidParams));
            } else {
                result.unwrap();
                assert_eq!(surface.backing_image().unwrap().id(), image.id());
            }
        }
    }
}

#[test]
fn restore_all_keeps_earlier_groups_when_a_later_chain_cannot_fit() {
    let mode = DisplayMode::new(640, 480, 32, 60);
    let dd = DirectDraw::with_modes(Version::V4, mode, vec![mode], 48).unwrap();
    dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
        .unwrap();
    let independent = dd
        .create_surface(SurfaceDesc::offscreen(2, 2, Argb8888))
        .unwrap();
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(2, 2, Xrgb8888, 1))
        .unwrap();
    let back = front.back_buffer(0).unwrap();
    let retiring = back
        .backing_image()
        .unwrap()
        .reserve_video_memory()
        .unwrap()
        .unwrap();
    for s in [&independent, &front, &back] {
        s.lose();
    }
    assert_eq!(dd.available_video_memory(), (48, 32));
    assert_eq!(dd.restore_all_surfaces(), Err(Error::OutOfVideoMemory));
    assert!(front.is_lost() && back.is_lost());
    assert_eq!(dd.available_video_memory(), (48, 16));
    let first = independent.backing_image().unwrap().id();
    fill(&independent, 0x12345678);
    drop(retiring);
    dd.restore_all_surfaces().unwrap();
    assert_eq!(dd.available_video_memory(), (48, 0));
    assert_eq!(first, independent.backing_image().unwrap().id());
    assert_eq!(&bytes(&independent)[..4], &0x12345678u32.to_le_bytes());
    assert!(!front.is_lost() && !back.is_lost());
}

#[test]
fn uniqueness_tracks_manual_lock_gpu_and_flip_changes_across_views() {
    let dd = factory().query_interface(Version::V4);
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(2, 2, Xrgb8888, 1))
        .unwrap();
    let back = front.back_buffer(0).unwrap();
    let alias = front.query_interface(Version::V7);
    let mut last = front.uniqueness_value();
    let mut changed = || {
        let current = alias.uniqueness_value();
        assert_ne!(current, last);
        assert_eq!(front.uniqueness_value(), current);
        last = current;
    };
    front.change_uniqueness();
    changed();
    front.lock(None, Access::Read).unwrap().unlock().unwrap();
    let before = front.uniqueness_value();
    let mut lock = front.lock(None, Access::Write).unwrap();
    lock.bytes_mut().unwrap()[0] = 3;
    assert_eq!(front.uniqueness_value(), before);
    lock.unlock().unwrap();
    changed();
    front.backing_image().unwrap().mark_gpu_write();
    changed();
    let other = back.uniqueness_value();
    front.flip(None).unwrap();
    changed();
    assert_ne!(back.uniqueness_value(), other);
}

#[test]
fn two_unobserved_flips_do_not_resurrect_the_old_change_token_or_volatile_data() {
    let dd = factory().query_interface(Version::V4);
    let front = dd
        .create_surface(SurfaceDesc::flip_chain(2, 2, Xrgb8888, 1))
        .unwrap();
    let back = front.back_buffer(0).unwrap();
    let old = [front.uniqueness_value(), back.uniqueness_value()];
    front.set_private_data([1; 16], PrivateData::Bytes(vec![12]), true);
    front.flip(None).unwrap();
    front.flip(None).unwrap();
    assert_ne!(old[0], front.uniqueness_value());
    assert_ne!(old[1], back.uniqueness_value());
    assert!(matches!(front.private_data(&[1; 16]), Err(Error::Expired)));
}
