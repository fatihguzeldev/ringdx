use ringdx::direct3d::programmed::{
    Box3d, Error, Handle, ImageSpec, LockFlags, Pool, Presentation, Request, Response, Session,
    SwapEffect, TextureRequest as T, Usage, Version,
};
use ringdx::graphics::{Graphics, PixelFormat, TextureDesc};

struct Fixture {
    api: Session,
    gpu: Graphics,
    device: Handle,
}

fn handle(response: Response) -> Handle {
    let Response::Handle(handle) = response else {
        panic!("{response:?}")
    };
    handle
}

impl Fixture {
    fn new(version: Version) -> Self {
        Self::with_creation(version, Default::default())
    }
    fn with_creation(
        version: Version,
        creation: ringdx::direct3d::programmed::CreationParameters,
    ) -> Self {
        let mut api = Session::new();
        let mut gpu = Graphics::new();
        let factory = handle(
            api.call(&mut gpu, Request::CreateFactory { version })
                .unwrap(),
        );
        let presentation = Presentation {
            flags: 0,
            refresh_hz: 0,
            device_window: None,
            sample_count: 1,
            sample_quality: 0,
            width: 8,
            height: 8,
            format: PixelFormat::Xrgb8888,
            back_buffer_count: 1,
            windowed: true,
            interval: 0,
            swap_effect: SwapEffect::Discard,
            depth: None,
        };
        let device = handle(
            api.call(
                &mut gpu,
                Request::CreateDevice {
                    creation,
                    factory,
                    presentation,
                },
            )
            .unwrap(),
        );
        Self { api, gpu, device }
    }

    fn call(&mut self, request: T) -> Result<Response, Error> {
        self.api.call(
            &mut self.gpu,
            Request::Texture {
                device: self.device,
                request,
            },
        )
    }
}

fn spec(pool: Pool) -> ImageSpec {
    ImageSpec {
        sample_count: 1,
        sample_quality: 0,
        desc: TextureDesc {
            width: 4,
            height: 4,
            format: PixelFormat::Argb8888,
        },
        levels: 0,
        pool,
        usage: Usage(0),
        lockable: true,
        surface: false,
    }
}

#[test]
fn cube_faces_and_mip_views_retain_separate_storage() {
    for version in [Version::D3d8, Version::D3d9, Version::D3d9Ex] {
        let mut f = Fixture::new(version);
        let cube = handle(
            f.call(T::CreateCube {
                spec: spec(Pool::Default),
            })
            .unwrap(),
        );
        assert!(matches!(
            f.call(T::LevelCount { texture: cube }),
            Ok(Response::Number(3))
        ));
        let mut views = Vec::new();
        for face in 0..6 {
            let view = || T::CubeSurface {
                texture: cube,
                face,
                level: 1,
            };
            let first = handle(f.call(view()).unwrap());
            assert_eq!(first, handle(f.call(view()).unwrap()));
            let texture = f.api.surface_texture(f.device, first, 0).unwrap();
            assert_eq!(texture.desc().width, 2);
            assert!(!views.contains(&texture));
            views.push(texture);
        }
        assert_eq!(
            f.call(T::CubeSurface {
                texture: cube,
                face: 6,
                level: 0
            })
            .unwrap_err(),
            Error::INVALID_CALL
        );
        assert_eq!(
            f.api.surface_texture(f.device, cube, 0).unwrap_err(),
            Error::INVALID_CALL
        );
    }
}

#[test]
fn volume_box_uses_row_and_slice_pitch_and_rejects_foreign_unlock() {
    let mut f = Fixture::new(Version::D3d9);
    let volume = handle(
        f.call(T::CreateVolume {
            spec: spec(Pool::SystemMem),
            depth: 4,
        })
        .unwrap(),
    );
    let view = handle(
        f.call(T::VolumeLevel {
            texture: volume,
            level: 0,
        })
        .unwrap(),
    );
    let region = Box3d {
        left: 1,
        top: 2,
        front: 1,
        right: 3,
        bottom: 4,
        back: 3,
    };
    let lock = |texture| T::LockBox {
        texture,
        level: 0,
        region: Some(region),
        flags: LockFlags(0),
    };
    let Response::BoxLease(write) = f.call(lock(view)).unwrap() else {
        panic!()
    };
    assert_eq!(
        (write.row_pitch, write.slice_pitch, write.bytes.len()),
        (8, 16, 32)
    );
    assert_eq!(f.call(lock(volume)).unwrap_err(), Error::INVALID_CALL);
    let data: Vec<u8> = (1..=32).collect();
    let unlock = |texture| T::UnlockBox {
        texture,
        level: 0,
        token: write.token,
        bytes: data.clone(),
    };
    assert_eq!(f.call(unlock(volume)).unwrap_err(), Error::INVALID_CALL);
    f.call(unlock(view)).unwrap();
    let Response::BoxLease(read) = f
        .call(T::LockBox {
            texture: volume,
            level: 0,
            region: None,
            flags: LockFlags(LockFlags::READ_ONLY),
        })
        .unwrap()
    else {
        panic!()
    };
    let mut expected = vec![0; 256];
    for z in 0..2 {
        for y in 0..2 {
            let dst = (z + 1) * 64 + (y + 2) * 16 + 4;
            expected[dst..dst + 8].copy_from_slice(&data[z * 16 + y * 8..z * 16 + y * 8 + 8]);
        }
    }
    assert_eq!(read.bytes, expected);
    let desc = f
        .call(T::DescribeVolume {
            texture: volume,
            level: 2,
        })
        .unwrap();
    assert!(matches!(desc, Response::Volume(d) if d.depth == 1 && d.image.width == 1));
}

#[test]
fn update_texture_consumes_only_dirty_top_level_regions_and_their_mips() {
    use ringdx::graphics::{Command, Rect};
    let mut f = Fixture::new(Version::D3d9);
    let mut make = |pool| {
        handle(
            f.api
                .call(
                    &mut f.gpu,
                    Request::CreateImage {
                        device: f.device,
                        spec: spec(pool),
                    },
                )
                .unwrap(),
        )
    };
    let src = make(Pool::SystemMem);
    let dst = make(Pool::Default);
    let update = Request::UpdateTexture {
        device: f.device,
        source: src,
        target: dst,
    };
    f.api.call(&mut f.gpu, update.clone()).unwrap();
    assert_eq!(f.gpu.take_commands().len(), 3);
    let rect = Rect::new(2, 0, 4, 2);
    let Response::ImageLease(lease) = f
        .api
        .call(
            &mut f.gpu,
            Request::LockImage {
                device: f.device,
                image: src,
                level: 0,
                rect: Some(rect),
                flags: LockFlags(LockFlags::NO_DIRTY_UPDATE),
            },
        )
        .unwrap()
    else {
        panic!()
    };
    let mut pixels = lease.pixels;
    pixels.bytes.fill(37);
    f.api
        .call(
            &mut f.gpu,
            Request::UnlockImage {
                device: f.device,
                image: src,
                level: 0,
                token: lease.token,
                pixels: Some(pixels),
            },
        )
        .unwrap();
    f.api.call(&mut f.gpu, update.clone()).unwrap();
    assert!(f.gpu.take_commands().is_empty());
    f.call(T::AddDirtyRect {
        texture: src,
        face: None,
        rect: Some(rect),
    })
    .unwrap();
    f.api.call(&mut f.gpu, update.clone()).unwrap();
    let uploads = f.gpu.take_commands();
    let copied: Vec<_> = uploads
        .iter()
        .map(|cmd| match cmd {
            Command::Upload { rect, .. } => *rect,
            _ => panic!("{cmd:?}"),
        })
        .collect();
    assert_eq!(copied, [rect, Rect::new(1, 0, 2, 1), Rect::new(0, 0, 1, 1)]);
    assert!(matches!(&uploads[0], Command::Upload { pixels,.. } if pixels.bytes == [37;16]));
    f.api.call(&mut f.gpu, update).unwrap();
    assert!(f.gpu.take_commands().is_empty());
}

#[test]
fn managed_pixels_survive_eviction_through_the_surface_view() {
    let mut f = Fixture::new(Version::D3d9);
    let texture = handle(
        f.api
            .call(
                &mut f.gpu,
                Request::CreateImage {
                    device: f.device,
                    spec: spec(Pool::Managed),
                },
            )
            .unwrap(),
    );
    let view = handle(
        f.api
            .call(
                &mut f.gpu,
                Request::SurfaceLevel {
                    device: f.device,
                    texture,
                    level: 1,
                },
            )
            .unwrap(),
    );
    let Response::ImageLease(mut lock) = f
        .api
        .call(
            &mut f.gpu,
            Request::LockImage {
                device: f.device,
                image: view,
                level: 0,
                rect: None,
                flags: LockFlags(0),
            },
        )
        .unwrap()
    else {
        panic!()
    };
    lock.pixels.bytes.fill(42);
    f.api
        .call(
            &mut f.gpu,
            Request::UnlockImage {
                device: f.device,
                image: view,
                level: 0,
                token: lock.token,
                pixels: Some(lock.pixels),
            },
        )
        .unwrap();
    drop(f.gpu.take_commands());
    f.gpu.complete_through(f.gpu.sequence());
    let resident = f.gpu.allocated_bytes();
    let old_id = f.api.surface_texture(f.device, view, 0).unwrap().id();
    f.api
        .call(&mut f.gpu, Request::EvictManaged { device: f.device })
        .unwrap();
    assert!(f.gpu.allocated_bytes() < resident);
    let new = f
        .api
        .readback_texture(&mut f.gpu, f.device, texture, 1)
        .unwrap();
    assert_ne!(new.id(), old_id);
    assert_eq!(
        f.api
            .readback_texture(&mut f.gpu, f.device, view, 0)
            .unwrap(),
        new
    );
    assert_eq!(f.gpu.pixels(&new).unwrap().bytes, [42; 16]);
}

#[test]
fn multisampling_rejects_lockable_targets_and_direct_cpu_readback() {
    use ringdx::direct3d::programmed::D3d9Request;
    let mut f = Fixture::new(Version::D3d9);
    let rt = ImageSpec {
        sample_count: 4,
        levels: 1,
        pool: Pool::Default,
        usage: Usage(Usage::RENDER_TARGET),
        surface: true,
        lockable: false,
        ..spec(Pool::Default)
    };
    let create = |spec| Request::CreateImage {
        device: f.device,
        spec,
    };
    assert_eq!(
        f.api
            .call(
                &mut f.gpu,
                create(ImageSpec {
                    lockable: true,
                    ..rt
                })
            )
            .unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(
        f.api
            .call(
                &mut f.gpu,
                create(ImageSpec {
                    sample_count: 8,
                    ..rt
                })
            )
            .unwrap_err(),
        Error::NOT_AVAILABLE
    );
    let source = handle(f.api.call(&mut f.gpu, create(rt)).unwrap());
    let target = handle(
        f.api
            .call(
                &mut f.gpu,
                create(ImageSpec {
                    sample_count: 1,
                    pool: Pool::SystemMem,
                    usage: Usage(0),
                    lockable: true,
                    ..rt
                }),
            )
            .unwrap(),
    );
    let request = Request::D3d9 {
        request: D3d9Request::GetRenderTargetData {
            device: f.device,
            source,
            target,
        },
    };
    assert_eq!(
        f.api.call(&mut f.gpu, request).unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(
        f.api
            .surface_texture(f.device, source, 0)
            .unwrap()
            .sample_count(),
        4
    );
}

#[test]
fn instance_dividers_repeat_only_the_required_attributes_and_reuse_the_expansion() {
    use ringdx::direct3d::programmed::{
        BufferType, D3d9Request, IndexedDraw, Primitive, STREAM_INDEXED_DATA, STREAM_INSTANCE_DATA,
        StreamSource,
    };
    use ringdx::graphics::Command;
    let mut f = Fixture::new(Version::D3d9);
    let device = f.device;
    let mut call = |request| f.api.call(&mut f.gpu, request).unwrap();
    let decl = handle(call(Request::CreateDeclaration {
        device,
        bytes: vec![
            0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 4, 0, 10, 0, 255, 0, 0, 0, 17, 0, 0, 0,
        ],
    }));
    call(Request::SetDeclaration {
        device,
        declaration: decl,
    });
    let mut buffer = |size, buffer_type| {
        handle(call(Request::CreateBuffer {
            device,
            size,
            buffer_type,
            pool: Pool::Default,
            usage: Usage(0),
        }))
    };
    let xyz = buffer(36, BufferType::Vertex);
    let colors = buffer(24, BufferType::Vertex);
    let index = buffer(6, BufferType::Index16);
    let Response::BufferLease(lease) = call(Request::LockBuffer {
        device,
        buffer: colors,
        offset: 0,
        size: 0,
        flags: LockFlags(0),
    }) else {
        panic!()
    };
    call(Request::UnlockBuffer {
        device,
        buffer: colors,
        token: lease.token,
        bytes: (0..24).collect(),
    });
    for (slot, buffer, offset, stride) in [(0, xyz, 0, 12), (1, colors, 4, 8)] {
        call(Request::SetStreamSource {
            device,
            slot,
            source: Some(StreamSource {
                buffer,
                offset,
                stride,
            }),
        });
    }
    call(Request::SetIndices {
        device,
        buffer: Some(index),
        base_vertex: 0,
    });
    for (stream, frequency) in [(0, STREAM_INDEXED_DATA | 5), (1, STREAM_INSTANCE_DATA | 2)] {
        call(Request::D3d9 {
            request: D3d9Request::SetStreamSourceFreq {
                device,
                stream,
                setting: frequency,
            },
        });
    }
    call(Request::BeginScene { device });
    let request = Request::DrawIndexed {
        device,
        draw: IndexedDraw {
            primitive: Primitive::TriangleList,
            base_vertex: 0,
            min_vertex: 0,
            vertex_count: 3,
            start_index: 0,
            primitive_count: 1,
        },
    };
    call(request.clone());
    call(request);
    let commands = f.gpu.take_commands();
    let expansions: Vec<_> = commands
        .iter()
        .filter_map(|c| match c {
            Command::UploadBuffer { bytes, .. } if bytes.len() == 20 => Some(bytes),
            _ => None,
        })
        .collect();
    assert_eq!(expansions.len(), 1);
    assert_eq!(
        &expansions[0][..],
        &[
            4, 5, 6, 7, 4, 5, 6, 7, 12, 13, 14, 15, 12, 13, 14, 15, 20, 21, 22, 23
        ]
    );
    let draws: Vec<_> = commands
        .iter()
        .filter_map(|c| match c {
            Command::ProgramDraw(d) => Some(d),
            _ => None,
        })
        .collect();
    assert_eq!(draws.len(), 2);
    assert_eq!(draws[0].instances, 5);
    assert_eq!(draws[0].streams[1].buffer, draws[1].streams[1].buffer);
}

#[test]
fn lost_device_creates_lockable_dummy_backings_and_retains_managed_bytes_after_reset() {
    use ringdx::direct3d::programmed::{BufferType, DeviceStatus};
    let mut f = Fixture::new(Version::D3d9);
    let device = f.device;
    let bytes_before = f.gpu.allocated_bytes();
    let mut call = |request| f.api.call(&mut f.gpu, request);
    call(Request::SetDeviceStatus {
        device,
        status: DeviceStatus::Lost,
    })
    .unwrap();
    let image = handle(
        call(Request::CreateImage {
            device,
            spec: spec(Pool::Managed),
        })
        .unwrap(),
    );
    let buffer = handle(
        call(Request::CreateBuffer {
            device,
            size: 8,
            buffer_type: BufferType::Vertex,
            pool: Pool::Default,
            usage: Usage(Usage::DYNAMIC),
        })
        .unwrap(),
    );
    let Response::BufferLease(l) = call(Request::LockBuffer {
        device,
        buffer,
        offset: 0,
        size: 0,
        flags: LockFlags(LockFlags::DISCARD),
    })
    .unwrap() else {
        panic!()
    };
    call(Request::UnlockBuffer {
        device,
        buffer,
        token: l.token,
        bytes: vec![31; 8],
    })
    .unwrap();
    let Response::ImageLease(mut l) = call(Request::LockImage {
        device,
        image,
        level: 0,
        rect: None,
        flags: LockFlags(0),
    })
    .unwrap() else {
        panic!()
    };
    l.pixels.bytes.fill(21);
    call(Request::UnlockImage {
        device,
        image,
        level: 0,
        token: l.token,
        pixels: Some(l.pixels),
    })
    .unwrap();
    assert_eq!(f.gpu.allocated_bytes(), bytes_before);
    assert!(f.gpu.take_commands().is_empty());
    let presentation = Presentation {
        flags: 0,
        refresh_hz: 0,
        device_window: None,
        width: 4,
        height: 4,
        format: PixelFormat::Xrgb8888,
        sample_count: 1,
        sample_quality: 0,
        back_buffer_count: 1,
        windowed: true,
        interval: 0,
        swap_effect: SwapEffect::Discard,
        depth: None,
    };
    let mut call = |request| f.api.call(&mut f.gpu, request);
    call(Request::SetDeviceStatus {
        device,
        status: DeviceStatus::NotReset,
    })
    .unwrap();
    assert_eq!(
        call(Request::Reset {
            device,
            presentation
        })
        .unwrap_err(),
        Error::INVALID_CALL
    );
    call(Request::Release { handle: buffer }).unwrap();
    call(Request::Reset {
        device,
        presentation,
    })
    .unwrap();
    let storage = f
        .api
        .readback_texture(&mut f.gpu, device, image, 0)
        .unwrap();
    assert_eq!(f.gpu.pixels(&storage).unwrap().bytes, [21; 64]);
}

#[test]
fn creating_thread_owns_reset_and_cooperative_level() {
    use ringdx::direct3d::programmed::D3d9Request;
    let mut f = Fixture::new(Version::D3d9);
    let factory = handle(
        f.api
            .call(
                &mut f.gpu,
                Request::CreateFactory {
                    version: Version::D3d9,
                },
            )
            .unwrap(),
    );
    let presentation = Presentation {
        flags: 0,
        refresh_hz: 0,
        device_window: None,
        width: 4,
        height: 4,
        format: PixelFormat::Xrgb8888,
        sample_count: 1,
        sample_quality: 0,
        back_buffer_count: 1,
        windowed: true,
        interval: 0,
        swap_effect: SwapEffect::Discard,
        depth: None,
    };
    let device = handle(
        f.api
            .call_on_thread(
                &mut f.gpu,
                42,
                Request::CreateDevice {
                    creation: Default::default(),
                    factory,
                    presentation,
                },
            )
            .unwrap(),
    );
    let status = Request::D3d9 {
        request: D3d9Request::TestCooperativeLevel { device },
    };
    assert_eq!(
        f.api
            .call_on_thread(&mut f.gpu, 43, status.clone())
            .unwrap_err(),
        Error::INVALID_CALL
    );
    f.api.call_on_thread(&mut f.gpu, 42, status).unwrap();
    let reset = Request::Reset {
        device,
        presentation,
    };
    assert_eq!(
        f.api
            .call_on_thread(&mut f.gpu, 43, reset.clone())
            .unwrap_err(),
        Error::INVALID_CALL
    );
    f.api.call_on_thread(&mut f.gpu, 42, reset).unwrap();
}

#[test]
fn mixed_device_admission_uses_the_virtual_adapter_and_vertex_mode() {
    use ringdx::direct3d::programmed::{AdapterRequest as A, CreationParameters};
    let mut f = Fixture::new(Version::D3d9);
    let factory = handle(
        f.api
            .call(
                &mut f.gpu,
                Request::CreateFactory {
                    version: Version::D3d9,
                },
            )
            .unwrap(),
    );
    let mut call = |req| f.api.call(&mut f.gpu, req);
    let modes = |adapter, format| Request::Adapter {
        factory,
        adapter,
        request: A::ModeCount {
            format: Some(format),
        },
    };
    assert!(matches!(
        call(modes(0, PixelFormat::Xrgb8888)),
        Ok(Response::Number(1))
    ));
    assert!(matches!(
        call(modes(0, PixelFormat::Argb8888)),
        Ok(Response::Number(0))
    ));
    assert_eq!(
        call(modes(1, PixelFormat::Xrgb8888)).unwrap_err(),
        Error::INVALID_CALL
    );
    assert_eq!(
        call(Request::Adapter {
            factory,
            adapter: 0,
            request: A::EnumMode {
                mode: 1,
                format: Some(PixelFormat::Xrgb8888)
            }
        })
        .unwrap_err(),
        Error::INVALID_CALL
    );
    let presentation = Presentation {
        flags: 0,
        refresh_hz: 0,
        device_window: None,
        width: 8,
        height: 8,
        format: PixelFormat::Xrgb8888,
        sample_count: 1,
        sample_quality: 0,
        back_buffer_count: 1,
        windowed: true,
        interval: 0,
        swap_effect: SwapEffect::Discard,
        depth: None,
    };
    let create = |flags| Request::CreateDevice {
        factory,
        presentation,
        creation: CreationParameters {
            behavior_flags: flags,
            ..Default::default()
        },
    };
    assert_eq!(call(create(0x60)).unwrap_err(), Error::INVALID_CALL);
    let mixed = handle(call(create(0x80)).unwrap());
    assert!(matches!(
        call(Request::GetSoftwareVertexProcessing { device: mixed }),
        Ok(Response::Bool(false))
    ));
    call(Request::SetSoftwareVertexProcessing {
        device: mixed,
        enabled: true,
    })
    .unwrap();
    assert!(matches!(
        call(Request::GetSoftwareVertexProcessing { device: mixed }),
        Ok(Response::Bool(true))
    ));
    assert!(
        matches!(call(Request::GetCreationParameters{device:mixed}),Ok(Response::CreationParameters(p)) if p.behavior_flags==0x80)
    );
    let hardware = handle(call(create(0x40)).unwrap());
    assert_eq!(
        call(Request::SetSoftwareVertexProcessing {
            device: hardware,
            enabled: true
        })
        .unwrap_err(),
        Error::INVALID_CALL
    );
}

#[test]
fn nonindexed_software_vertex_dividers_rebase_at_unaligned_vertex_start() {
    use ringdx::direct3d::programmed::{
        BufferType, CreationParameters, D3d9Request, Primitive, ShaderBinding, StreamSource,
    };
    use ringdx::graphics::Command;
    let mut f = Fixture::with_creation(
        Version::D3d9,
        CreationParameters {
            behavior_flags: 0x20,
            ..Default::default()
        },
    );
    let device = f.device;
    let mut call = |op| f.api.call(&mut f.gpu, op).unwrap();
    let decl = handle(call(Request::CreateDeclaration {
        device,
        bytes: vec![
            0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 4, 0, 10, 0, 255, 0, 0, 0, 17, 0, 0, 0,
        ],
    }));
    call(Request::SetDeclaration {
        device,
        declaration: decl,
    });
    let tokens: &[u32] = &[
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, 0x0200001f, 0x8000000a, 0x900f0001,
        0x0200001f, 0x80000000, 0xe00f0000, 0x0200001f, 0x8000000a, 0xe00f0001, 0x02000001,
        0xe00f0000, 0x90e40000, 0x02000001, 0xe00f0001, 0x90e40001, 0xffff,
    ];
    let shader = handle(call(Request::CreateShader {
        device,
        bytes: tokens.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }));
    call(Request::SetShader {
        device,
        stage: ShaderBinding {
            vertex: true,
            shader: Some(shader),
        },
    });
    for (slot, size, stride) in [(0, 84, 12), (1, 12, 4)] {
        let buffer = handle(call(Request::CreateBuffer {
            device,
            size,
            buffer_type: BufferType::Vertex,
            pool: Pool::SystemMem,
            usage: Usage(0),
        }));
        let Response::BufferLease(lease) = call(Request::LockBuffer {
            device,
            buffer,
            offset: 0,
            size: 0,
            flags: LockFlags(0),
        }) else {
            panic!()
        };
        call(Request::UnlockBuffer {
            device,
            buffer,
            token: lease.token,
            bytes: (0..size as u8).collect(),
        });
        call(Request::SetStreamSource {
            device,
            slot,
            source: Some(StreamSource {
                buffer,
                offset: 0,
                stride,
            }),
        });
    }
    call(Request::D3d9 {
        request: D3d9Request::SetStreamSourceFreq {
            device,
            stream: 1,
            setting: 3,
        },
    });
    call(Request::BeginScene { device });
    call(Request::Draw {
        device,
        primitive: Primitive::TriangleList,
        start_vertex: 1,
        primitive_count: 2,
    });
    let commands = f.gpu.take_commands();
    let draw = commands
        .iter()
        .find_map(|c| {
            if let Command::ProgramDraw(d) = c {
                Some(d)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(draw.range, 0..6);
    assert!(!draw.streams[1].per_instance);
    assert_eq!(draw.streams[0].offset, 12);
    let repeated = commands
        .iter()
        .find_map(|c| match c {
            Command::UploadBuffer { buffer, bytes, .. } if buffer == &draw.streams[1].buffer => {
                Some(bytes)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        repeated.iter().step_by(4).copied().collect::<Vec<_>>(),
        [0, 0, 4, 4, 4, 8]
    );
}

#[test]
fn surfaces_retain_their_texture_or_additional_chain_until_the_last_view_release() {
    let mut f = Fixture::new(Version::D3d9);
    let device = f.device;
    let mut call = |op| f.api.call(&mut f.gpu, op);
    let texture = handle(
        call(Request::CreateImage {
            device,
            spec: spec(Pool::Managed),
        })
        .unwrap(),
    );
    let mip = handle(
        call(Request::SurfaceLevel {
            device,
            texture,
            level: 1,
        })
        .unwrap(),
    );
    let chain = handle(
        call(Request::CreateAdditionalSwapChain {
            device,
            presentation: Presentation {
                flags: 0,
                refresh_hz: 0,
                device_window: None,
                width: 8,
                height: 8,
                back_buffer_count: 1,
                format: PixelFormat::Argb8888,
                interval: 0,
                depth: None,
                swap_effect: SwapEffect::Discard,
                windowed: true,
                sample_count: 1,
                sample_quality: 0,
            },
        })
        .unwrap(),
    );
    let Response::Handle(back) = call(Request::BackBuffer {
        device,
        chain: Some(chain),
        index: 0,
    })
    .unwrap() else {
        panic!()
    };
    for (parent, view) in [(texture, mip), (chain, back)] {
        call(Request::Release { handle: parent }).unwrap();
        let restored = handle(
            call(Request::Texture {
                device,
                request: T::GetContainer { view },
            })
            .unwrap(),
        );
        assert_eq!(restored, parent);
        call(Request::Release { handle: restored }).unwrap();
        call(Request::Release { handle: view }).unwrap();
        assert_eq!(
            call(Request::AddRef { handle: parent }).unwrap_err(),
            Error::INVALID_CALL
        );
    }
}
