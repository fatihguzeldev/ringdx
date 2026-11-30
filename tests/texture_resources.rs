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
        let mut api = Session::new();
        let mut gpu = Graphics::new();
        let factory = handle(
            api.call(&mut gpu, Request::CreateFactory { version })
                .unwrap(),
        );
        let presentation = Presentation {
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
