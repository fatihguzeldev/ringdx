use ringdx::directdraw::{
    BlitEffects, BlitOp, CallError, ColorKey, ColorKeyKind, DirectDraw, DisplayMode, Error, Handle,
    Interface, PaletteEntry, PrivateData, SurfaceDesc, UnlockSelector, Version, View, caps, caps2,
    cooperative, flip_flags, lock_flags,
};
use ringdx::graphics::{Clear, Command, Graphics, PixelData, PixelFormat, Rect};

const MODE: DisplayMode = DisplayMode {
    width: 8,
    height: 8,
    depth: 32,
    refresh_hz: 60,
};

fn setup() -> (DirectDraw, Graphics, Handle) {
    let mut direct_draw = DirectDraw::new(64);
    direct_draw
        .configure_modes(
            vec![
                MODE,
                DisplayMode {
                    refresh_hz: 75,
                    ..MODE
                },
            ],
            MODE,
        )
        .unwrap();
    let factory = direct_draw.create_factory(Version::V7).unwrap().handle;
    direct_draw
        .set_cooperative_level(
            factory,
            Some(1),
            cooperative::EXCLUSIVE | cooperative::FULLSCREEN,
        )
        .unwrap();
    (direct_draw, Graphics::with_limits(64, 32_768), factory)
}

fn surface_view(handle: Handle, version: Version) -> View {
    View {
        handle,
        interface: Interface::Surface(version),
    }
}

#[test]
fn depth_surfaces_refuse_cpu_leases_without_recording_an_upload() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let depth = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(8, 8, PixelFormat::Depth16, caps::DEPTH),
        )
        .unwrap();
    assert!(matches!(
        direct_draw.lock(
            &mut graphics,
            surface_view(depth, Version::V7),
            None,
            lock_flags::WRITE_ONLY
        ),
        Err(CallError::DirectDraw(Error::CantLockSurface))
    ));
    assert!(graphics.take_commands().is_empty());
}

#[test]
fn versioned_views_keep_one_surface_identity_and_backing() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let surface = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(8, 8, PixelFormat::Rgb565, caps::OFFSCREEN_PLAIN),
        )
        .unwrap();
    let alias = direct_draw.duplicate_surface(factory, surface).unwrap();
    assert_ne!(surface, alias);
    assert_eq!(
        direct_draw.surface_for_draw(surface).unwrap().texture.id(),
        direct_draw.surface_for_draw(alias).unwrap().texture.id()
    );
    for version in [
        Version::V1,
        Version::V2,
        Version::V3,
        Version::V4,
        Version::V7,
    ] {
        let view = direct_draw
            .query_interface(surface, Interface::Surface(version))
            .unwrap();
        assert_eq!(view, surface_view(surface, version));
        direct_draw.release(view.handle).unwrap();
    }
    direct_draw.release(factory).unwrap();
    let retained = direct_draw.factory_for_surface(alias, Version::V2).unwrap();
    assert_eq!(retained.handle, factory);
    direct_draw.release(retained.handle).unwrap();
    direct_draw.release(surface).unwrap();
    direct_draw.release(alias).unwrap();
    assert_eq!(direct_draw.retain(factory), Err(Error::InvalidObject));
}

#[test]
fn failed_unlock_preserves_alias_exclusion_and_writable_pitch() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let mut desc = SurfaceDesc::simple(
        6,
        4,
        PixelFormat::Bgr24,
        caps::SYSTEM_MEMORY | caps::OFFSCREEN_PLAIN,
    );
    desc.pitch = Some(24);
    let surface = direct_draw
        .create_surface(&mut graphics, factory, desc)
        .unwrap();
    let alias = direct_draw.duplicate_surface(factory, surface).unwrap();
    let rect = Rect::new(1, 1, 3, 3);
    let view = surface_view(surface, Version::V7);
    let mut data = direct_draw
        .lock(&mut graphics, view, Some(rect), lock_flags::WRITE_ONLY)
        .unwrap();
    assert_eq!(data.pitch, 24);
    assert_eq!(data.bytes.len(), 30);
    assert!(matches!(
        direct_draw.lock(&mut graphics, surface_view(alias, Version::V7), None, 0),
        Err(CallError::DirectDraw(Error::SurfaceBusy))
    ));
    assert_eq!(
        direct_draw.unlock(&mut graphics, view, UnlockSelector::Rect(None), None),
        Err(Error::InvalidParams)
    );
    data.bytes[0..6].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
    data.bytes[24..30].copy_from_slice(&[7, 8, 9, 10, 11, 12]);
    direct_draw
        .unlock(
            &mut graphics,
            view,
            UnlockSelector::Rect(Some(rect)),
            Some(PixelData {
                bytes: data.bytes,
                pitch: data.pitch,
            }),
        )
        .unwrap();
    let after = direct_draw
        .lock(
            &mut graphics,
            surface_view(alias, Version::V1),
            Some(rect),
            lock_flags::WAIT | lock_flags::READ_ONLY,
        )
        .unwrap();
    assert_eq!(&after.bytes[0..6], &[1, 2, 3, 4, 5, 6]);
    assert_eq!(&after.bytes[24..30], &[7, 8, 9, 10, 11, 12]);
    direct_draw
        .unlock(
            &mut graphics,
            surface_view(alias, Version::V1),
            UnlockSelector::Token(after.token),
            None,
        )
        .unwrap();
}

#[test]
fn flip_rotates_the_rendered_backing_without_readback() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let mut desc = SurfaceDesc::simple(
        0,
        0,
        PixelFormat::Xrgb8888,
        caps::PRIMARY | caps::DEVICE_3D | caps::COMPLEX | caps::FLIP,
    );
    desc.back_buffers = 1;
    let front = direct_draw
        .create_surface(&mut graphics, factory, desc)
        .unwrap();
    let back = direct_draw
        .attached_surface(front, caps::BACK_BUFFER, Version::V7)
        .unwrap()
        .handle;
    let old_front = direct_draw.surface_for_draw(front).unwrap().texture;
    let old_back = direct_draw.surface_for_draw(back).unwrap().texture;
    direct_draw
        .blit(
            &mut graphics,
            back,
            None,
            None,
            None,
            BlitEffects {
                operation: BlitOp::Fill(0x0011_2233),
                ..BlitEffects::default()
            },
        )
        .unwrap();
    graphics.record(Command::Clear(Clear {
        target: Some(old_back.clone()),
        depth: None,
        rects: Vec::new(),
        color: Some(0xff88_6655),
        depth_value: None,
        stencil_value: None,
    }));
    direct_draw.mark_primary_texture(&old_back);
    assert!(!direct_draw.has_pending_presentation());
    assert_eq!(
        direct_draw.flip(
            &mut graphics,
            surface_view(front, Version::V7),
            None,
            flip_flags::DO_NOT_WAIT
        ),
        Err(Error::WasStillDrawing)
    );
    assert_eq!(
        direct_draw.surface_for_draw(front).unwrap().texture.id(),
        old_front.id()
    );
    direct_draw
        .flip(&mut graphics, surface_view(front, Version::V7), None, 0)
        .unwrap();
    let commands = graphics.take_commands();
    assert!(
        matches!(&commands[..], [Command::Blit(blit), Command::Clear(clear), Command::Present(present)]
        if blit.target.id() == old_back.id()
            && clear.target.as_ref().unwrap().id() == old_back.id()
            && present.texture.id() == old_back.id())
    );
    assert_eq!(
        direct_draw.surface_for_draw(front).unwrap().texture.id(),
        old_back.id()
    );
    assert_eq!(
        direct_draw.surface_for_draw(back).unwrap().texture.id(),
        old_front.id()
    );
}

#[test]
fn palette_versions_and_clip_union_are_snapshotted() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let source = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(4, 4, PixelFormat::Indexed8, caps::OFFSCREEN_PLAIN),
        )
        .unwrap();
    let target = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(8, 8, PixelFormat::Xrgb8888, caps::OFFSCREEN_PLAIN),
        )
        .unwrap();
    let palette = direct_draw
        .create_palette(8, vec![PaletteEntry::default(); 256], false)
        .unwrap();
    direct_draw.set_palette(source, Some(palette)).unwrap();
    direct_draw
        .set_color_key(
            source,
            ColorKeyKind::SourceBlit,
            Some(ColorKey { low: 2, high: 5 }),
        )
        .unwrap();
    let clipper = direct_draw.create_clipper();
    direct_draw
        .set_clip_list(
            clipper,
            Some(vec![Rect::new(0, 0, 4, 4), Rect::new(2, 2, 6, 6)]),
        )
        .unwrap();
    direct_draw.set_clipper(target, Some(clipper)).unwrap();
    let effects = BlitEffects {
        source_color_key: true,
        ..BlitEffects::default()
    };
    direct_draw
        .blit(&mut graphics, target, None, Some(source), None, effects)
        .unwrap();
    direct_draw
        .set_palette_entries(
            palette,
            7,
            &[PaletteEntry {
                red: 19,
                green: 0,
                blue: 0,
                flags: 0,
            }],
        )
        .unwrap();
    direct_draw
        .blit(&mut graphics, target, None, Some(source), None, effects)
        .unwrap();
    let commands = graphics.take_commands();
    let [Command::Blit(first), Command::Blit(second)] = commands.as_slice() else {
        panic!("expected two blits")
    };
    assert_eq!(first.source_key, Some([2, 5]));
    assert_eq!(first.source_palette.as_ref().unwrap()[7][0], 0);
    assert_eq!(second.source_palette.as_ref().unwrap()[7][0], 19);
    assert_eq!(first.target_rect, Rect::new(0, 0, 8, 8));
    assert_eq!(
        first
            .clips
            .iter()
            .map(|r| r.width() * r.height())
            .sum::<u32>(),
        28
    );
    for (index, rect) in first.clips.iter().enumerate() {
        assert!(
            first.clips[index + 1..]
                .iter()
                .all(|other| rect.intersect(*other).is_none())
        );
    }
}

#[test]
fn invalid_mode_is_transactional_and_lost_aliases_restore_one_backing() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let surface = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(8, 8, PixelFormat::Xrgb8888, caps::OFFSCREEN_PLAIN),
        )
        .unwrap();
    let alias = direct_draw.duplicate_surface(factory, surface).unwrap();
    let old = direct_draw.surface_for_draw(surface).unwrap().texture.id();
    assert_eq!(
        direct_draw.set_display_mode(
            &mut graphics,
            factory,
            DisplayMode {
                refresh_hz: 40,
                ..MODE
            },
            0,
            0
        ),
        Err(Error::InvalidMode)
    );
    assert_eq!(direct_draw.display_mode(factory), Ok(MODE));
    assert_eq!(
        direct_draw.surface_for_draw(alias).unwrap().texture.id(),
        old
    );
    direct_draw
        .set_display_mode(
            &mut graphics,
            factory,
            DisplayMode {
                refresh_hz: 75,
                ..MODE
            },
            0,
            0,
        )
        .unwrap();
    assert!(direct_draw.is_lost(surface).unwrap());
    assert!(direct_draw.is_lost(alias).unwrap());
    direct_draw.restore_all(&mut graphics, factory).unwrap();
    let renewed = direct_draw.surface_for_draw(surface).unwrap().texture.id();
    assert_ne!(old, renewed);
    assert_eq!(
        renewed,
        direct_draw.surface_for_draw(alias).unwrap().texture.id()
    );
}

#[test]
fn private_data_expires_on_backing_write_and_pins_balance() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let surface = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(
                2,
                2,
                PixelFormat::Xrgb8888,
                caps::SYSTEM_MEMORY | caps::OFFSCREEN_PLAIN,
            ),
        )
        .unwrap();
    direct_draw.page_lock(surface, 0).unwrap();
    direct_draw.page_lock(surface, 0).unwrap();
    direct_draw.page_unlock(surface, 0).unwrap();
    direct_draw.page_unlock(surface, 0).unwrap();
    assert_eq!(
        direct_draw.page_unlock(surface, 0),
        Err(Error::NotPageLocked)
    );
    let key = [7; 16];
    direct_draw
        .set_private_data(
            &graphics,
            surface,
            key,
            PrivateData::Bytes(vec![1, 2, 3]),
            true,
        )
        .unwrap();
    assert_eq!(
        direct_draw.private_data_size(&graphics, surface, key),
        Ok(3)
    );
    assert_eq!(
        direct_draw.get_private_data(&graphics, surface, key, 2),
        Err(Error::MoreData)
    );
    direct_draw
        .blit(
            &mut graphics,
            surface,
            None,
            None,
            None,
            BlitEffects {
                operation: BlitOp::Blackness,
                ..BlitEffects::default()
            },
        )
        .unwrap();
    assert_eq!(
        direct_draw.get_private_data(&graphics, surface, key, 3),
        Err(Error::Expired)
    );
}

#[test]
fn managed_texture_mips_are_exposed_in_attachment_order() {
    let (mut direct_draw, mut graphics, factory) = setup();
    let mut desc = SurfaceDesc::simple(
        8,
        4,
        PixelFormat::Rgb565,
        caps::TEXTURE | caps::MIPMAP | caps::COMPLEX,
    );
    desc.caps2 = caps2::TEXTURE_MANAGE;
    desc.mip_levels = 4;
    let surface = direct_draw
        .create_surface(&mut graphics, factory, desc)
        .unwrap();
    direct_draw.set_lod(surface, 100).unwrap();
    let (lod, levels) = direct_draw.texture_mip_chain(surface).unwrap();
    assert_eq!(lod, 3);
    assert_eq!(
        levels
            .iter()
            .map(|t| (t.desc().width, t.desc().height))
            .collect::<Vec<_>>(),
        vec![(8, 4), (4, 2), (2, 1), (1, 1)]
    );
}

#[test]
fn windowed_primary_updates_coalesce_into_one_native_frame() {
    let (mut direct_draw, mut graphics, factory) = setup();
    direct_draw
        .set_cooperative_level(factory, Some(1), cooperative::NORMAL)
        .unwrap();
    let front = direct_draw
        .create_surface(
            &mut graphics,
            factory,
            SurfaceDesc::simple(0, 0, PixelFormat::Xrgb8888, caps::PRIMARY),
        )
        .unwrap();
    let view = surface_view(front, Version::V7);
    assert!(!direct_draw.has_pending_presentation());

    let lock = direct_draw
        .lock(&mut graphics, view, None, lock_flags::WRITE_ONLY)
        .unwrap();
    direct_draw
        .unlock(
            &mut graphics,
            view,
            UnlockSelector::Rect(None),
            Some(PixelData {
                bytes: lock.bytes,
                pitch: lock.pitch,
            }),
        )
        .unwrap();
    assert!(direct_draw.has_pending_presentation());

    for value in [0x0011_2233, 0x0044_5566] {
        direct_draw
            .blit(
                &mut graphics,
                front,
                None,
                None,
                None,
                BlitEffects {
                    operation: BlitOp::Fill(value),
                    ..BlitEffects::default()
                },
            )
            .unwrap();
    }
    let backing = direct_draw.surface_for_draw(front).unwrap().texture;
    direct_draw.mark_primary_texture(&backing);
    assert!(direct_draw.present_pending(&mut graphics).unwrap());
    assert!(!direct_draw.has_pending_presentation());
    assert!(!direct_draw.present_pending(&mut graphics).unwrap());
    assert!(matches!(
        graphics.take_commands().as_slice(),
        [Command::Upload { texture, .. }, Command::Blit(first), Command::Blit(second), Command::Present(frame)]
            if *texture == backing && first.target == backing && second.target == backing && frame.texture == backing
    ));

    direct_draw.mark_primary_texture(&backing);
    direct_draw.present(&mut graphics, front).unwrap();
    assert!(!direct_draw.present_pending(&mut graphics).unwrap());
    assert!(matches!(
        graphics.take_commands().as_slice(),
        [Command::Present(_)]
    ));
}
