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

use crate::direct3d11::test_dxbc as fixtures;

#[test]
fn deferred_draws_use_replay_order_and_isolate_both_contexts() {
    use crate::{
        direct3d11::{InputElement, RasterizerDesc},
        graphics::{
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
    };

    type Region = Option<(Viewport, Option<Rect>)>;

    #[derive(Default)]
    struct Receiver {
        vertices: Vec<u8>,
        edges: Vec<[u8; 3]>,
        regions: Vec<[Region; 4]>,
    }

    impl Renderer for Receiver {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn copy_modern_buffer(
            &mut self,
            src: &crate::graphics::modern::BufferMemory,
            from: u32,
            dst: &crate::graphics::modern::BufferMemory,
            to: u32,
            len: u32,
        ) -> std::result::Result<(), RenderError> {
            dst.write_upload(
                to as usize,
                &src.cpu_contents().unwrap()[from as usize..(from + len) as usize],
            )
        }
        fn draw_modern(
            &mut self,
            draw: &crate::graphics::modern::Draw<'_>,
        ) -> std::result::Result<(), RenderError> {
            let bytes = draw.streams[3].as_ref().unwrap().data.host().unwrap();
            self.vertices.push(bytes[0]);
            self.edges.push([bytes[7], bytes[8], bytes[12]]);
            assert_eq!(draw.raster_regions.viewport_count(), 2);
            assert_eq!(
                draw.raster_regions.select(0),
                Some((draw.viewport, draw.scissor))
            );
            self.regions
                .push([0, 1, 2, 16].map(|index| draw.raster_regions.select(index)));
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
    let secondary = Viewport { x: 2., ..viewport };
    let moved = Viewport { x: 4., ..viewport };
    let scissor = SignedRect::new(-2, 1, 4, 6);
    let second_scissor = SignedRect::new(2, -1, 7, 8);
    let rasterizer = device
        .create_rasterizer_state(RasterizerDesc {
            scissor_enable: true,
            ..Default::default()
        })
        .unwrap();
    immediate.set_topology(Some(Assembly::Points)).unwrap();
    immediate.set_viewports(&[secondary, viewport]).unwrap();
    immediate
        .set_scissor_rects(&[second_scissor, scissor])
        .unwrap();
    deferred.set_render_target(Some(&target)).unwrap();
    let mut viewports = [viewport, secondary];
    let immediate_viewports = [secondary, viewport];
    let immediate_scissors = [second_scissor, scissor];
    deferred.set_viewports(&viewports).unwrap();
    deferred.set_scissor_rects(&[scissor]).unwrap();
    deferred.set_rasterizer_state(Some(&rasterizer)).unwrap();
    deferred.set_topology(Some(Assembly::Triangles)).unwrap();
    deferred.set_vertex_shader(Some(&vertex)).unwrap();
    deferred.set_pixel_shader(Some(&pixel)).unwrap();
    deferred.set_input_layout(Some(&layout)).unwrap();
    deferred.set_vertex_buffer(3, Some(&buffer), 32, 0).unwrap();

    use crate::direct3d11::revision1::{CopyIntent, DiscardKey};
    let key = DiscardKey::buffer(&buffer);
    let live = device.create_buffer(buffer.desc(), Some(&[0; 96])).unwrap();
    let mut captured = [11; 96];
    deferred
        .record_copy_intent(CopyIntent::Discard, key, |ctx| {
            ctx.update_buffer(&buffer, &captured)
        })
        .unwrap();
    captured.fill(99);
    deferred.draw(3, 0).unwrap();
    viewports[1] = moved;
    deferred.set_viewports(&viewports).unwrap();
    deferred
        .set_scissor_rects(&[scissor, second_scissor])
        .unwrap();
    deferred
        .record_copy_intent(CopyIntent::NoOverwrite, key, |ctx| {
            ctx.update_buffer_region(&buffer, 0, &[22; 4])
        })
        .unwrap();
    deferred
        .record_copy_intent(CopyIntent::NoOverwrite, key, |ctx| {
            ctx.copy_buffer_region_impl(&buffer, 8, &live, 0..4, true)
        })
        .unwrap();
    deferred.draw(3, 0).unwrap();
    let commands = deferred.finish_command_list_with_state(true).unwrap();
    assert_eq!(deferred.topology(), Some(Assembly::Triangles));
    assert_eq!(&*deferred.viewports(), &viewports);
    assert_eq!(&*deferred.scissor_rects(), &[scissor, second_scissor]);
    assert_eq!(immediate.topology(), Some(Assembly::Points));
    assert!(immediate.render_target().is_none());

    deferred.draw(3, 0).unwrap();
    let continuation = deferred.finish_command_list_with_state(false).unwrap();
    assert_eq!(deferred.topology(), None);
    assert!(deferred.viewports().is_empty());
    assert!(deferred.scissor_rects().is_empty());

    for restore in [true, false] {
        immediate
            .update_buffer(&live, &[if restore { 44 } else { 55 }; 96])
            .unwrap();
        immediate
            .execute_command_list_with_state(&mut backend, &commands, restore)
            .unwrap();
        assert_eq!(immediate.topology(), restore.then_some(Assembly::Points));
        assert!(immediate.render_target().is_none());
        assert_eq!(
            &*immediate.viewports(),
            if restore {
                &immediate_viewports[..]
            } else {
                &[]
            }
        );
        assert_eq!(
            &*immediate.scissor_rects(),
            if restore {
                &immediate_scissors[..]
            } else {
                &[]
            }
        );
    }
    immediate.update_buffer(&buffer, &[33; 96]).unwrap();
    immediate
        .execute_command_list(&mut backend, &continuation)
        .unwrap();
    assert_eq!(backend.vertices, [11, 22, 11, 22, 33]);
    assert_eq!(
        backend.edges,
        [
            [11, 11, 11],
            [11, 44, 11],
            [11, 11, 11],
            [11, 55, 11],
            [33, 33, 33]
        ]
    );
    let clipped = Some(Rect {
        left: 0,
        top: 1,
        right: 4,
        bottom: 6,
    });
    let empty = Some(Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    });
    let second_clipped = Some(Rect {
        left: 2,
        top: 0,
        right: 7,
        bottom: 8,
    });
    let first = [
        Some((viewport, clipped)),
        Some((secondary, empty)),
        None,
        Some((viewport, clipped)),
    ];
    let second = [
        Some((viewport, clipped)),
        Some((moved, second_clipped)),
        None,
        Some((viewport, clipped)),
    ];
    assert_eq!(backend.regions, [first, second, first, second, second]);
}

#[test]
fn predication_uses_the_issued_generation_and_restores_context_binding() {
    use crate::graphics::{GpuPredicate, modern::BufferMemory};

    struct PredicateBackend {
        result: bool,
        colors: Vec<[f32; 4]>,
    }

    impl Renderer for PredicateBackend {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
            self.colors.push(clear.color.unwrap());
            Ok(())
        }

        fn supports_occlusion_predicates(&self) -> bool {
            true
        }

        fn finish_occlusion(
            &mut self,
            _: &BufferMemory,
        ) -> std::result::Result<GpuPredicate, RenderError> {
            let query = GpuPredicate::default();
            query.finish(Ok(self.result));
            Ok(query)
        }
    }

    let mut backend = PredicateBackend {
        result: false,
        colors: Vec::new(),
    };
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
    let context = device.immediate_context();
    assert!(!context.predication().1);
    let predicate = device.create_occlusion_predicate().unwrap();
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 1,
                height: 1,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let target = device.create_render_target_view(&texture).unwrap();
    assert_eq!(
        context.set_predication(Some(&predicate), false),
        Err(Error::INVALID_CALL)
    );
    context.begin_occlusion_predicate(&predicate).unwrap();
    assert_eq!(
        context.set_predication(Some(&predicate), true),
        Err(Error::INVALID_CALL)
    );
    context
        .end_occlusion_predicate(&mut backend, &predicate)
        .unwrap();
    context.set_predication(Some(&predicate), false).unwrap();
    let (bound, value) = context.predication();
    assert!(bound.unwrap().same_object(&predicate));
    assert!(!value);
    assert_eq!(
        context.begin_occlusion_predicate(&predicate),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        context.end_occlusion_predicate(&mut backend, &predicate),
        Err(Error::INVALID_CALL)
    );
    let blue = [0., 0., 1., 1.];
    let green = [0., 1., 0., 1.];
    context
        .clear_render_target_view(&mut backend, &target, blue)
        .unwrap();
    assert!(backend.colors.is_empty());
    context.set_predication(None, true).unwrap();
    let (bound, value) = context.predication();
    assert!(bound.is_none() && value);

    let mut deferred = device.create_deferred_context().unwrap();
    let replayed = device.create_occlusion_predicate().unwrap();
    deferred.begin_occlusion_predicate(&replayed).unwrap();
    assert_eq!(
        deferred.set_predication(Some(&replayed), false),
        Err(Error::INVALID_CALL)
    );
    deferred.end_occlusion_predicate(&replayed).unwrap();
    deferred.set_predication(Some(&replayed), false).unwrap();
    assert_eq!(
        deferred.begin_occlusion_predicate(&replayed),
        Err(Error::INVALID_CALL)
    );
    deferred.clear_render_target_view(&target, blue).unwrap();
    deferred.set_predication(Some(&replayed), true).unwrap();
    deferred.clear_render_target_view(&target, green).unwrap();
    let commands = deferred.finish_command_list().unwrap();
    context
        .execute_command_list(&mut backend, &commands)
        .unwrap();
    assert_eq!(backend.colors, [green]);
    assert!(context.predication().0.is_none() && context.predication().1);
    backend.result = true;
    context
        .execute_command_list_with_state(&mut backend, &commands, false)
        .unwrap();
    assert_eq!(backend.colors, [green, blue]);
    assert!(context.predication().0.is_none() && !context.predication().1);

    let arguments = device
        .create_indirect_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind(0),
                usage: BufferUsage::Default,
            },
            None,
            None,
        )
        .unwrap();
    let mut deferred = device.create_deferred_context().unwrap();
    let pending = device.create_occlusion_predicate().unwrap();
    deferred.set_topology(Some(Assembly::Triangles)).unwrap();
    deferred.begin_occlusion_predicate(&pending).unwrap();
    deferred.draw_instanced_indirect(&arguments, 0).unwrap();
    deferred.end_occlusion_predicate(&pending).unwrap();
    let commands = deferred.finish_command_list().unwrap();
    context.set_topology(Some(Assembly::Points)).unwrap();
    {
        let mut replay = Replay::new(&context, &mut backend, &commands, true).unwrap();
        assert!(replay.advance(&mut backend, true).unwrap().is_some());
        assert_eq!(context.topology(), Some(Assembly::Triangles));
        assert!(pending.is_active());
    }
    assert_eq!(context.topology(), Some(Assembly::Points));
    assert!(!pending.is_active());
    assert!(context.context_state().occlusion.borrow().is_empty());
}
