use super::*;
use crate::{
    direct3d11::{
        BufferBind, BufferDesc, BufferUsage, Texture2DDesc, TextureBind, TextureData, TextureUsage,
    },
    dxgi,
    graphics::{Clear, Draw, PixelFormat, Rect, RenderError},
};

struct Backend;

impl Renderer for Backend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn device() -> Device {
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    Device::new(factory.enum_adapter(0).unwrap(), &Backend)
}

#[test]
fn deferred_writes_own_pitched_source_bytes_and_replay() {
    let device = device();
    let mut backend = Backend;
    let immediate = device.immediate_context();
    let mut deferred = device.create_deferred_context().unwrap();
    let buffer = device
        .create_buffer(
            BufferDesc {
                byte_width: 4,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Default,
            },
            Some(&[0; 4]),
        )
        .unwrap();
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[TextureData {
                bytes: &[0; 16],
                row_pitch: 8,
            }]),
        )
        .unwrap();
    let mut bytes = [1, 2, 3, 4, 99, 99, 99, 99, 5, 6, 7, 8];
    let region = Some(Rect {
        left: 1,
        top: 0,
        right: 2,
        bottom: 2,
    });
    deferred.update_buffer(&buffer, &bytes).unwrap();
    deferred
        .update_texture_2d(
            &texture,
            0,
            region,
            TextureData {
                bytes: &bytes,
                row_pitch: 8,
            },
        )
        .unwrap();
    bytes.fill(111);
    let commands = deferred.finish_command_list().unwrap();
    assert_eq!(&*buffer.1.snapshot().unwrap(), &[0; 4]);
    let check_texture = |expected: &[u8]| {
        texture
            .image()
            .try_read(|bytes| assert_eq!(bytes, expected))
            .unwrap();
    };
    check_texture(&[0; 16]);
    let expected = [0, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8];
    for _ in 0..2 {
        immediate
            .execute_command_list(&mut backend, &commands)
            .unwrap();
        assert_eq!(&*buffer.1.snapshot().unwrap(), &[1, 2, 3, 4]);
        check_texture(&expected);
        immediate.update_buffer(&buffer, &bytes).unwrap();
        immediate
            .update_texture_2d(
                &mut backend,
                &texture,
                0,
                None,
                TextureData {
                    bytes: &[0; 16],
                    row_pitch: 8,
                },
            )
            .unwrap();
    }
}
