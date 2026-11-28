use ringdx::direct3d::{DeviceClass, Direct3d, Direct3dRequest, Direct3dResponse};
use ringdx::directdraw::{
    CallError, DirectDraw, DirectDrawRequest, DirectDrawResponse, DisplayMode, SurfaceDesc,
    Version, caps, cooperative, lock_flags,
};
use ringdx::graphics::{Command, Graphics, PixelData, PixelFormat};

#[test]
fn directdraw_upload_direct3d_draw_and_flip_use_the_same_storage() {
    let mut graphics = Graphics::new();
    let mut ddraw = DirectDraw::new(graphics.max_extent());
    let mut d3d = Direct3d::new();
    let mode = DisplayMode {
        width: 32,
        height: 32,
        depth: 32,
        refresh_hz: 60,
    };
    ddraw
        .call(
            &mut graphics,
            DirectDrawRequest::ConfigureModes {
                modes: vec![mode],
                initial_mode: mode,
            },
        )
        .unwrap();
    let factory = ddraw.create_factory(Version::V7).unwrap().handle;
    ddraw
        .set_cooperative_level(
            factory,
            Some(1),
            cooperative::FULLSCREEN | cooperative::EXCLUSIVE,
        )
        .unwrap();
    let desc = SurfaceDesc {
        back_buffers: 1,
        ..SurfaceDesc::simple(
            mode.width,
            mode.height,
            PixelFormat::Xrgb8888,
            caps::PRIMARY | caps::COMPLEX | caps::FLIP | caps::DEVICE_3D,
        )
    };
    let front = ddraw.create_surface(&mut graphics, factory, desc).unwrap();
    let back = ddraw
        .attached_surface(front, caps::BACK_BUFFER, Version::V7)
        .unwrap();
    let texture = ddraw.surface_for_draw(back.handle).unwrap().texture;
    let access = ddraw
        .lock(&mut graphics, back, None, lock_flags::WRITE_ONLY)
        .unwrap();
    let data = PixelData {
        bytes: access.bytes,
        pitch: access.pitch,
    };
    ddraw
        .call(
            &mut graphics,
            DirectDrawRequest::Unlock {
                surface: back.handle,
                version: Version::V7,
                selector: ringdx::directdraw::UnlockSelector::Rect(None),
                data: Some(data),
            },
        )
        .unwrap();

    let response = d3d
        .call(
            Direct3dRequest::CreateDevice {
                target: back.handle,
                version: ringdx::direct3d::Version::V7,
                class: DeviceClass::Hal,
            },
            &mut graphics,
            &mut ddraw,
        )
        .unwrap();
    let Direct3dResponse::Device(view) = response else {
        panic!("expected a Direct3D device");
    };
    let device = view.handle;

    let mut vertices = Vec::new();
    for [x, y] in [[2.0f32, 2.0], [28.0, 2.0], [2.0, 28.0]] {
        for value in [x, y, 0.5, 1.0] {
            vertices.extend(value.to_le_bytes());
        }
        vertices.extend(0xff00_ff00u32.to_le_bytes());
    }
    let calls = [
        Direct3dRequest::SetRenderState {
            device,
            state: 7,
            value: 0,
        },
        Direct3dRequest::SetRenderState {
            device,
            state: 22,
            value: 1,
        },
        Direct3dRequest::BeginScene { device },
        Direct3dRequest::DrawPrimitive {
            device,
            primitive: 4,
            fvf: 0x44,
            vertices,
            count: 3,
            stride: None,
            indices: None,
        },
        Direct3dRequest::EndScene { device },
    ];
    for request in calls {
        d3d.call(request, &mut graphics, &mut ddraw).unwrap();
    }

    assert!(matches!(
        ddraw.lock(&mut graphics, back, None, lock_flags::READ_ONLY),
        Err(CallError::NeedsReadback(candidate)) if candidate == texture
    ));
    let response = ddraw
        .call(
            &mut graphics,
            DirectDrawRequest::Flip {
                surface: front,
                version: Version::V7,
                target: None,
                flags: 0,
            },
        )
        .unwrap();
    assert!(matches!(response, DirectDrawResponse::Ok));
    let commands = graphics.take_commands();
    let [
        Command::Upload {
            texture: uploaded, ..
        },
        Command::Draw(draw),
        Command::Present(displayed),
    ] = commands.as_slice()
    else {
        panic!("expected upload, draw and present: {commands:?}");
    };
    assert_eq!(uploaded, &texture);
    assert_eq!(draw.target, texture);
    assert_eq!(displayed.texture, texture);
    assert_eq!(ddraw.surface_for_draw(front).unwrap().texture, texture);
}
