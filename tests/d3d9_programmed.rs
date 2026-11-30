use ringdx::direct3d::programmed::Version::{D3d9 as Base, D3d9Ex as Extended};
use ringdx::direct3d::programmed::{
    D3d9ExRequest as Ex, D3d9ExResponse, D3d9Request as D3d9, D3d9Response, Error, ExImageFamily,
    Handle, ImageSpec, LockFlags, Pool, Presentation, QueryKind, Request, Response, Session,
    SurfacePoint, SwapEffect, Usage,
};
use ringdx::graphics::{Command, Graphics, PixelData, PixelFormat, Rect, TextureDesc};

fn handle(response: Response) -> Handle {
    match response {
        Response::Handle(handle) => handle,
        other => panic!("expected a handle, got {other:?}"),
    }
}

fn ex(
    session: &mut Session,
    graphics: &mut Graphics,
    request: Ex,
) -> Result<D3d9ExResponse, Error> {
    match session.call(graphics, Request::D3d9Ex { request })? {
        Response::D3d9Ex(response) => Ok(response),
        other => panic!("expected a Direct3D 9Ex response, got {other:?}"),
    }
}

fn d3d9(
    session: &mut Session,
    graphics: &mut Graphics,
    request: D3d9,
) -> Result<D3d9Response, Error> {
    match session.call(graphics, Request::D3d9 { request })? {
        Response::D3d9(response) => Ok(response),
        other => panic!("expected a Direct3D 9 response, got {other:?}"),
    }
}

fn presentation(format: PixelFormat, swap_effect: SwapEffect) -> Presentation {
    Presentation {
        flags: 0,
        refresh_hz: 0,
        device_window: None,
        sample_count: 1,
        sample_quality: 0,
        width: 8,
        height: 8,
        format,
        back_buffer_count: 1,
        windowed: true,
        interval: 0,
        swap_effect,
        depth: None,
    }
}

fn create_device(
    session: &mut Session,
    graphics: &mut Graphics,
    version: ringdx::direct3d::programmed::Version,
    parameters: Presentation,
) -> Handle {
    let factory = handle(
        session
            .call(graphics, Request::CreateFactory { version })
            .unwrap(),
    );
    handle(
        session
            .call(
                graphics,
                Request::CreateDevice {
                    creation: Default::default(),
                    factory,
                    presentation: parameters,
                },
            )
            .unwrap(),
    )
}

fn surface(
    session: &mut Session,
    graphics: &mut Graphics,
    device: Handle,
    spec: ImageSpec,
) -> Handle {
    handle(
        session
            .call(graphics, Request::CreateImage { device, spec })
            .unwrap(),
    )
}

fn spec(format: PixelFormat, width: u32, height: u32, pool: Pool, usage: u32) -> ImageSpec {
    ImageSpec {
        sample_count: 1,
        sample_quality: 0,
        desc: TextureDesc {
            width,
            height,
            format,
        },
        levels: 1,
        pool,
        usage: Usage(usage),
        lockable: true,
        surface: true,
    }
}

fn lock(
    session: &mut Session,
    graphics: &mut Graphics,
    device: Handle,
    image: Handle,
) -> Result<ringdx::direct3d::programmed::ImageLease, Error> {
    let response = session.call(
        graphics,
        Request::LockImage {
            device,
            image,
            level: 0,
            rect: None,
            flags: LockFlags::default(),
        },
    )?;
    match response {
        Response::ImageLease(lease) => Ok(lease),
        other => panic!("expected an image lease, got {other:?}"),
    }
}

fn unlock(
    session: &mut Session,
    graphics: &mut Graphics,
    device: Handle,
    image: Handle,
    token: u64,
    pixels: PixelData,
) {
    session
        .call(
            graphics,
            Request::UnlockImage {
                device,
                image,
                level: 0,
                token,
                pixels: Some(pixels),
            },
        )
        .unwrap();
}

#[test]
fn update_surface_uploads_exact_source_rectangle_and_render_target_readback_preserves_pitch() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let format = PixelFormat::Argb8888;
    let device = create_device(
        &mut session,
        &mut graphics,
        Base,
        presentation(format, SwapEffect::Copy),
    );
    let source = surface(
        &mut session,
        &mut graphics,
        device,
        spec(format, 4, 3, Pool::SystemMem, 0),
    );
    let target = surface(
        &mut session,
        &mut graphics,
        device,
        spec(format, 6, 4, Pool::Default, Usage::RENDER_TARGET),
    );
    let mut map = lock(&mut session, &mut graphics, device, source).unwrap();
    for (i, texel) in map.pixels.bytes.chunks_exact_mut(4).enumerate() {
        texel.copy_from_slice(&[i as u8, 17, 29, 255]);
    }
    unlock(
        &mut session,
        &mut graphics,
        device,
        source,
        map.token,
        map.pixels,
    );

    let source_rect = Rect::new(1, 1, 3, 3);
    let invalid = D3d9::UpdateSurface {
        device,
        source,
        source_rect: Some(source_rect),
        target,
        destination: Some(SurfacePoint { x: i32::MAX, y: 0 }),
    };
    assert_eq!(
        d3d9(&mut session, &mut graphics, invalid).unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(graphics.sequence(), 0);

    let destination = Rect::new(3, 1, 5, 3);
    let transfer = D3d9::UpdateSurface {
        device,
        source,
        source_rect: Some(source_rect),
        target,
        destination: Some(SurfacePoint { x: 3, y: 1 }),
    };
    d3d9(&mut session, &mut graphics, transfer).unwrap();
    let commands = graphics.take_commands();
    let [Command::Upload { rect, pixels, .. }] = commands.as_slice() else {
        panic!("expected one GPU upload, got {commands:?}");
    };
    assert_eq!(*rect, destination);
    assert_eq!(pixels.pitch, 8);
    assert_eq!(
        pixels.bytes,
        vec![
            5, 17, 29, 255, 6, 17, 29, 255, 9, 17, 29, 255, 10, 17, 29, 255
        ]
    );

    let staging = surface(
        &mut session,
        &mut graphics,
        device,
        spec(format, 6, 4, Pool::SystemMem, 0),
    );
    d3d9(
        &mut session,
        &mut graphics,
        D3d9::GetRenderTargetData {
            device,
            source: target,
            target: staging,
        },
    )
    .unwrap();
    let map = lock(&mut session, &mut graphics, device, staging).unwrap();
    assert_eq!(map.pixels.pitch, 24);
    assert_eq!(&map.pixels.bytes[24 + 12..24 + 20], &pixels.bytes[0..8]);
    assert_eq!(&map.pixels.bytes[48 + 12..48 + 20], &pixels.bytes[8..16]);
}

#[test]
fn flip_ex_rejects_invalid_shapes_and_only_accepted_frames_count() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let parameters = presentation(PixelFormat::Xrgb8888, SwapEffect::FlipEx);
    let device = create_device(&mut session, &mut graphics, Extended, parameters);
    let before = graphics.sequence();
    assert_eq!(
        ex(
            &mut session,
            &mut graphics,
            Ex::PresentEx {
                device,
                source: Some(Rect::new(0, 0, 8, 8)),
                destination: None,
                dirty_rects: None,
                window_override: None,
                flags: 0,
            }
        ),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(graphics.sequence(), before);

    ex(
        &mut session,
        &mut graphics,
        Ex::SetMaximumFrameLatency { device, frames: 1 },
    )
    .unwrap();
    let present = |flags| Ex::PresentEx {
        device,
        source: None,
        destination: None,
        dirty_rects: None,
        window_override: None,
        flags,
    };
    assert_eq!(
        ex(&mut session, &mut graphics, present(0)),
        Ok(D3d9ExResponse::Present {
            hresult: 0,
            count: 1
        })
    );
    let serial = graphics.sequence();
    assert_eq!(
        ex(&mut session, &mut graphics, present(1)),
        Err(Error::WAS_STILL_DRAWING)
    );
    assert_eq!(
        ex(&mut session, &mut graphics, present(0)),
        Err(Error::WaitForGpu { through: serial })
    );
    assert_eq!(graphics.sequence(), serial);

    ex(
        &mut session,
        &mut graphics,
        Ex::SetWindowState {
            device,
            occluded: true,
            mode_changed: false,
        },
    )
    .unwrap();
    assert_eq!(
        ex(&mut session, &mut graphics, present(1)),
        Ok(D3d9ExResponse::Present {
            hresult: 0x0876_0878,
            count: 1
        })
    );
    assert_eq!(graphics.sequence(), serial);
    assert_eq!(
        ex(
            &mut session,
            &mut graphics,
            Ex::GetLastPresentCount {
                device,
                swap_chain: None
            }
        ),
        Ok(D3d9ExResponse::Count(1))
    );

    graphics.complete_through(serial);
    ex(
        &mut session,
        &mut graphics,
        Ex::SetWindowState {
            device,
            occluded: false,
            mode_changed: false,
        },
    )
    .unwrap();
    assert_eq!(
        ex(&mut session, &mut graphics, present(4)),
        Ok(D3d9ExResponse::Present {
            hresult: 0,
            count: 2
        })
    );
    let commands = graphics.take_commands();
    assert!(matches!(
        commands.as_slice(),
        [Command::Present(_), Command::Fence]
    ));
}

#[test]
fn front_buffer_readbacks_convert_bgra_with_opaque_alpha_and_reuse_the_staging_surface() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let format = PixelFormat::Xrgb8888;
    let device = create_device(
        &mut session,
        &mut graphics,
        Base,
        presentation(format, SwapEffect::Copy),
    );
    let back = handle(
        session
            .call(
                &mut graphics,
                Request::BackBuffer {
                    device,
                    chain: None,
                    index: 0,
                },
            )
            .unwrap(),
    );
    d3d9(
        &mut session,
        &mut graphics,
        D3d9::ColorFill {
            device,
            target: back,
            rect: None,
            color: 0x000a_141e,
        },
    )
    .unwrap();
    session
        .call(
            &mut graphics,
            Request::Present {
                device,
                chain: None,
                source: None,
                destination: None,
                nonblocking: false,
            },
        )
        .unwrap();

    let staging = surface(
        &mut session,
        &mut graphics,
        device,
        spec(PixelFormat::Argb8888, 8, 8, Pool::SystemMem, 0),
    );
    let request = D3d9::GetFrontBufferData {
        device,
        swap_chain: None,
        target: staging,
    };
    let Error::Readback { texture } =
        d3d9(&mut session, &mut graphics, request.clone()).unwrap_err()
    else {
        panic!("expected a readback of the recorded front buffer");
    };
    let commands = graphics.take_commands();
    let Some(Command::Present(last)) = commands.last() else {
        panic!("expected a present command");
    };
    assert_eq!(texture.id(), last.texture.id());
    let native_pixel = [30, 20, 10, 0];
    let pixels = PixelData {
        bytes: native_pixel.repeat(64),
        pitch: 32,
    };
    assert!(
        graphics
            .install_readback(&texture, graphics.texture_revision(&texture), pixels)
            .unwrap()
    );
    d3d9(&mut session, &mut graphics, request).unwrap();
    let map = lock(&mut session, &mut graphics, device, staging).unwrap();
    assert_eq!(map.pixels.bytes, [30, 20, 10, 255].repeat(64));
}

#[test]
fn linear_presentation_uses_a_host_independent_srgb_curve_only_on_eligible_surface() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let device = create_device(
        &mut session,
        &mut graphics,
        Extended,
        presentation(PixelFormat::Xrgb8888, SwapEffect::FlipEx),
    );
    ex(
        &mut session,
        &mut graphics,
        Ex::PresentEx {
            device,
            source: None,
            destination: None,
            dirty_rects: None,
            window_override: None,
            flags: 2,
        },
    )
    .unwrap();
    let commands = graphics.take_commands();
    let [Command::Present(output)] = commands.as_slice() else {
        panic!("expected one converted present");
    };
    let ramp = output.gamma.as_ref().unwrap();
    assert_eq!(ramp[0], [0; 3]);
    assert_eq!(ramp[255], [u16::MAX; 3]);
    assert_eq!(ramp[64], [35262; 3]);
}

#[test]
fn ex_sharing_reuses_one_backing_and_tokens_cannot_cross_sessions() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let mut foreign = Session::new();
    let parameters = presentation(PixelFormat::Argb8888, SwapEffect::Discard);
    let a = create_device(&mut session, &mut graphics, Extended, parameters);
    let b = create_device(&mut session, &mut graphics, Extended, parameters);
    let isolated = create_device(&mut foreign, &mut graphics, Extended, parameters);
    let image = spec(parameters.format, 4, 4, Pool::Default, 0);
    let create = |device, image, shared| Ex::CreateImageEx {
        device,
        family: ExImageFamily::OffscreenPlainEx,
        image,
        shared,
    };

    let before = graphics.allocated_bytes();
    let D3d9ExResponse::Image {
        resource: a_image,
        shared: Some(token),
    } = ex(
        &mut session,
        &mut graphics,
        create(a, image, Some(Handle(0))),
    )
    .unwrap()
    else {
        panic!("export did not provide a sharing handle");
    };
    let after_export = graphics.allocated_bytes();
    assert_eq!(after_export - before, 64);
    assert_eq!(
        ex(
            &mut foreign,
            &mut graphics,
            create(isolated, image, Some(token))
        ),
        Err(Error::INVALID_CALL)
    );
    let mismatch = ImageSpec {
        sample_count: 1,
        sample_quality: 0,
        desc: TextureDesc {
            width: 3,
            ..image.desc
        },
        ..image
    };
    assert_eq!(
        ex(
            &mut session,
            &mut graphics,
            create(b, mismatch, Some(token))
        ),
        Err(Error::INVALID_CALL)
    );

    let D3d9ExResponse::Image {
        resource: b_image, ..
    } = ex(&mut session, &mut graphics, create(b, image, Some(token))).unwrap()
    else {
        panic!("opening the token did not provide an image");
    };
    assert_eq!(graphics.allocated_bytes(), after_export);
    assert_eq!(
        session.surface_texture(a, a_image, 0).unwrap().id(),
        session.surface_texture(b, b_image, 0).unwrap().id()
    );
    assert_eq!(
        lock(&mut session, &mut graphics, b, b_image),
        Err(Error::INVALID_CALL)
    );
    let mut image_map = lock(&mut session, &mut graphics, a, a_image).unwrap();
    image_map.pixels.bytes[..4].copy_from_slice(&[1, 23, 45, 67]);
    unlock(
        &mut session,
        &mut graphics,
        a,
        a_image,
        image_map.token,
        image_map.pixels,
    );
    let abandoned = lock(&mut session, &mut graphics, a, a_image).unwrap();
    assert_eq!(
        session.surface_texture(b, b_image, 0).unwrap_err(),
        Error::INVALID_CALL
    );
    session
        .call(&mut graphics, Request::Release { handle: a_image })
        .unwrap();
    drop(abandoned);
    ex(
        &mut session,
        &mut graphics,
        Ex::CloseSharedHandle { shared: token },
    )
    .unwrap();
    assert_eq!(
        ex(&mut session, &mut graphics, create(b, image, Some(token))),
        Err(Error::INVALID_CALL)
    );
    let texture = session.surface_texture(b, b_image, 0).unwrap();
    assert_eq!(
        &graphics.pixels(&texture).unwrap().bytes[..4],
        &[1, 23, 45, 67]
    );
}

#[test]
fn live_query_keeps_its_device_and_releases_it_at_zero_references() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let device = create_device(
        &mut session,
        &mut graphics,
        Base,
        presentation(PixelFormat::Argb8888, SwapEffect::Copy),
    );
    let D3d9Response::Handle(query) = d3d9(
        &mut session,
        &mut graphics,
        D3d9::CreateQuery {
            device,
            kind: QueryKind::Event,
        },
    )
    .unwrap() else {
        panic!("create query did not return a handle");
    };
    assert!(matches!(
        session.call(&mut graphics, Request::Release { handle: device }),
        Ok(Response::Number(0))
    ));
    d3d9(
        &mut session,
        &mut graphics,
        D3d9::IssueQuery { query, flags: 1 },
    )
    .unwrap();
    assert!(matches!(
        d3d9(&mut session, &mut graphics, D3d9::ReleaseQuery { query }),
        Ok(D3d9Response::Number(0))
    ));
    assert_eq!(
        session
            .call(&mut graphics, Request::DeviceStatus { device })
            .unwrap_err(),
        Error::INVALID_CALL
    );
}

#[test]
fn state_block_restores_stream_frequency_and_preserves_the_current_framebuffer() {
    let mut session = Session::new();
    let mut graphics = Graphics::new();
    let format = PixelFormat::Argb8888;
    let device = create_device(
        &mut session,
        &mut graphics,
        Base,
        presentation(format, SwapEffect::Copy),
    );
    let raw_frequency = 0x4000_0002;
    let set_frequency = |setting| D3d9::SetStreamSourceFreq {
        device,
        stream: 0,
        setting,
    };
    d3d9(&mut session, &mut graphics, set_frequency(raw_frequency)).unwrap();
    let block = handle(
        session
            .call(&mut graphics, Request::CaptureState { device })
            .unwrap(),
    );

    d3d9(&mut session, &mut graphics, set_frequency(1)).unwrap();
    let replacement = surface(
        &mut session,
        &mut graphics,
        device,
        spec(format, 8, 8, Pool::Default, Usage::RENDER_TARGET),
    );
    session
        .call(
            &mut graphics,
            Request::SetRenderTarget {
                device,
                slot: 0,
                target: Some(replacement),
            },
        )
        .unwrap();
    session
        .call(&mut graphics, Request::ApplyState { device, block })
        .unwrap();

    assert!(matches!(
        d3d9(&mut session, &mut graphics, D3d9::GetStreamSourceFreq { device, stream: 0 }),
        Ok(D3d9Response::Number(restored)) if restored == raw_frequency
    ));
    assert!(matches!(
        session.call(&mut graphics, Request::GetRenderTarget { device, slot: 0 }),
        Ok(Response::OptionalHandle(Some(current))) if current == replacement
    ));
}

#[test]
fn a_programmed_session_keeps_its_original_graphics_domain() {
    let mut session = Session::new();
    let mut graphics = Graphics::new();
    let mut foreign = Graphics::new();
    let device = create_device(
        &mut session,
        &mut graphics,
        Base,
        presentation(PixelFormat::Argb8888, SwapEffect::Copy),
    );
    let clear = Request::Clear {
        device,
        rects: Vec::new(),
        color: Some(0xffee0099),
        depth: None,
        stencil: None,
    };

    assert_eq!(
        session.call(&mut foreign, clear.clone()).unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(foreign.sequence(), 0);
    assert!(foreign.take_commands().is_empty());

    session.call(&mut graphics, clear).unwrap();
    assert!(matches!(
        graphics.take_commands().as_slice(),
        [Command::Clear(_)]
    ));
}

#[test]
fn operational_ex_resize_preserves_queries_and_a_hung_reset_invalidates_the_previous_epoch() {
    use ringdx::direct3d::programmed::DeviceStatus;

    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let mut parameters = presentation(PixelFormat::Argb8888, SwapEffect::FlipEx);
    let device = create_device(&mut session, &mut graphics, Extended, parameters);
    let D3d9Response::Handle(query) = d3d9(
        &mut session,
        &mut graphics,
        D3d9::CreateQuery {
            device,
            kind: QueryKind::Event,
        },
    )
    .unwrap() else {
        panic!("create query did not return a handle");
    };
    d3d9(
        &mut session,
        &mut graphics,
        D3d9::IssueQuery { query, flags: 1 },
    )
    .unwrap();
    let issued_at = graphics.sequence();
    parameters.width *= 2;
    ex(
        &mut session,
        &mut graphics,
        Ex::ResetEx {
            device,
            presentation: parameters,
            fullscreen_mode: None,
        },
    )
    .unwrap();
    graphics.complete_through(issued_at);
    let poll = D3d9::GetQueryData {
        query,
        size: 4,
        flags: 0,
    };
    assert!(
        matches!(d3d9(&mut session, &mut graphics, poll.clone()), Ok(D3d9Response::QueryData(data)) if data.hresult == 0 && data.data == Some(1))
    );

    session
        .call(
            &mut graphics,
            Request::SetDeviceStatus {
                device,
                status: DeviceStatus::Hung,
            },
        )
        .unwrap();
    assert!(matches!(
        d3d9(
            &mut session,
            &mut graphics,
            D3d9::TestCooperativeLevel { device }
        ),
        Ok(D3d9Response::Unit)
    ));
    assert_eq!(
        ex(&mut session, &mut graphics, Ex::CheckDeviceState { device }),
        Err(Error::DEVICE_HUNG)
    );
    ex(
        &mut session,
        &mut graphics,
        Ex::ResetEx {
            device,
            presentation: parameters,
            fullscreen_mode: None,
        },
    )
    .unwrap();
    assert_eq!(
        d3d9(&mut session, &mut graphics, poll).unwrap_err(),
        Error::INVALID_CALL
    );
    assert!(matches!(
        d3d9(&mut session, &mut graphics, D3d9::ReleaseQuery { query }),
        Ok(D3d9Response::Number(0))
    ));
}

#[test]
fn caller_memory_leases_wrap_one_shared_cpu_backing_at_the_native_pitch() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let parameters = presentation(PixelFormat::Argb8888, SwapEffect::FlipEx);
    let first = create_device(&mut session, &mut graphics, Extended, parameters);
    let second = create_device(&mut session, &mut graphics, Extended, parameters);
    let image = ImageSpec {
        surface: false,
        ..spec(PixelFormat::Rgb565, 3, 2, Pool::SystemMem, 0)
    };
    let create_memory = |pitch, bytes| Ex::CreateSystemMemoryLease {
        device: first,
        desc: image.desc,
        pixels: PixelData { bytes, pitch },
    };
    assert_eq!(
        ex(&mut session, &mut graphics, create_memory(8, vec![0; 16])),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ex(&mut session, &mut graphics, create_memory(6, vec![0; 11])),
        Err(Error::INVALID_CALL)
    );
    let before = graphics.allocated_bytes();
    let data: Vec<_> = (1..=12).collect();
    let D3d9ExResponse::MemoryLease(lease) =
        ex(&mut session, &mut graphics, create_memory(6, data)).unwrap()
    else {
        panic!("expected a caller memory lease");
    };

    let open = |device, image, lease| Ex::CreateImageEx {
        device,
        family: ExImageFamily::Texture,
        image,
        shared: Some(lease),
    };
    assert_eq!(
        ex(&mut session, &mut graphics, open(first, image, Handle(0))),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ex(
            &mut session,
            &mut graphics,
            open(first, ImageSpec { levels: 0, ..image }, lease)
        ),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ex(
            &mut session,
            &mut graphics,
            open(
                first,
                ImageSpec {
                    pool: Pool::Default,
                    ..image
                },
                lease
            )
        ),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ex(
            &mut session,
            &mut graphics,
            Ex::CloseSharedHandle { shared: lease }
        ),
        Err(Error::INVALID_CALL)
    );
    let D3d9ExResponse::Image { resource: a, .. } =
        ex(&mut session, &mut graphics, open(first, image, lease)).unwrap()
    else {
        panic!("expected a texture over the lease");
    };
    let D3d9ExResponse::Image { resource: b, .. } =
        ex(&mut session, &mut graphics, open(second, image, lease)).unwrap()
    else {
        panic!("expected a second texture over the lease");
    };
    assert_eq!(graphics.allocated_bytes(), before);
    assert!(!graphics.has_commands());

    let rect = Some(Rect::new(1, 0, 2, 2));
    let Response::ImageLease(mut partial) = session
        .call(
            &mut graphics,
            Request::LockImage {
                device: first,
                image: a,
                level: 0,
                rect,
                flags: LockFlags::default(),
            },
        )
        .unwrap()
    else {
        panic!("expected a partial map over the caller bytes");
    };
    assert_eq!(partial.pixels.pitch, 6);
    assert_eq!(partial.pixels.bytes, vec![3, 4, 0, 0, 0, 0, 9, 10]);
    let read = Ex::ReadSystemMemoryLease { lease };
    let write = Ex::WriteSystemMemoryLease {
        lease,
        pixels: PixelData {
            pitch: 6,
            bytes: vec![1; 12],
        },
    };
    assert_eq!(
        ex(&mut session, &mut graphics, read.clone()),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ex(&mut session, &mut graphics, write.clone()),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        lock(&mut session, &mut graphics, second, b),
        Err(Error::INVALID_CALL)
    );
    partial
        .pixels
        .bytes
        .copy_from_slice(&[30, 40, 50, 50, 50, 50, 90, 100]);
    unlock(
        &mut session,
        &mut graphics,
        first,
        a,
        partial.token,
        partial.pixels,
    );
    let patched = vec![1, 2, 30, 40, 5, 6, 7, 8, 90, 100, 11, 12];
    assert_eq!(
        ex(&mut session, &mut graphics, read.clone()),
        Ok(D3d9ExResponse::Pixels(PixelData {
            pitch: 6,
            bytes: patched
        }))
    );
    ex(&mut session, &mut graphics, write).unwrap();
    ex(
        &mut session,
        &mut graphics,
        Ex::CloseSystemMemoryLease { lease },
    )
    .unwrap();
    assert_eq!(
        ex(&mut session, &mut graphics, read),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ex(&mut session, &mut graphics, open(first, image, lease)),
        Err(Error::INVALID_CALL)
    );

    let target = surface(
        &mut session,
        &mut graphics,
        second,
        ImageSpec {
            pool: Pool::Default,
            ..image
        },
    );
    session
        .call(
            &mut graphics,
            Request::UpdateTexture {
                device: second,
                source: b,
                target,
            },
        )
        .unwrap();
    let transfer = graphics.take_commands();
    let [Command::Upload { pixels, .. }] = transfer.as_slice() else {
        panic!("expected one GPU upload from caller memory, got {transfer:?}");
    };
    assert_eq!(pixels.pitch, 6);
    assert_eq!(pixels.bytes, vec![1; 12]);
}

#[test]
fn physical_loss_uses_the_owning_device_version_and_allows_existing_caller_memory_access() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let parameters = presentation(PixelFormat::Argb8888, SwapEffect::Copy);
    let base = create_device(&mut session, &mut graphics, Base, parameters);
    let extended = create_device(&mut session, &mut graphics, Extended, parameters);
    let image = ImageSpec {
        surface: false,
        ..spec(PixelFormat::Argb8888, 1, 1, Pool::SystemMem, 0)
    };
    let input = PixelData {
        pitch: 4,
        bytes: vec![1, 2, 3, 4],
    };
    let D3d9ExResponse::MemoryLease(lease) = ex(
        &mut session,
        &mut graphics,
        Ex::CreateSystemMemoryLease {
            device: extended,
            desc: image.desc,
            pixels: input.clone(),
        },
    )
    .unwrap() else {
        panic!("expected a caller memory lease");
    };
    let D3d9ExResponse::Image { resource, .. } = ex(
        &mut session,
        &mut graphics,
        Ex::CreateImageEx {
            device: extended,
            family: ExImageFamily::Texture,
            image,
            shared: Some(lease),
        },
    )
    .unwrap() else {
        panic!("expected an image over caller memory");
    };
    let mut mapped = lock(&mut session, &mut graphics, extended, resource).unwrap();
    let D3d9Response::Handle(query) = d3d9(
        &mut session,
        &mut graphics,
        D3d9::CreateQuery {
            device: extended,
            kind: QueryKind::Event,
        },
    )
    .unwrap() else {
        panic!("expected an Ex Event query");
    };

    let sequence = graphics.sequence();
    for (device, expected) in [
        (base, Error::DEVICE_LOST),
        (extended, Error::DEVICE_REMOVED),
    ] {
        let clear = Request::Clear {
            device,
            rects: Vec::new(),
            color: Some(0xff00_0000),
            depth: None,
            stencil: None,
        };
        assert_eq!(
            session
                .call_after_backend_loss(&mut graphics, clear)
                .unwrap_err(),
            expected
        );
        let create = Request::CreateImage {
            device,
            spec: image,
        };
        let created = session.call_after_backend_loss(&mut graphics, create);
        if device == base {
            assert!(matches!(created, Ok(Response::Handle(_))));
        } else {
            assert_eq!(created.unwrap_err(), expected);
        }
        let issue = Request::D3d9 {
            request: D3d9::CreateQuery {
                device,
                kind: QueryKind::Event,
            },
        };
        assert_eq!(
            session
                .call_after_backend_loss(&mut graphics, issue)
                .unwrap_err(),
            expected
        );
    }
    let issue = Request::D3d9 {
        request: D3d9::IssueQuery { query, flags: 1 },
    };
    assert_eq!(
        session
            .call_after_backend_loss(&mut graphics, issue)
            .unwrap_err(),
        Error::DEVICE_REMOVED
    );
    mapped.pixels.bytes[0] = 41;
    let unlock = Request::UnlockImage {
        device: extended,
        image: resource,
        level: 0,
        token: mapped.token,
        pixels: Some(mapped.pixels),
    };
    session
        .call_after_backend_loss(&mut graphics, unlock)
        .unwrap();
    let read = Request::D3d9Ex {
        request: Ex::ReadSystemMemoryLease { lease },
    };
    assert!(
        matches!(session.call_after_backend_loss(&mut graphics, read),
        Ok(Response::D3d9Ex(D3d9ExResponse::Pixels(pixels))) if pixels.bytes == vec![41, 2, 3, 4])
    );
    let write = Request::D3d9Ex {
        request: Ex::WriteSystemMemoryLease {
            lease,
            pixels: input,
        },
    };
    session
        .call_after_backend_loss(&mut graphics, write)
        .unwrap();
    let close = Request::D3d9Ex {
        request: Ex::CloseSystemMemoryLease { lease },
    };
    session
        .call_after_backend_loss(&mut graphics, close)
        .unwrap();
    assert_eq!(graphics.sequence(), sequence);
}

#[test]
fn base_and_extended_interfaces_share_the_identity_and_reference_count_of_their_object() {
    use ringdx::direct3d::programmed::Interface9;
    let mut session = Session::new();
    let mut graphics = Graphics::new();
    for version in [Base, Extended] {
        let factory = handle(
            session
                .call(&mut graphics, Request::CreateFactory { version })
                .unwrap(),
        );
        let device = handle(
            session
                .call(
                    &mut graphics,
                    Request::CreateDevice {
                        creation: Default::default(),
                        factory,
                        presentation: presentation(PixelFormat::Xrgb8888, SwapEffect::Discard),
                    },
                )
                .unwrap(),
        );
        let chain = handle(
            session
                .call(
                    &mut graphics,
                    Request::D3d9Ex {
                        request: Ex::GetSwapChain { device, index: 0 },
                    },
                )
                .unwrap(),
        );
        for (object, inherited, extended) in [
            (factory, Interface9::Factory, Interface9::FactoryEx),
            (device, Interface9::Device, Interface9::DeviceEx),
            (chain, Interface9::SwapChain, Interface9::SwapChainEx),
        ] {
            for interface in [Interface9::Unknown, inherited, extended, Interface9::Other] {
                let result = session.call(
                    &mut graphics,
                    Request::D3d9Ex {
                        request: Ex::QueryInterface { object, interface },
                    },
                );
                if interface == Interface9::Other || (interface == extended && version == Base) {
                    assert_eq!(result.unwrap_err(), Error::NO_INTERFACE);
                } else {
                    assert_eq!(handle(result.unwrap()), object);
                    session
                        .call(&mut graphics, Request::Release { handle: object })
                        .unwrap();
                }
            }
        }
        let second = handle(
            session
                .call(
                    &mut graphics,
                    Request::D3d9Ex {
                        request: Ex::GetSwapChain { device, index: 0 },
                    },
                )
                .unwrap(),
        );
        assert_eq!(second, chain);
        let back = |swap_chain| Request::BackBuffer {
            device,
            chain: swap_chain,
            index: 0,
        };
        assert_eq!(
            handle(session.call(&mut graphics, back(None)).unwrap()),
            handle(session.call(&mut graphics, back(Some(chain))).unwrap())
        );
    }
}

#[test]
fn hung_reset_discards_default_contents_and_preserves_system_memory() {
    use ringdx::direct3d::programmed::DeviceStatus;
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let parameters = presentation(PixelFormat::Argb8888, SwapEffect::FlipEx);
    let device = create_device(&mut session, &mut graphics, Extended, parameters);
    let mut images = Vec::new();
    for pool in [Pool::Default, Pool::SystemMem] {
        let image = surface(
            &mut session,
            &mut graphics,
            device,
            spec(PixelFormat::Argb8888, 2, 2, pool, 0),
        );
        let mut lease = lock(&mut session, &mut graphics, device, image).unwrap();
        lease.pixels.bytes.fill(0x3c);
        unlock(
            &mut session,
            &mut graphics,
            device,
            image,
            lease.token,
            lease.pixels,
        );
        images.push(image);
    }
    for hung in [false, true] {
        if hung {
            session
                .call(
                    &mut graphics,
                    Request::SetDeviceStatus {
                        device,
                        status: DeviceStatus::Hung,
                    },
                )
                .unwrap();
        }
        ex(
            &mut session,
            &mut graphics,
            Ex::ResetEx {
                device,
                presentation: parameters,
                fullscreen_mode: None,
            },
        )
        .unwrap();
        for (i, &image) in images.iter().enumerate() {
            let lease = lock(&mut session, &mut graphics, device, image).unwrap();
            let expected = if hung && i == 0 { 0 } else { 0x3c };
            assert!(lease.pixels.bytes.iter().all(|&b| b == expected));
            unlock(
                &mut session,
                &mut graphics,
                device,
                image,
                lease.token,
                lease.pixels,
            );
        }
    }
}

#[test]
fn recorded_state_blocks_apply_only_written_values_and_recapture_in_place() {
    use ringdx::direct3d::StateBlockKind;
    use ringdx::direct3d::programmed::Version;
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = create_device(
        &mut session,
        &mut gfx,
        Version::D3d9,
        presentation(PixelFormat::Xrgb8888, SwapEffect::Discard),
    );
    let mut call = |op| session.call(&mut gfx, op);
    let set = |state, value| Request::SetRenderState {
        device,
        state,
        value,
    };
    let get = |state| Request::GetRenderState { device, state };
    call(Request::BeginStateBlock { device }).unwrap();
    assert_eq!(
        call(Request::BeginStateBlock { device }).unwrap_err(),
        Error::INVALID_CALL
    );
    call(set(22, 1)).unwrap();
    call(set(24, 16)).unwrap();
    call(set(24, 128)).unwrap();
    assert!(matches!(call(get(24)).unwrap(), Response::Number(0)));
    let recorded = handle(call(Request::EndStateBlock { device }).unwrap());
    call(set(25, 4)).unwrap();
    call(Request::ApplyState {
        device,
        block: recorded,
    })
    .unwrap();
    assert!(matches!(call(get(24)).unwrap(), Response::Number(128)));
    assert!(matches!(call(get(22)).unwrap(), Response::Number(1)));
    assert!(matches!(call(get(25)).unwrap(), Response::Number(4)));
    call(set(24, 32)).unwrap();
    call(Request::RecaptureState {
        device,
        block: recorded,
    })
    .unwrap();
    let pixels = handle(
        call(Request::CreateStateBlock {
            device,
            scope: StateBlockKind::Pixel,
        })
        .unwrap(),
    );
    call(set(22, 2)).unwrap();
    call(set(24, 7)).unwrap();
    call(Request::ApplyState {
        device,
        block: pixels,
    })
    .unwrap();
    assert!(matches!(call(get(24)).unwrap(), Response::Number(32)));
    assert!(matches!(call(get(22)).unwrap(), Response::Number(2)));
    call(Request::ApplyState {
        device,
        block: recorded,
    })
    .unwrap();
    assert!(matches!(call(get(22)).unwrap(), Response::Number(1)));
}

#[test]
fn validation_checks_the_current_depth_attachment_without_submitting_a_draw() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let device = create_device(
        &mut session,
        &mut graphics,
        Base,
        presentation(PixelFormat::Argb8888, SwapEffect::Discard),
    );
    assert!(matches!(
        session.call(&mut graphics, Request::ValidateDevice { device }),
        Ok(Response::Number(1))
    ));
    let depth = surface(
        &mut session,
        &mut graphics,
        device,
        ImageSpec {
            lockable: false,
            ..spec(
                PixelFormat::Depth16,
                4,
                8,
                Pool::Default,
                Usage::DEPTH_STENCIL,
            )
        },
    );
    session
        .call(
            &mut graphics,
            Request::SetDepthStencil {
                device,
                surface: Some(depth),
            },
        )
        .unwrap();
    let serial = graphics.sequence();
    assert!(matches!(
        session.call(&mut graphics, Request::ValidateDevice { device }),
        Err(Error::Hresult(0x8876_0821))
    ));
    assert_eq!(graphics.sequence(), serial);
}

#[test]
fn process_vertices_projects_to_the_destination_layout_and_preserves_guard_bytes() {
    use ringdx::direct3d::programmed::StreamSource;
    let mut s = Session::new();
    let mut g = Graphics::new();
    let device = create_device(
        &mut s,
        &mut g,
        Base,
        presentation(PixelFormat::Xrgb8888, SwapEffect::Discard),
    );
    let mut new_buffer = |size, fvf| {
        let D3d9Response::Handle(handle) = d3d9(
            &mut s,
            &mut g,
            D3d9::CreateVertexBuffer {
                device,
                size,
                fvf,
                pool: Pool::Managed,
                usage: Usage::default(),
            },
        )
        .unwrap() else {
            panic!()
        };
        handle
    };
    let input = new_buffer(12, 2);
    let dest = new_buffer(32, 4);
    let lock = |buffer| Request::LockBuffer {
        device,
        buffer,
        offset: 0,
        size: 0,
        flags: LockFlags::default(),
    };
    let mut call = |r| s.call(&mut g, r);
    for (buffer, bytes) in [
        (
            input,
            [-0.5f32, 0.5, 0.25]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect(),
        ),
        (dest, vec![0xbc; 32]),
    ] {
        let Response::BufferLease(lease) = call(lock(buffer)).unwrap() else {
            panic!()
        };
        call(Request::UnlockBuffer {
            device,
            buffer,
            token: lease.token,
            bytes,
        })
        .unwrap();
    }
    call(Request::SetFvf { device, fvf: 2 }).unwrap();
    call(Request::SetStreamSource {
        device,
        slot: 0,
        source: Some(StreamSource {
            buffer: input,
            offset: 0,
            stride: 0,
        }),
    })
    .unwrap();
    let process = |flags| Request::D3d9 {
        request: D3d9::ProcessVertices {
            device,
            source_start: u32::MAX,
            destination_index: 1,
            count: 1,
            destination: dest,
            output_declaration: None,
            flags,
        },
    };
    assert_eq!(
        call(process(LockFlags::DISCARD)).unwrap_err(),
        Error::INVALID_CALL
    );
    call(process(LockFlags::NO_SYSTEM_LOCK | 1)).unwrap();
    let Response::BufferLease(lease) = call(lock(dest)).unwrap() else {
        panic!()
    };
    assert_eq!(&lease.bytes[..16], &[0xbc; 16]);
    assert_eq!(
        &lease.bytes[16..],
        &[2.0f32, 2., 0.25, 1.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
    );
}

#[test]
fn ex_windowed_modes_follow_the_display_and_residency_follows_physical_allocations() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let pp = presentation(PixelFormat::Xrgb8888, SwapEffect::Discard);
    let device = create_device(&mut session, &mut graphics, Extended, pp);
    let query_mode = |session: &mut Session, graphics: &mut Graphics| {
        let D3d9ExResponse::Mode { mode, rotation } = ex(
            session,
            graphics,
            Ex::GetDisplayModeEx {
                device,
                swap_chain: None,
                size: 24,
            },
        )
        .unwrap() else {
            panic!("display mode");
        };
        assert_eq!(rotation, 1);
        (mode.width, mode.height)
    };
    assert_eq!(query_mode(&mut session, &mut graphics), (640, 480));
    let fullscreen = create_device(
        &mut session,
        &mut graphics,
        Extended,
        Presentation {
            width: 320,
            height: 200,
            windowed: false,
            ..pp
        },
    );
    assert_eq!(query_mode(&mut session, &mut graphics), (320, 200));
    session
        .call(&mut graphics, Request::Release { handle: fullscreen })
        .unwrap();
    assert_eq!(query_mode(&mut session, &mut graphics), (640, 480));

    let cpu = surface(
        &mut session,
        &mut graphics,
        device,
        spec(PixelFormat::Depth16Lockable, 4, 4, Pool::Default, 0),
    );
    let gpu = surface(
        &mut session,
        &mut graphics,
        device,
        spec(PixelFormat::Argb8888, 4, 4, Pool::Default, 0),
    );
    let sequence = graphics.sequence();
    for (resources, status) in [(vec![gpu], 0), (vec![gpu, cpu], 0x08760876)] {
        assert_eq!(
            ex(
                &mut session,
                &mut graphics,
                Ex::CheckResourceResidency { device, resources }
            ),
            Ok(D3d9ExResponse::Hresult(status))
        );
    }
    assert_eq!(graphics.sequence(), sequence);
}

#[test]
fn a_single_flip_back_buffer_cannot_expose_an_unfinished_display_read() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let device = create_device(
        &mut session,
        &mut graphics,
        Extended,
        presentation(PixelFormat::Xrgb8888, SwapEffect::FlipEx),
    );
    let present = |flags| Ex::PresentEx {
        device,
        flags,
        source: None,
        destination: None,
        dirty_rects: None,
        window_override: None,
    };
    ex(
        &mut session,
        &mut graphics,
        Ex::SetMaximumFrameLatency { device, frames: 3 },
    )
    .unwrap();
    ex(&mut session, &mut graphics, present(0)).unwrap();
    let serial = graphics.sequence();
    assert_eq!(
        ex(&mut session, &mut graphics, present(1)),
        Err(Error::WAS_STILL_DRAWING)
    );
    assert_eq!(
        ex(&mut session, &mut graphics, present(0)),
        Err(Error::WaitForGpu { through: serial })
    );
    graphics.complete_through(serial);
    ex(&mut session, &mut graphics, present(0x100)).unwrap();
    ex(&mut session, &mut graphics, present(0x101)).unwrap();
}

#[test]
fn lockable_backbuffers_follow_native_presentation_flags() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let mut pp = presentation(PixelFormat::Xrgb8888, SwapEffect::Copy);
    pp.flags = 1;
    pp.device_window = Some(Handle(0x1000));
    let device = create_device(&mut session, &mut graphics, Extended, pp);
    let back = handle(
        session
            .call(
                &mut graphics,
                Request::BackBuffer {
                    device,
                    chain: None,
                    index: 0,
                },
            )
            .unwrap(),
    );
    let lease = lock(&mut session, &mut graphics, device, back).unwrap();
    let present = || Ex::PresentEx {
        device,
        source: None,
        destination: None,
        dirty_rects: None,
        window_override: pp.device_window,
        flags: 0,
    };
    assert_eq!(
        ex(&mut session, &mut graphics, present()),
        Err(Error::INVALID_CALL)
    );
    unlock(
        &mut session,
        &mut graphics,
        device,
        back,
        lease.token,
        lease.pixels,
    );
    ex(&mut session, &mut graphics, present()).unwrap();
    for (parameters, failure) in [
        (
            Presentation {
                swap_effect: SwapEffect::FlipEx,
                ..pp
            },
            Error::INVALID_CALL,
        ),
        (
            Presentation {
                refresh_hz: 60,
                ..pp
            },
            Error::INVALID_CALL,
        ),
        (Presentation { flags: 0x400, ..pp }, Error::NOT_AVAILABLE),
    ] {
        assert_eq!(
            ex(
                &mut session,
                &mut graphics,
                Ex::ResetEx {
                    device,
                    presentation: parameters,
                    fullscreen_mode: None
                }
            ),
            Err(failure)
        );
    }
}

#[test]
fn requested_windowed_blit_statistics_match_native_zeros_and_flip_requires_observed_delivery() {
    let mut graphics = Graphics::new();
    let mut session = Session::new();
    let factory = handle(
        session
            .call(&mut graphics, Request::CreateFactory { version: Extended })
            .unwrap(),
    );
    for effect in [SwapEffect::Copy, SwapEffect::FlipEx] {
        let device = handle(
            session
                .call(
                    &mut graphics,
                    Request::D3d9Ex {
                        request: Ex::CreateDeviceEx {
                            factory,
                            creation: ringdx::direct3d::programmed::CreationParameters {
                                behavior_flags: 0x4040,
                                ..Default::default()
                            },
                            presentation: presentation(PixelFormat::Xrgb8888, effect),
                            fullscreen_mode: None,
                        },
                    },
                )
                .unwrap(),
        );
        let result = ex(
            &mut session,
            &mut graphics,
            Ex::GetPresentStats {
                device,
                swap_chain: None,
            },
        );
        if effect == SwapEffect::FlipEx {
            assert_eq!(result, Err(Error::Hresult(0x88760884)));
        } else {
            assert_eq!(
                result,
                Ok(D3d9ExResponse::Statistics {
                    present_count: 0,
                    present_refresh_count: 0,
                    sync_refresh_count: 0,
                    sync_qpc_time: 0,
                    sync_gpu_time: 0
                })
            );
        }
    }
}
