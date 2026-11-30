use ringdx::{
    direct3d::Matrix,
    direct3d::programmed::{
        BufferLease, BufferType, ConstantValues, CopyImage, D3d8Request, DeviceStatus, Error,
        Handle, ImageSpec, LockFlags, Pool, Presentation, Primitive, Request as R, Response,
        Session, ShaderBinding, StreamSource, SwapEffect, Usage, Version,
    },
    graphics::{Command, Graphics, PixelData, PixelFormat, Rect, TextureDesc},
};

fn presentation() -> Presentation {
    Presentation {
        flags: 0,
        refresh_hz: 0,
        device_window: None,
        sample_count: 1,
        sample_quality: 0,
        width: 32,
        height: 16,
        format: PixelFormat::Xrgb8888,
        back_buffer_count: 1,
        windowed: true,
        interval: 0,
        swap_effect: SwapEffect::Discard,
        depth: None,
    }
}

fn handle(response: Response) -> Handle {
    let Response::Handle(handle) = response else {
        panic!("expected handle, got {response:?}");
    };
    handle
}

fn lease(response: Response) -> BufferLease {
    let Response::BufferLease(lease) = response else {
        panic!("expected buffer lease, got {response:?}");
    };
    lease
}

fn new_device(session: &mut Session, gfx: &mut Graphics, version: Version) -> Handle {
    let factory = handle(session.call(gfx, R::CreateFactory { version }).unwrap());
    handle(
        session
            .call(
                gfx,
                R::CreateDevice {
                    creation: Default::default(),
                    factory,
                    presentation: presentation(),
                },
            )
            .unwrap(),
    )
}

fn stage_triangle(
    session: &mut Session,
    gfx: &mut Graphics,
    device: Handle,
    usage: Usage,
) -> Handle {
    let bytes = [
        -0.5f32,
        -0.5,
        0.5,
        f32::from_bits(0xffff0000),
        0.5,
        -0.5,
        0.5,
        f32::from_bits(0xff00ff00),
        0.0,
        0.5,
        0.5,
        f32::from_bits(0xff0000ff),
    ]
    .into_iter()
    .flat_map(f32::to_le_bytes)
    .collect::<Vec<_>>();
    let buffer = handle(
        session
            .call(
                gfx,
                R::CreateBuffer {
                    device,
                    size: bytes.len() as u32,
                    buffer_type: BufferType::Vertex,
                    pool: Pool::Default,
                    usage,
                },
            )
            .unwrap(),
    );
    let write = lease(
        session
            .call(
                gfx,
                R::LockBuffer {
                    device,
                    buffer,
                    offset: 0,
                    size: 0,
                    flags: LockFlags::default(),
                },
            )
            .unwrap(),
    );
    session
        .call(
            gfx,
            R::UnlockBuffer {
                device,
                buffer,
                token: write.token,
                bytes,
            },
        )
        .unwrap();
    session
        .call(
            gfx,
            R::SetStreamSource {
                device,
                slot: 0,
                source: Some(StreamSource {
                    buffer,
                    offset: 0,
                    stride: 16,
                }),
            },
        )
        .unwrap();
    session.call(gfx, R::SetFvf { device, fvf: 0x042 }).unwrap();
    session
        .call(
            gfx,
            R::SetRenderState {
                device,
                state: 22,
                value: 1,
            },
        )
        .unwrap();
    buffer
}

#[test]
fn resident_stream_draws_reuse_one_backing_and_discard_renames_for_submitted_work() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let buffer = stage_triangle(&mut session, &mut gfx, device, Usage(Usage::DYNAMIC));
    session.call(&mut gfx, R::BeginScene { device }).unwrap();
    let draw = R::Draw {
        device,
        primitive: Primitive::TriangleList,
        start_vertex: 0,
        primitive_count: 1,
    };
    session.call(&mut gfx, draw.clone()).unwrap();
    session.call(&mut gfx, draw.clone()).unwrap();

    let error = session
        .call(
            &mut gfx,
            R::LockBuffer {
                device,
                buffer,
                offset: 0,
                size: 4,
                flags: LockFlags(LockFlags::NO_OVERWRITE),
            },
        )
        .unwrap_err();
    assert_eq!(error, Error::INVALID_CALL);
    let discard = lease(
        session
            .call(
                &mut gfx,
                R::LockBuffer {
                    device,
                    buffer,
                    offset: 0,
                    size: 0,
                    flags: LockFlags(LockFlags::DISCARD),
                },
            )
            .unwrap(),
    );
    session
        .call(
            &mut gfx,
            R::UnlockBuffer {
                device,
                buffer,
                token: discard.token,
                bytes: discard.bytes,
            },
        )
        .unwrap();
    session.call(&mut gfx, draw).unwrap();
    let draws = gfx
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            Command::ProgramDraw(draw) => Some(draw),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(draws.len(), 3);
    assert_eq!(
        draws[0].streams[0].buffer.id(),
        draws[1].streams[0].buffer.id()
    );
    assert_ne!(
        draws[1].streams[0].buffer.id(),
        draws[2].streams[0].buffer.id()
    );
    assert!(std::sync::Arc::ptr_eq(&draws[0].program, &draws[2].program));
}

#[test]
fn fixed_stage_zero_selects_the_sampler_variant_without_relinking_untextured_draws() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let texture = handle(
        session
            .call(
                &mut gfx,
                R::CreateImage {
                    device,
                    spec: ImageSpec {
                        sample_count: 1,
                        sample_quality: 0,
                        desc: TextureDesc {
                            width: 2,
                            height: 2,
                            format: PixelFormat::Argb8888,
                        },
                        levels: 1,
                        pool: Pool::Managed,
                        usage: Usage::default(),
                        lockable: false,
                        surface: false,
                    },
                },
            )
            .unwrap(),
    );
    session
        .call(&mut gfx, R::SetFvf { device, fvf: 0x102 })
        .unwrap();
    session.call(&mut gfx, R::BeginScene { device }).unwrap();
    for binding in [None, Some(texture), None] {
        session
            .call(
                &mut gfx,
                R::SetTexture {
                    device,
                    slot: 0,
                    texture: binding,
                },
            )
            .unwrap();
        session
            .call(
                &mut gfx,
                R::DrawUp {
                    device,
                    primitive: Primitive::TriangleList,
                    primitive_count: 1,
                    stride: 20,
                    bytes: vec![0; 60],
                },
            )
            .unwrap();
    }
    let draws = gfx
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            Command::ProgramDraw(draw) => Some(draw),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(draws.len(), 3);
    assert!(draws[0].textures.is_empty());
    assert_eq!(draws[1].textures.len(), 1);
    assert_eq!(
        draws[1].textures[0].texture,
        session.surface_texture(device, texture, 0).unwrap()
    );
    assert!(draws[2].textures.is_empty());
    assert!(std::sync::Arc::ptr_eq(&draws[0].program, &draws[2].program));
}

#[test]
fn d3d8_shader_handles_are_not_fvf_or_cross_device_tokens() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let second = new_device(&mut session, &mut gfx, Version::D3d8);
    let declaration = [0x2000_0000u32, 0x4002_0000, 0xffff_ffff]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let create = R::D3d8 {
        request: D3d8Request::CreateVertexShader {
            device,
            declaration: declaration.clone(),
            function: Vec::new(),
        },
    };
    let Response::Number(token) = session.call(&mut gfx, create).unwrap() else {
        panic!("expected shader token")
    };
    let Response::Number(second_token) = session
        .call(
            &mut gfx,
            R::D3d8 {
                request: D3d8Request::CreateVertexShader {
                    device: second,
                    declaration: declaration.clone(),
                    function: Vec::new(),
                },
            },
        )
        .unwrap()
    else {
        panic!("expected shader token on second device")
    };
    assert!(token >= 0x8000_0000);
    assert_ne!(token, second_token);
    assert_eq!(
        session
            .call(
                &mut gfx,
                R::D3d8 {
                    request: D3d8Request::SetVertexShader {
                        device: second,
                        value: token
                    }
                }
            )
            .unwrap_err(),
        Error::INVALID_CALL
    );
    let returned = session
        .call(
            &mut gfx,
            R::D3d8 {
                request: D3d8Request::VertexShaderDeclaration {
                    device,
                    value: token,
                },
            },
        )
        .unwrap();
    assert!(matches!(returned, Response::Bytes(bytes) if bytes == declaration));
    session
        .call(
            &mut gfx,
            R::D3d8 {
                request: D3d8Request::DeleteVertexShader {
                    device,
                    value: token,
                },
            },
        )
        .unwrap();
    assert_eq!(
        session
            .call(
                &mut gfx,
                R::D3d8 {
                    request: D3d8Request::SetVertexShader {
                        device,
                        value: token
                    }
                }
            )
            .unwrap_err(),
        Error::INVALID_CALL
    );
}

#[test]
fn d3d8_state_block_restores_shader_token_and_its_declaration_together() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let declaration = [0x2000_0000u32, 0x4002_0000, 0xffff_ffff]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let mut call = |request| session.call(&mut gfx, request);
    let d3d8 = |request| R::D3d8 { request };
    let Response::Number(token) = call(d3d8(D3d8Request::CreateVertexShader {
        device,
        declaration,
        function: Vec::new(),
    }))
    .unwrap() else {
        panic!("expected shader token");
    };
    let get = d3d8(D3d8Request::GetVertexShader { device });
    let bind = |value| d3d8(D3d8Request::SetVertexShader { device, value });
    call(bind(token)).unwrap();
    let block = handle(call(R::CaptureState { device }).unwrap());
    call(bind(0x42)).unwrap();
    assert!(matches!(call(get.clone()).unwrap(), Response::Number(0x42)));

    call(R::ApplyState { device, block }).unwrap();
    assert!(matches!(
        call(R::GetDeclaration { device }).unwrap(),
        Response::OptionalHandle(Some(_))
    ));
    let Response::Number(actual) = call(get.clone()).unwrap() else {
        panic!("expected shader token");
    };
    assert_eq!(actual, token);

    call(R::SetFvf { device, fvf: 0x42 }).unwrap();
    assert!(matches!(call(get.clone()).unwrap(), Response::Number(0x42)));
    call(d3d8(D3d8Request::DeleteVertexShader {
        device,
        value: token,
    }))
    .unwrap();
    assert_eq!(
        call(R::ApplyState { device, block }).unwrap_err(),
        Error::INVALID_CALL
    );
    assert!(matches!(call(get).unwrap(), Response::Number(0x42)));
}

#[test]
fn shader_constants_keep_guest_bits_and_reuse_an_identical_snapshot() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    stage_triangle(&mut session, &mut gfx, device, Usage::default());
    session.call(&mut gfx, R::BeginScene { device }).unwrap();
    let set = |value| R::SetConstants {
        device,
        vertex: true,
        start: 0,
        values: ConstantValues::Float(vec![[value, 0.0, 0.0, 0.0]]),
    };
    let draw = R::Draw {
        device,
        primitive: Primitive::TriangleList,
        start_vertex: 0,
        primitive_count: 1,
    };
    session.call(&mut gfx, set(-0.0)).unwrap();
    session.call(&mut gfx, draw.clone()).unwrap();
    let nan = f32::from_bits(0x7fc0_0001);
    session.call(&mut gfx, set(nan)).unwrap();
    session.call(&mut gfx, draw.clone()).unwrap();
    session.call(&mut gfx, set(nan)).unwrap();
    session.call(&mut gfx, draw).unwrap();
    let banks = gfx
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            Command::ProgramDraw(draw) => Some(draw.vertex_constants),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(banks.len(), 3);
    assert_eq!(banks[0].floats[0][0].to_bits(), (-0.0f32).to_bits());
    assert_eq!(banks[1].floats[0][0].to_bits(), nan.to_bits());
    assert!(std::sync::Arc::ptr_eq(&banks[1], &banks[2]));
}

#[test]
fn physical_loss_stops_unsupported_gpu_work_and_preserves_release() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let base = new_device(&mut session, &mut gfx, Version::D3d8);
    let ex = new_device(&mut session, &mut gfx, Version::D3d9Ex);
    session
        .call(&mut gfx, R::BeginScene { device: base })
        .unwrap();
    session
        .call(&mut gfx, R::BeginScene { device: ex })
        .unwrap();
    assert!(matches!(
        session
            .call_after_backend_loss(&mut gfx, R::DeviceStatus { device: base })
            .unwrap(),
        Response::Status(DeviceStatus::Lost)
    ));
    assert!(matches!(
        session
            .call_after_backend_loss(&mut gfx, R::DeviceStatus { device: ex })
            .unwrap(),
        Response::Status(DeviceStatus::Removed)
    ));
    let sequence = gfx.sequence();
    assert_eq!(
        session
            .call_after_backend_loss(
                &mut gfx,
                R::Reset {
                    device: base,
                    presentation: presentation()
                }
            )
            .unwrap_err(),
        Error::DEVICE_LOST
    );
    assert_eq!(
        session
            .call_after_backend_loss(
                &mut gfx,
                R::Reset {
                    device: ex,
                    presentation: presentation()
                }
            )
            .unwrap_err(),
        Error::DEVICE_REMOVED
    );
    assert_eq!(gfx.sequence(), sequence);
    for device in [base, ex] {
        assert!(matches!(
            session
                .call_after_backend_loss(&mut gfx, R::Release { handle: device })
                .unwrap(),
            Response::Number(0)
        ));
        assert_eq!(
            session
                .call_after_backend_loss(&mut gfx, R::DeviceStatus { device })
                .unwrap_err(),
            Error::INVALID_CALL
        );
    }
}

#[test]
fn enabled_scissor_clips_d3d9_clear() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d9);
    let clip = Rect::new(2, 3, 10, 12);
    session
        .call(
            &mut gfx,
            R::SetScissor {
                device,
                rect: Some(clip),
            },
        )
        .unwrap();
    session
        .call(
            &mut gfx,
            R::SetRenderState {
                device,
                state: 174,
                value: 1,
            },
        )
        .unwrap();
    session
        .call(
            &mut gfx,
            R::Clear {
                device,
                rects: Vec::new(),
                color: Some(0xff11_2233),
                depth: None,
                stencil: None,
            },
        )
        .unwrap();
    let commands = gfx.take_commands();
    let [Command::Clear(clear)] = commands.as_slice() else {
        panic!("expected one clear");
    };
    assert_eq!(clear.rects, [clip]);
}

#[test]
fn format_check_distinguishes_draw_targets_from_packed_surfaces() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let factory = handle(
        session
            .call(
                &mut gfx,
                R::CreateFactory {
                    version: Version::D3d9,
                },
            )
            .unwrap(),
    );
    for (format, usage, available) in [
        (PixelFormat::Argb8888, Usage(Usage::RENDER_TARGET), true),
        (PixelFormat::Rgb565, Usage(Usage::RENDER_TARGET), false),
        (PixelFormat::Rgb565, Usage::default(), true),
    ] {
        let result = session
            .call(
                &mut gfx,
                R::CheckFormat {
                    factory,
                    adapter: 0,
                    format,
                    usage,
                    pool: Pool::Default,
                },
            )
            .unwrap();
        assert!(matches!(result, Response::Bool(actual) if actual == available));
    }
}

#[test]
fn clear_splits_larger_depth_from_color_but_rejects_smaller_depth_before_publish() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d9);
    let clear = R::Clear {
        device,
        rects: Vec::new(),
        color: Some(0xff11_2233),
        depth: Some(0.5),
        stencil: None,
    };
    for (width, height) in [(64, 32), (31, 16)] {
        let surface = handle(
            session
                .call(
                    &mut gfx,
                    R::CreateImage {
                        device,
                        spec: ImageSpec {
                            sample_count: 1,
                            sample_quality: 0,
                            desc: TextureDesc {
                                width,
                                height,
                                format: PixelFormat::Depth16,
                            },
                            levels: 1,
                            pool: Pool::Default,
                            usage: Usage(Usage::DEPTH_STENCIL),
                            lockable: false,
                            surface: true,
                        },
                    },
                )
                .unwrap(),
        );
        session
            .call(
                &mut gfx,
                R::SetDepthStencil {
                    device,
                    surface: Some(surface),
                },
            )
            .unwrap();
        if width < presentation().width {
            let sequence = gfx.sequence();
            assert_eq!(
                session.call(&mut gfx, clear.clone()).unwrap_err(),
                Error::INVALID_CALL
            );
            assert_eq!(gfx.sequence(), sequence);
            continue;
        }
        session.call(&mut gfx, clear.clone()).unwrap();
        let commands = gfx.take_commands();
        let [Command::Clear(color), Command::Clear(depth)] = commands.as_slice() else {
            panic!("expected separate color and depth clears");
        };
        assert!(color.target.is_some());
        assert!(color.depth.is_none());
        assert!(depth.target.is_none());
        assert!(depth.depth.is_some());
        assert_eq!(depth.rects, [Rect::new(0, 0, 32, 16)]);
    }
}

#[test]
fn fixed_xyz_world_view_projection_stays_resident_and_positiont_bypasses_it() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    stage_triangle(&mut session, &mut gfx, device, Usage::default());
    let identity: Matrix =
        std::array::from_fn(|row| std::array::from_fn(|col| if row == col { 1.0 } else { 0.0 }));
    let translation = |distance| {
        let mut matrix = identity;
        matrix[3][0] = distance;
        matrix
    };
    let scale = |factor| {
        let mut matrix = identity;
        matrix[0][0] = factor;
        matrix
    };
    session
        .call(
            &mut gfx,
            R::SetTransform {
                device,
                state: 256,
                matrix: translation(2.0),
            },
        )
        .unwrap();
    session
        .call(
            &mut gfx,
            R::MultiplyTransform {
                device,
                state: 256,
                matrix: scale(3.0),
            },
        )
        .unwrap();
    session
        .call(
            &mut gfx,
            R::SetTransform {
                device,
                state: 2,
                matrix: scale(2.0),
            },
        )
        .unwrap();
    session
        .call(
            &mut gfx,
            R::SetTransform {
                device,
                state: 3,
                matrix: translation(1.0),
            },
        )
        .unwrap();
    let Response::Transform(world) = session
        .call(&mut gfx, R::GetTransform { device, state: 256 })
        .unwrap()
    else {
        panic!("expected transform");
    };
    assert_eq!(world[0][0], 3.0);
    assert_eq!(world[3][0], 2.0);
    let draw = R::Draw {
        device,
        primitive: Primitive::TriangleList,
        start_vertex: 0,
        primitive_count: 1,
    };
    session.call(&mut gfx, R::BeginScene { device }).unwrap();
    session.call(&mut gfx, draw.clone()).unwrap();
    session.call(&mut gfx, draw.clone()).unwrap();
    session
        .call(
            &mut gfx,
            R::SetTransform {
                device,
                state: 256,
                matrix: identity,
            },
        )
        .unwrap();
    session.call(&mut gfx, draw).unwrap();
    session
        .call(&mut gfx, R::SetFvf { device, fvf: 0x044 })
        .unwrap();
    session
        .call(
            &mut gfx,
            R::DrawUp {
                device,
                primitive: Primitive::TriangleList,
                primitive_count: 1,
                stride: 20,
                bytes: vec![0; 60],
            },
        )
        .unwrap();
    let draws = gfx
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            Command::ProgramDraw(draw) => Some(draw),
            _ => None,
        })
        .collect::<Vec<_>>();
    let matrix = draws[0].fixed_transform.as_ref().unwrap();
    assert_eq!(matrix[0][0], 6.0);
    assert_eq!(matrix[3][0], 5.0);
    assert!(std::sync::Arc::ptr_eq(
        matrix,
        draws[1].fixed_transform.as_ref().unwrap()
    ));
    assert_eq!(draws[2].fixed_transform.as_ref().unwrap()[3][0], 1.0);
    assert!(draws[3].fixed_transform.is_none());
    assert!(
        draws[0]
            .program
            .wgsl()
            .contains("fixed_transform * native_position")
    );
    assert!(!draws[3].program.uses_fixed_transform());
}

fn set_pixel_shader(session: &mut Session, gfx: &mut Graphics, device: Handle, words: &[u32]) {
    let bytes = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let shader = handle(
        session
            .call(gfx, R::CreateShader { device, bytes })
            .unwrap(),
    );
    session
        .call(
            gfx,
            R::SetShader {
                device,
                stage: ShaderBinding {
                    vertex: false,
                    shader: Some(shader),
                },
            },
        )
        .unwrap();
}

#[test]
fn invalid_mrt_extent_and_texture_view_feedback_publish_neither_up_upload_nor_draw() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d9);
    session
        .call(&mut gfx, R::SetFvf { device, fvf: 0x042 })
        .unwrap();
    session.call(&mut gfx, R::BeginScene { device }).unwrap();
    let image = |session: &mut Session, gfx: &mut Graphics, width, surface| {
        handle(
            session
                .call(
                    gfx,
                    R::CreateImage {
                        device,
                        spec: ImageSpec {
                            sample_count: 1,
                            sample_quality: 0,
                            desc: TextureDesc {
                                width,
                                height: 16,
                                format: PixelFormat::Argb8888,
                            },
                            levels: 1,
                            pool: Pool::Default,
                            usage: Usage(Usage::RENDER_TARGET),
                            lockable: false,
                            surface,
                        },
                    },
                )
                .unwrap(),
        )
    };
    let draw = R::DrawUp {
        device,
        primitive: Primitive::TriangleList,
        primitive_count: 1,
        stride: 16,
        bytes: vec![0; 48],
    };
    set_pixel_shader(
        &mut session,
        &mut gfx,
        device,
        &[
            0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0x02000001, 0x800f0801, 0xa0e40000,
            0xffff,
        ],
    );
    let short = image(&mut session, &mut gfx, 16, true);
    session
        .call(
            &mut gfx,
            R::SetRenderTarget {
                device,
                slot: 1,
                target: Some(short),
            },
        )
        .unwrap();
    let sequence = gfx.sequence();
    assert_eq!(
        session.call(&mut gfx, draw.clone()).unwrap_err(),
        Error::NOT_AVAILABLE
    );
    assert_eq!(gfx.sequence(), sequence);
    let matching = image(&mut session, &mut gfx, 32, true);
    session
        .call(
            &mut gfx,
            R::SetRenderTarget {
                device,
                slot: 1,
                target: Some(matching),
            },
        )
        .unwrap();
    session.call(&mut gfx, draw.clone()).unwrap();

    set_pixel_shader(
        &mut session,
        &mut gfx,
        device,
        &[
            0xffff0200, 0x0200001f, 0x80000000, 0xb00f0000, 0x0200001f, 0x90000000, 0xa00f0801,
            0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40801, 0x02000001, 0x800f0800, 0x80e40000,
            0xffff,
        ],
    );
    let sampled = image(&mut session, &mut gfx, 32, false);
    let view = handle(
        session
            .call(
                &mut gfx,
                R::SurfaceLevel {
                    device,
                    texture: sampled,
                    level: 0,
                },
            )
            .unwrap(),
    );
    assert_ne!(view, sampled);
    session
        .call(&mut gfx, R::SetFvf { device, fvf: 0x102 })
        .unwrap();
    session
        .call(
            &mut gfx,
            R::SetTexture {
                device,
                slot: 1,
                texture: Some(sampled),
            },
        )
        .unwrap();
    session
        .call(
            &mut gfx,
            R::SetRenderTarget {
                device,
                slot: 0,
                target: Some(view),
            },
        )
        .unwrap();
    let sequence = gfx.sequence();
    let draw = R::DrawUp {
        device,
        primitive: Primitive::TriangleList,
        primitive_count: 1,
        stride: 20,
        bytes: vec![0; 60],
    };
    assert_eq!(
        session.call(&mut gfx, draw.clone()).unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(gfx.sequence(), sequence);
    session
        .call(
            &mut gfx,
            R::SetRenderTarget {
                device,
                slot: 0,
                target: Some(matching),
            },
        )
        .unwrap();
    session.call(&mut gfx, draw).unwrap();
}

#[test]
fn mip_views_share_one_lock_and_reset_preserves_eligible_objects() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let managed = handle(
        session
            .call(
                &mut gfx,
                R::CreateImage {
                    device,
                    spec: ImageSpec {
                        sample_count: 1,
                        sample_quality: 0,
                        desc: TextureDesc {
                            width: 8,
                            height: 4,
                            format: PixelFormat::Argb8888,
                        },
                        levels: 3,
                        pool: Pool::Managed,
                        usage: Usage::default(),
                        lockable: false,
                        surface: false,
                    },
                },
            )
            .unwrap(),
    );
    let level = handle(
        session
            .call(
                &mut gfx,
                R::SurfaceLevel {
                    device,
                    texture: managed,
                    level: 1,
                },
            )
            .unwrap(),
    );
    assert_eq!(
        session.surface_texture(device, managed, 1).unwrap(),
        session.surface_texture(device, level, 0).unwrap()
    );
    let Response::ImageLease(held) = session
        .call(
            &mut gfx,
            R::LockImage {
                device,
                image: level,
                level: 0,
                rect: None,
                flags: LockFlags::default(),
            },
        )
        .unwrap()
    else {
        panic!("expected image lease")
    };
    assert_eq!(
        session
            .call(
                &mut gfx,
                R::LockImage {
                    device,
                    image: managed,
                    level: 1,
                    rect: None,
                    flags: LockFlags::default()
                }
            )
            .unwrap_err(),
        Error::INVALID_CALL
    );
    let reset = R::Reset {
        device,
        presentation: presentation(),
    };
    assert_eq!(
        session.call(&mut gfx, reset.clone()).unwrap_err(),
        Error::INVALID_CALL
    );
    session
        .call(
            &mut gfx,
            R::UnlockImage {
                device,
                image: level,
                level: 0,
                token: held.token,
                pixels: Some(held.pixels),
            },
        )
        .unwrap();
    let back = handle(
        session
            .call(
                &mut gfx,
                R::BackBuffer {
                    device,
                    chain: None,
                    index: 0,
                },
            )
            .unwrap(),
    );
    assert_eq!(
        session.call(&mut gfx, reset.clone()).unwrap_err(),
        Error::INVALID_CALL
    );
    session.call(&mut gfx, R::Release { handle: back }).unwrap();
    session
        .call(
            &mut gfx,
            R::SetDeviceStatus {
                device,
                status: DeviceStatus::Lost,
            },
        )
        .unwrap();
    assert_eq!(
        session.call(&mut gfx, reset.clone()).unwrap_err(),
        Error::DEVICE_LOST
    );
    session
        .call(
            &mut gfx,
            R::SetDeviceStatus {
                device,
                status: DeviceStatus::NotReset,
            },
        )
        .unwrap();
    session.call(&mut gfx, reset).unwrap();
    assert!(matches!(
        session.call(&mut gfx, R::DeviceStatus { device }).unwrap(),
        Response::Status(DeviceStatus::Operational)
    ));
    assert_eq!(
        session.surface_texture(device, managed, 1).unwrap(),
        session.surface_texture(device, level, 0).unwrap()
    );
}

#[test]
fn failed_copy_validation_queues_nothing_and_explicit_readback_can_retry() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let desc = TextureDesc {
        width: 32,
        height: 16,
        format: PixelFormat::Xrgb8888,
    };
    let sysmem = handle(
        session
            .call(
                &mut gfx,
                R::CreateImage {
                    device,
                    spec: ImageSpec {
                        sample_count: 1,
                        sample_quality: 0,
                        desc,
                        levels: 1,
                        pool: Pool::SystemMem,
                        usage: Usage::default(),
                        lockable: true,
                        surface: true,
                    },
                },
            )
            .unwrap(),
    );
    let back = handle(
        session
            .call(
                &mut gfx,
                R::BackBuffer {
                    device,
                    chain: None,
                    index: 0,
                },
            )
            .unwrap(),
    );
    session
        .call(
            &mut gfx,
            R::Clear {
                device,
                rects: Vec::new(),
                color: Some(0xff112233),
                depth: None,
                stencil: None,
            },
        )
        .unwrap();
    let invalid = R::CopyImage {
        device,
        copy: CopyImage {
            source: back,
            target: sysmem,
            source_level: 0,
            target_level: 0,
            source_rect: Some(Rect::new(0, 0, 33, 16)),
            target_rect: None,
        },
    };
    let written = gfx.sequence();
    assert_eq!(
        session.call(&mut gfx, invalid).unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(gfx.sequence(), written);
    let copy = R::CopyImage {
        device,
        copy: CopyImage {
            source: back,
            target: sysmem,
            source_level: 0,
            target_level: 0,
            source_rect: None,
            target_rect: None,
        },
    };
    let error = session.call(&mut gfx, copy.clone()).unwrap_err();
    let Error::Readback { texture } = error else {
        panic!("expected readback, got {error:?}")
    };
    gfx.install_readback(
        &texture,
        gfx.texture_revision(&texture),
        PixelData::zeroed(desc).unwrap(),
    )
    .unwrap();
    session.call(&mut gfx, copy).unwrap();
    assert_eq!(gfx.sequence(), written);
}

#[test]
fn deleting_bound_d3d8_shaders_unbinds_them_and_zero_clears_fvf() {
    let mut session = Session::new();
    let mut graphics = Graphics::new();
    let device = new_device(&mut session, &mut graphics, Version::D3d8);
    let mut call = |request| session.call(&mut graphics, R::D3d8 { request });
    let bytes = |words: &[u32]| {
        words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let declaration = bytes(&[0x2000_0000, 0x4002_0000, 0xffff_ffff]);
    let vs = bytes(&[0xfffe_0101, 1, 0xc00f_0000, 0x90e4_0000, 0xffff]);
    let ps = bytes(&[0xffff_0101, 1, 0x800f_0000, 0x90e4_0000, 0xffff]);
    let Response::Number(vertex) = call(D3d8Request::CreateVertexShader {
        device,
        declaration: declaration.clone(),
        function: vs.clone(),
    })
    .unwrap() else {
        panic!()
    };
    let Response::Number(pixel) = call(D3d8Request::CreatePixelShader {
        device,
        function: ps,
    })
    .unwrap() else {
        panic!()
    };
    call(D3d8Request::SetVertexShader {
        device,
        value: 0x42,
    })
    .unwrap();
    call(D3d8Request::SetVertexShader { device, value: 0 }).unwrap();
    assert!(matches!(
        call(D3d8Request::GetVertexShader { device }).unwrap(),
        Response::Number(0)
    ));
    call(D3d8Request::SetVertexShader {
        device,
        value: vertex,
    })
    .unwrap();
    call(D3d8Request::SetPixelShader {
        device,
        value: pixel,
    })
    .unwrap();
    call(D3d8Request::DeleteVertexShader {
        device,
        value: vertex,
    })
    .unwrap();
    call(D3d8Request::DeletePixelShader {
        device,
        value: pixel,
    })
    .unwrap();
    assert!(matches!(
        call(D3d8Request::GetVertexShader { device }).unwrap(),
        Response::Number(0)
    ));
    assert!(matches!(
        call(D3d8Request::GetPixelShader { device }).unwrap(),
        Response::Number(0)
    ));
    assert_eq!(
        call(D3d8Request::DeletePixelShader {
            device,
            value: pixel
        })
        .unwrap_err(),
        Error::INVALID_CALL
    );
    let undeclared = bytes(&[0xfffe_0101, 1, 0xc00f_0000, 0x90e4_0001, 0xffff]);
    assert_eq!(
        call(D3d8Request::CreateVertexShader {
            device,
            declaration,
            function: undeclared
        })
        .unwrap_err(),
        Error::INVALID_CALL
    );
    let short_normal = bytes(&[0x2000_0000, 0x4002_0000, 0x4001_0003, 0xffff_ffff]);
    assert_eq!(
        call(D3d8Request::CreateVertexShader {
            device,
            declaration: short_normal.clone(),
            function: vec![]
        })
        .unwrap_err(),
        Error::INVALID_CALL
    );
    call(D3d8Request::CreateVertexShader {
        device,
        declaration: short_normal,
        function: vs,
    })
    .unwrap();
}

#[test]
fn process_vertices_writes_viewport_position_and_programmed_color_without_touching_other_vertices()
{
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let d8 = |request| R::D3d8 { request };
    let mut call = |req| session.call(&mut gfx, req);
    let buffer = |size, fvf| {
        d8(D3d8Request::CreateVertexBuffer {
            device,
            size,
            fvf,
            pool: Pool::SystemMem,
            usage: Usage::default(),
        })
    };
    let source = handle(call(buffer(12, 0x002)).unwrap());
    let dest = handle(call(buffer(60, 0x044)).unwrap());
    let lock = |buffer| R::LockBuffer {
        device,
        buffer,
        offset: 0,
        size: 0,
        flags: LockFlags::default(),
    };
    let unlock = |buffer, token, bytes| R::UnlockBuffer {
        device,
        buffer,
        token,
        bytes,
    };
    let write = lease(call(lock(source)).unwrap());
    call(unlock(
        source,
        write.token,
        [-0.5f32, 0.5, 0.25]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect(),
    ))
    .unwrap();
    let write = lease(call(lock(dest)).unwrap());
    call(unlock(dest, write.token, vec![0x75; 60])).unwrap();
    call(R::SetStreamSource {
        device,
        slot: 0,
        source: Some(StreamSource {
            buffer: source,
            offset: 0,
            stride: 12,
        }),
    })
    .unwrap();
    call(d8(D3d8Request::SetVertexShader {
        device,
        value: 0x002,
    }))
    .unwrap();
    let process = |index, flags| {
        d8(D3d8Request::ProcessVertices {
            device,
            source_start: 0,
            destination_index: index,
            count: 1,
            destination: dest,
            flags,
        })
    };
    call(process(1, 1)).unwrap();
    let read = lease(call(lock(dest)).unwrap());
    let viewport = presentation();
    let expected = [
        viewport.width as f32 * 0.25,
        viewport.height as f32 * 0.25,
        0.25,
        1.0,
    ]
    .into_iter()
    .flat_map(f32::to_le_bytes)
    .collect::<Vec<_>>();
    assert_eq!(&read.bytes[20..36], expected);
    assert_eq!(&read.bytes[36..40], &[0x75; 4]);
    assert!(
        read.bytes[..20]
            .iter()
            .chain(&read.bytes[40..])
            .all(|&byte| byte == 0x75)
    );
    call(unlock(dest, read.token, read.bytes)).unwrap();

    let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
    let declaration = words(&[0x2000_0000, 0x4002_0000, 0xffff_ffff]);
    let function = words(&[
        0xfffe0101, 81, 0xa00f0000, 0x3f800000, 0, 0, 0x3f800000, 1, 0xc00f0000, 0x90e40000, 1,
        0xd00f0000, 0xa0e40000, 0xffff,
    ]);
    let Response::Number(shader) = call(d8(D3d8Request::CreateVertexShader {
        device,
        declaration,
        function,
    }))
    .unwrap() else {
        panic!()
    };
    call(d8(D3d8Request::SetVertexShader {
        device,
        value: shader,
    }))
    .unwrap();
    assert_eq!(call(process(3, 0)).unwrap_err(), Error::INVALID_CALL);
    call(process(1, 0)).unwrap();
    let read = lease(call(lock(dest)).unwrap());
    assert_eq!(&read.bytes[20..36], expected);
    assert_eq!(&read.bytes[36..40], &0xffff0000u32.to_le_bytes());
}

#[test]
fn point_vertices_reuse_streams_to_draw_sized_quads() {
    let mut s = Session::new();
    let mut g = Graphics::new();
    let device = new_device(&mut s, &mut g, Version::D3d8);
    let mut call = |req| s.call(&mut g, req);
    call(R::SetFvf { device, fvf: 0x62 }).unwrap();
    call(R::SetRenderState {
        device,
        state: 156,
        value: 1,
    })
    .unwrap();
    call(R::SetRenderState {
        device,
        state: 154,
        value: 6f32.to_bits(),
    })
    .unwrap();
    call(R::BeginScene { device }).unwrap();
    call(R::DrawUp {
        device,
        primitive: Primitive::PointList,
        primitive_count: 2,
        stride: 20,
        bytes: vec![0; 40],
    })
    .unwrap();
    call(R::EndScene { device }).unwrap();
    let records = g.take_commands();
    let cmd = records
        .iter()
        .find_map(|c| {
            if let Command::ProgramDraw(d) = c {
                Some(d)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(
        cmd.topology,
        ringdx::graphics::ProgramTopology::TriangleList
    );
    assert_eq!(cmd.range, 0..6);
    assert_eq!(cmd.instances, 2);
    assert!(cmd.streams[0].per_instance);
    assert!(
        cmd.program
            .wgsl()
            .contains("@builtin(vertex_index) point_vertex")
    );
}

#[test]
fn patch_replay_uses_captured_streams_and_reuses_the_uploaded_mesh() {
    use ringdx::direct3d::programmed::TriPatchInfo;
    for version in [Version::D3d8, Version::D3d9] {
        let mut s = Session::new();
        let mut g = Graphics::new();
        let device = new_device(&mut s, &mut g, version);
        stage_triangle(&mut s, &mut g, device, Usage(Usage::RT_PATCHES));
        s.call(&mut g, R::BeginScene { device }).unwrap();
        let draw = |segments, info| R::DrawTriPatch {
            device,
            handle: 7,
            segments,
            info,
        };
        let info = TriPatchInfo {
            start_vertex_offset: 0,
            num_vertices: 3,
            basis: 0,
            degree: 1,
        };
        s.call(&mut g, draw(Some([2.; 3]), Some(info))).unwrap();
        let cmds = g.take_commands();
        let first = cmds
            .iter()
            .find_map(|c| match c {
                Command::ProgramDraw(d) => Some(d),
                _ => None,
            })
            .unwrap();
        assert_eq!(first.range, 0..12);
        let uploaded = cmds
            .iter()
            .find_map(|c| match c {
                Command::UploadBuffer { buffer, bytes, .. }
                    if *buffer == first.streams[0].buffer =>
                {
                    Some(bytes)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(&uploaded[16..20], &0f32.to_le_bytes());
        assert_eq!(&uploaded[28..32], &[0, 128, 128, 255]);
        s.call(
            &mut g,
            R::SetStreamSource {
                device,
                slot: 0,
                source: None,
            },
        )
        .unwrap();
        assert_eq!(
            s.call(&mut g, draw(Some([f32::NAN; 3]), None)).unwrap_err(),
            Error::INVALID_CALL
        );
        s.call(&mut g, draw(None, None)).unwrap();
        let replay = g.take_commands();
        assert_eq!(replay.len(), 1);
        let Command::ProgramDraw(second) = &replay[0] else {
            panic!("missing cached draw")
        };
        assert_eq!(second.streams[0].buffer, first.streams[0].buffer);
        s.call(&mut g, draw(Some([3.; 3]), None)).unwrap();
        assert!(
            g.take_commands()
                .iter()
                .any(|c| matches!(c,Command::ProgramDraw(d) if d.range==(0..27)))
        );
        s.call(&mut g, R::DeletePatch { device, handle: 7 })
            .unwrap();
        assert_eq!(
            s.call(&mut g, draw(None, None)).unwrap_err(),
            Error::INVALID_CALL
        );
    }
}

#[test]
fn direct3dcreate8_sdk_selects_pixel_shader_versions_and_caps() {
    let mut s = Session::new();
    let mut g = Graphics::new();
    for (sdk_version, minor) in [(120, 1), (220, 4)] {
        let factory = handle(s.call(&mut g, R::Direct3dCreate8 { sdk_version }).unwrap());
        let Response::Caps(caps) = s
            .call(
                &mut g,
                R::Caps {
                    factory,
                    adapter: 0,
                },
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (caps.vertex_shader_version, caps.pixel_shader_version),
            (0xfffe0101, 0xffff0100 | minor)
        );
        let device = handle(
            s.call(
                &mut g,
                R::CreateDevice {
                    factory,
                    presentation: presentation(),
                    creation: Default::default(),
                },
            )
            .unwrap(),
        );
        let shader = [
            0xffff0104u32,
            66,
            0x800f0000,
            0xb0e40000,
            0xfffd,
            66,
            0x800f0001,
            0x80e40000,
            1,
            0x800f0000,
            0x80e40001,
            0xffff,
        ];
        let result = s.call(
            &mut g,
            R::D3d8 {
                request: D3d8Request::CreatePixelShader {
                    device,
                    function: shader.into_iter().flat_map(u32::to_le_bytes).collect(),
                },
            },
        );
        if minor == 1 {
            assert_eq!(result.unwrap_err(), Error::INVALID_CALL);
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn driver_info_reports_unavailable_cache_and_preserves_private_outputs() {
    let mut s = Session::new();
    let mut g = Graphics::new();
    let device = new_device(&mut s, &mut g, Version::D3d8);
    let mut get = |info_id, size| {
        s.call(
            &mut g,
            R::D3d8 {
                request: D3d8Request::GetInfo {
                    device,
                    info_id,
                    size,
                },
            },
        )
    };
    assert_eq!(get(4, None).unwrap_err(), Error::INVALID_CALL);
    assert_eq!(get(4, Some(8)).unwrap_err(), Error::INVALID_CALL);
    assert_eq!(
        get(0xffff, Some(16)).unwrap_err(),
        Error::Hresult(0x80004005)
    );
    assert!(matches!(get(4,Some(32)), Ok(Response::DeviceInfo{hresult:1,bytes}) if bytes==[0;16]));
}

#[test]
fn patch_declarations_generate_normals_and_uvs_from_captured_control_points() {
    let mut s = Session::new();
    let mut g = Graphics::new();
    let device = new_device(&mut s, &mut g, Version::D3d8);
    stage_triangle(&mut s, &mut g, device, Usage(Usage::RT_PATCHES));
    let words = |code: &[u32]| code.iter().flat_map(|v| v.to_le_bytes()).collect();
    let decl = words(&[
        0x20000000, 0x40020000, 0x30000000, 0x60020003, 0x70010007, 0xffffffff,
    ]);
    let vs = words(&[
        0xfffe0101, 1, 0xc00f0000, 0x90e40000, 1, 0xd00f0000, 0x90e40003, 1, 0xe00f0000,
        0x90e40007, 0xffff,
    ]);
    let Response::Number(shader) = s
        .call(
            &mut g,
            R::D3d8 {
                request: D3d8Request::CreateVertexShader {
                    device,
                    declaration: decl,
                    function: vs,
                },
            },
        )
        .unwrap()
    else {
        panic!()
    };
    s.call(
        &mut g,
        R::D3d8 {
            request: D3d8Request::SetVertexShader {
                device,
                value: shader,
            },
        },
    )
    .unwrap();
    s.call(&mut g, R::BeginScene { device }).unwrap();
    s.call(
        &mut g,
        R::DrawTriPatch {
            device,
            handle: 0,
            segments: Some([2.; 3]),
            info: Some(ringdx::direct3d::programmed::TriPatchInfo {
                start_vertex_offset: 0,
                num_vertices: 3,
                basis: 0,
                degree: 1,
            }),
        },
    )
    .unwrap();
    let cmds = g.take_commands();
    let draw = cmds
        .iter()
        .find_map(|c| match c {
            Command::ProgramDraw(d) => Some(d),
            _ => None,
        })
        .unwrap();
    assert_eq!(draw.streams[0].stride, 32);
    let stream = cmds
        .iter()
        .find_map(|c| match c {
            Command::UploadBuffer { buffer, bytes, .. } if *buffer == draw.streams[0].buffer => {
                Some(bytes)
            }
            _ => None,
        })
        .unwrap();
    let f = |i: usize| f32::from_le_bytes(stream[i..i + 4].try_into().unwrap());
    for i in 0..6 {
        let start = i * 32;
        assert_eq!([f(start + 12), f(start + 16), f(start + 20)], [0., 0., 1.]);
    }
    assert_eq!([f(32 + 24), f(32 + 28)], [0.5, 0.]);
    assert_eq!([f(3 * 32 + 24), f(3 * 32 + 28)], [0., 0.5]);
}

#[test]
fn captured_fvf_still_draws_after_the_translation_cache_evicts_it() {
    let mut session = Session::new();
    let mut gfx = Graphics::new();
    let device = new_device(&mut session, &mut gfx, Version::D3d8);
    let mut call = |request| session.call(&mut gfx, request);
    call(R::SetFvf { device, fvf: 0x42 }).unwrap();
    let block = handle(call(R::CaptureState { device }).unwrap());
    for texture_dimensions in 0..256 {
        call(R::SetFvf {
            device,
            fvf: 0x402 | (texture_dimensions << 16),
        })
        .unwrap();
    }
    call(R::ApplyState { device, block }).unwrap();
    call(R::BeginScene { device }).unwrap();
    call(R::DrawUp {
        device,
        primitive: Primitive::TriangleList,
        primitive_count: 1,
        stride: 16,
        bytes: vec![0; 48],
    })
    .unwrap();
}
