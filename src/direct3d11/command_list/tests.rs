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

#[allow(dead_code)]
#[path = "../../../tests/support/dxbc.rs"]
mod fixtures;

#[test]
fn deferred_draws_use_replay_order_and_isolate_both_contexts() {
    use crate::{
        direct3d11::InputElement,
        graphics::{
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
    };

    #[derive(Default)]
    struct Receiver(Vec<u8>);

    impl Renderer for Receiver {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw_modern(
            &mut self,
            draw: &crate::graphics::modern::Draw<'_>,
        ) -> std::result::Result<(), RenderError> {
            self.0
                .push(draw.streams[3].as_ref().unwrap().data.host().unwrap()[0]);
            Ok(())
        }
    }

    let device = device();
    let mut backend = Receiver::default();
    let immediate = device.immediate_context();
    let mut deferred = device.create_deferred_context().unwrap();
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let target = device.create_render_target_view(&texture).unwrap();
    let vertex = device
        .create_vertex_shader(&fixtures::vertex_shader())
        .unwrap();
    let pixel = device
        .create_pixel_shader(&fixtures::pixel_shader())
        .unwrap();
    let element = InputElement {
        semantic: "POSITION",
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 3,
        offset: 0,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(
            &[
                element,
                InputElement {
                    semantic: "COLOR",
                    offset: 16,
                    ..element
                },
            ],
            &vertex,
        )
        .unwrap();
    let buffer = device
        .create_buffer(
            BufferDesc {
                byte_width: 96,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Default,
            },
            None,
        )
        .unwrap();
    let viewport = Viewport {
        x: 0.,
        y: 0.,
        width: 2.,
        height: 2.,
        near: 0.,
        far: 1.,
    };
    immediate.set_topology(Some(Assembly::Points)).unwrap();
    deferred.set_render_target(Some(&target)).unwrap();
    deferred.set_viewport(Some(viewport)).unwrap();
    deferred.set_topology(Some(Assembly::Triangles)).unwrap();
    deferred.set_vertex_shader(Some(&vertex)).unwrap();
    deferred.set_pixel_shader(Some(&pixel)).unwrap();
    deferred.set_input_layout(Some(&layout)).unwrap();
    deferred.set_vertex_buffer(3, Some(&buffer), 32, 0).unwrap();

    deferred.update_buffer(&buffer, &[11; 96]).unwrap();
    deferred.draw(3, 0).unwrap();
    deferred.update_buffer(&buffer, &[22; 96]).unwrap();
    deferred.draw(3, 0).unwrap();
    let commands = deferred.finish_command_list_with_state(true).unwrap();
    assert_eq!(deferred.topology(), Some(Assembly::Triangles));
    assert_eq!(immediate.topology(), Some(Assembly::Points));
    assert!(immediate.render_target().is_none());

    deferred.draw(3, 0).unwrap();
    let continuation = deferred.finish_command_list_with_state(false).unwrap();
    assert_eq!(deferred.topology(), None);

    for restore in [true, false] {
        immediate
            .execute_command_list_with_state(&mut backend, &commands, restore)
            .unwrap();
        assert_eq!(immediate.topology(), restore.then_some(Assembly::Points));
        assert!(immediate.render_target().is_none());
    }
    immediate.update_buffer(&buffer, &[33; 96]).unwrap();
    immediate
        .execute_command_list(&mut backend, &continuation)
        .unwrap();
    assert_eq!(backend.0, [11, 22, 11, 22, 33]);
}
