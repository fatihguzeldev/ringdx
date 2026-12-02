use ringdx::{
    direct3d11::{Device, Error},
    dxgi::{AdapterDesc, Factory},
    graphics::{Clear, DeviceLoss, Draw, Image, RenderError, Renderer},
};
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

#[path = "support/dxbc.rs"]
mod dxbc_fixtures;

fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test renderer should complete synchronously"),
    }
}

#[derive(Default)]
struct TestRenderer {
    loss: DeviceLoss,
    submissions: usize,
    clears: Vec<(Image, [f32; 4])>,
    remove_on_submit: bool,
}

impl Renderer for TestRenderer {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }
    fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn clear(&mut self, clear: Clear<'_>) -> Result<(), RenderError> {
        self.clears
            .push((clear.target.clone(), clear.color.unwrap()));
        Ok(())
    }
    fn preload(&mut self, _: &Image) -> Result<(), RenderError> {
        Ok(())
    }
    fn submit_pending(&mut self) -> Result<(), RenderError> {
        self.submissions += 1;
        if self.remove_on_submit {
            return Err(RenderError::DeviceLost);
        }
        Ok(())
    }
}

#[test]
fn immediate_context_keeps_its_device_and_object_identity() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let context = device.immediate_context();
    assert!(context.same_object(&device.immediate_context()));
    assert!(!context.same_object(&sibling.immediate_context()));
    assert!(context.device().same_object(&device));
    drop(device);
    assert!(context.same_object(&context.device().immediate_context()));
    context.flush(&mut queue).unwrap();
    assert_eq!(queue.submissions, 1);
}

#[test]
fn flushing_rejects_a_foreign_or_removed_backend_without_submitting() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let mut foreign = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    assert_eq!(context.flush(&mut foreign), Err(Error::INVALID_CALL));
    assert_eq!(foreign.submissions, 0);
    queue.loss.report();
    assert_eq!(context.flush(&mut queue), Err(Error::DEVICE_REMOVED));
    assert_eq!(queue.submissions, 0);
}

#[test]
fn a_backend_removal_result_stays_visible_on_the_device() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer {
        remove_on_submit: true,
        ..Default::default()
    };
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let result = device.immediate_context().flush(&mut queue);
    assert_eq!(result, Err(Error::DEVICE_REMOVED));
    queue.remove_on_submit = false;
    assert_eq!(
        device.immediate_context().flush(&mut queue),
        Err(Error::DEVICE_REMOVED)
    );
    assert_eq!(queue.submissions, 1);
}

#[test]
fn immediate_bindings_survive_context_reacquisition_and_release_with_the_device() {
    use ringdx::{dxgi, graphics::PixelFormat};

    let mut queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let mut chain = ready(factory.create_swap_chain(
        device.dxgi_device(),
        &mut queue,
        dxgi::SwapChainDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Abgr8888,
            buffer_count: 1,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Headless,
        },
    ))
    .unwrap();
    let resize = dxgi::ResizeBuffers {
        width: 3,
        height: 3,
        format: None,
        buffer_count: 0,
    };
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).unwrap())
        .unwrap();
    let view = device.create_render_target_view(&texture).unwrap();
    let context = device.immediate_context();
    context.set_render_target(Some(&view)).unwrap();
    assert!(context.clone().render_target().unwrap().same_object(&view));
    drop((context, view, texture));
    assert_eq!(
        ready(chain.resize_buffers(&mut queue, resize)),
        Err(dxgi::Error::INVALID_CALL)
    );

    let context = device.immediate_context();
    assert_eq!(
        context.render_target().unwrap().resource().dimensions(),
        (2, 2)
    );
    context.clear_state().unwrap();
    assert!(context.render_target().is_none());
    ready(chain.resize_buffers(&mut queue, resize)).unwrap();

    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).unwrap())
        .unwrap();
    let view = device.create_render_target_view(&texture).unwrap();
    context.set_render_target(Some(&view)).unwrap();
    drop((device, context, texture, view));
    // A binding's guest lease may not keep the device and its state alive in a cycle.
    ready(chain.resize_buffers(&mut queue, resize)).unwrap();
}

#[test]
fn geometry_buffers_validate_size_usage_and_device_ownership() {
    use ringdx::direct3d11::{BufferBind, BufferDesc, BufferUsage};

    let queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let immutable = BufferDesc {
        byte_width: 8,
        bind: BufferBind::VERTEX | BufferBind::INDEX,
        usage: BufferUsage::Immutable,
    };
    assert!(matches!(
        device.create_buffer(immutable, None),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_buffer(immutable, Some(&[0; 7])),
        Err(Error::INVALID_ARGUMENT)
    ));
    let buffer = device.create_buffer(immutable, Some(&[0; 9])).unwrap();
    assert_eq!(buffer.desc(), immutable);
    assert!(buffer.device().same_object(&device));
    assert!(buffer.same_object(&buffer.clone()));
    assert!(!buffer.same_object(&device.create_buffer(immutable, Some(&[0; 8])).unwrap()));
    assert_eq!(
        device.immediate_context().update_buffer(&buffer, &[0; 8]),
        Err(Error::INVALID_ARGUMENT)
    );

    let mutable = device
        .create_buffer(
            BufferDesc {
                usage: BufferUsage::Default,
                ..immutable
            },
            None,
        )
        .unwrap();
    assert_eq!(
        sibling.immediate_context().update_buffer(&mutable, &[7; 8]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        device.immediate_context().update_buffer(&mutable, &[0; 7]),
        Err(Error::INVALID_ARGUMENT)
    );
    device
        .immediate_context()
        .update_buffer(&mutable, &[7; 8])
        .unwrap();
}

#[test]
fn assembler_and_constant_slots_retain_current_objects_and_clear_to_defaults() {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferUsage},
        graphics::programmable::IndexWidth,
        shaders::ShaderStage,
    };

    let queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let other = Device::new(adapter, &queue);
    let context = device.immediate_context();
    let desc = BufferDesc {
        byte_width: 32,
        usage: BufferUsage::Default,
        bind: BufferBind::VERTEX | BufferBind::INDEX,
    };
    let geometry = device.create_buffer(desc, None).unwrap();
    let foreign = other.create_buffer(desc, None).unwrap();
    let constants = device
        .create_buffer(
            BufferDesc {
                bind: BufferBind::CONSTANT,
                ..desc
            },
            None,
        )
        .unwrap();
    assert!(matches!(
        device.create_buffer(
            BufferDesc {
                bind: BufferBind::CONSTANT,
                byte_width: 31,
                ..desc
            },
            None
        ),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_buffer(
            BufferDesc {
                bind: BufferBind::CONSTANT | BufferBind::VERTEX,
                ..desc
            },
            None
        ),
        Err(Error::INVALID_ARGUMENT)
    ));

    context
        .set_vertex_buffer(31, Some(&geometry), 8, 4)
        .unwrap();
    context
        .set_index_buffer(Some(&geometry), IndexWidth::U16, 2)
        .unwrap();
    context
        .set_constant_buffer(ShaderStage::Pixel, 0, Some(&constants))
        .unwrap();
    assert_eq!(
        context.set_vertex_buffer(31, Some(&foreign), 8, 4),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_index_buffer(Some(&constants), IndexWidth::U16, 2),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_constant_buffer(ShaderStage::Vertex, 0, Some(&geometry)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_constant_buffer(ShaderStage::Vertex, 14, Some(&constants)),
        Err(Error::INVALID_ARGUMENT)
    );

    let (stream, stride, offset) = device.immediate_context().vertex_buffer(31).unwrap();
    let (index, width, index_offset) = context.index_buffer().unwrap();
    assert_eq!(
        (stride, offset, width, index_offset),
        (8, 4, IndexWidth::U16, 2)
    );
    assert!(stream.same_object(&geometry));
    assert!(index.same_object(&geometry));
    assert!(
        context
            .constant_buffer(ShaderStage::Pixel, 0)
            .unwrap()
            .same_object(&constants)
    );
    assert!(context.constant_buffer(ShaderStage::Vertex, 0).is_none());

    context.clear_state().unwrap();
    assert!(context.vertex_buffer(31).is_none());
    assert!(context.index_buffer().is_none());
    assert!(context.constant_buffer(ShaderStage::Pixel, 0).is_none());
}

#[test]
fn shader_and_input_layout_objects_validate_stages_semantics_and_owners() {
    use ringdx::{direct3d11::InputElement, graphics::modern::VertexFormat};

    let queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let other = Device::new(adapter, &queue);
    let vertex_bytes = dxbc_fixtures::vertex_shader();
    let pixel_bytes = dxbc_fixtures::pixel_shader();
    let vertex = device.create_vertex_shader(&vertex_bytes).unwrap();
    let pixel = device.create_pixel_shader(&pixel_bytes).unwrap();
    assert!(vertex.device().same_object(&device));
    assert!(pixel.device().same_object(&device));
    assert!(vertex.same_object(&vertex.clone()));
    assert!(pixel.same_object(&pixel.clone()));
    assert!(matches!(
        device.create_vertex_shader(&pixel_bytes),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_pixel_shader(&vertex_bytes),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_vertex_shader(b"DXBC"),
        Err(Error::INVALID_ARGUMENT)
    ));

    let position = InputElement {
        semantic: "position",
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 0,
        offset: 0,
        per_instance: false,
    };
    let color = InputElement {
        semantic: "COLOR",
        offset: u32::MAX,
        format: VertexFormat::Unorm8x4,
        ..position
    };
    let layout = device
        .create_input_layout(&[position, color], &vertex)
        .unwrap();
    assert!(layout.same_object(&layout.clone()));
    assert!(layout.device().same_object(&device));
    assert!(matches!(
        device.create_input_layout(&[position], &vertex),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_input_layout(&[position, color, color], &vertex),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_input_layout(
            &[
                position,
                InputElement {
                    format: VertexFormat::Uint4,
                    ..color
                }
            ],
            &vertex
        ),
        Err(Error::UNSUPPORTED)
    ));
    assert!(matches!(
        other.create_input_layout(&[position, color], &vertex),
        Err(Error::INVALID_ARGUMENT)
    ));
}

#[test]
fn opening_a_legacy_texture_checks_the_backend_and_retains_its_shared_token() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let queue = TestRenderer::default();
    let foreign = TestRenderer::default();
    let legacy = d3d9::Factory::for_renderer(d3d9::SdkProfile::D3d9Ex, Default::default(), &queue);
    let desc = AdapterDesc::new(legacy.adapter_luid(0).unwrap())
        .with_legacy_id(legacy.adapter_guid(0).unwrap());
    let factory = Factory::new(vec![desc]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let foreign = Device::new(factory.enum_adapter(0).unwrap(), &foreign);
    let mut legacy_device = legacy
        .create_device(
            1,
            1,
            d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888),
        )
        .unwrap();
    let mut shared = d3d9::SharedResources::new();
    let (texture, token) = shared
        .export_texture(
            &mut legacy_device,
            d3d9::SharedTextureDesc {
                width: 2,
                height: 2,
                format: PixelFormat::Abgr8888,
                usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
            },
        )
        .unwrap();
    assert!(matches!(
        foreign.open_shared_resource(&shared, token),
        Err(Error::INVALID_CALL)
    ));

    let first = device.open_shared_resource(&shared, token).unwrap();
    drop(texture);
    let second = device.open_shared_resource(&shared, token).unwrap();
    assert!(first.same_object(&first.clone()));
    assert!(!first.same_object(&second));
    assert!(second.device().same_object(&device));
    let view = device.create_render_target_view(&second).unwrap();
    assert!(view.resource().same_object(&second));
    assert!(view.device().same_object(&device));
    drop((first, second));
    assert!(device.open_shared_resource(&shared, token).is_ok());
    drop(view);
    assert!(matches!(
        device.open_shared_resource(&shared, token),
        Err(Error::INVALID_ARGUMENT)
    ));
}

#[test]
fn a_deferred_list_holds_the_last_guest_view_and_replays_in_order() {
    use ringdx::{dxgi, graphics::PixelFormat};

    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let mut chain = ready(factory.create_swap_chain(
        device.dxgi_device(),
        &mut queue,
        dxgi::SwapChainDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Abgr8888,
            buffer_count: 1,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Headless,
        },
    ))
    .unwrap();
    let mut deferred = device.create_deferred_context().unwrap();
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).unwrap())
        .unwrap();
    let view = device.create_render_target_view(&texture).unwrap();
    let red = [1., 0., 0., 1.];
    let blue = [0., 0., 1., 1.];
    deferred.clear_render_target_view(&view, red).unwrap();
    deferred.clear_render_target_view(&view, blue).unwrap();
    let commands = deferred.finish_command_list().unwrap();
    let empty = deferred.finish_command_list().unwrap();
    drop((view, texture, deferred));
    let resize = dxgi::ResizeBuffers {
        width: 3,
        height: 3,
        format: None,
        buffer_count: 0,
    };
    assert_eq!(
        ready(chain.resize_buffers(&mut queue, resize)),
        Err(dxgi::Error::INVALID_CALL)
    );
    assert_eq!(chain.generation(), 1);

    let immediate = device.immediate_context();
    assert_eq!(
        sibling
            .immediate_context()
            .execute_command_list(&mut queue, &commands),
        Err(Error::INVALID_ARGUMENT)
    );
    immediate.execute_command_list(&mut queue, &empty).unwrap();
    assert!(queue.clears.is_empty());
    immediate
        .execute_command_list(&mut queue, &commands)
        .unwrap();
    immediate
        .execute_command_list(&mut queue, &commands)
        .unwrap();
    let old_backing = queue.clears[0].0.id();
    assert_eq!(
        queue
            .clears
            .iter()
            .map(|(image, color)| (image.id(), *color))
            .collect::<Vec<_>>(),
        [
            (old_backing, red),
            (old_backing, blue),
            (old_backing, red),
            (old_backing, blue)
        ]
    );
    drop(commands);
    ready(chain.resize_buffers(&mut queue, resize)).unwrap();
    assert_eq!(chain.generation(), 2);
    assert_eq!(queue.clears[0].0.width(), 2);
    assert_eq!(queue.submissions, 0);
}

#[test]
fn legacy_textures_exported_after_replacement_belong_to_the_new_backend() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let original = TestRenderer::default();
    let replacement = TestRenderer::default();
    let legacy = d3d9::Factory::for_renderer(d3d9::SdkProfile::D3d9, Default::default(), &original);
    let params = d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888);
    let mut legacy_device = legacy.create_device(1, 1, params).unwrap();
    original.loss.report();
    legacy_device
        .reset_on_replacement(&replacement, 1, params)
        .unwrap();

    let adapters = Factory::new(vec![
        AdapterDesc::new(1).with_legacy_id(legacy.adapter_guid(0).unwrap()),
    ])
    .unwrap();
    let compatible = Device::new(adapters.enum_adapter(0).unwrap(), &replacement);
    let foreign_backend = TestRenderer::default();
    let foreign = Device::new(adapters.enum_adapter(0).unwrap(), &foreign_backend);
    let mut shared = d3d9::SharedResources::new();
    let (_texture, token) = shared
        .export_texture(
            &mut legacy_device,
            d3d9::SharedTextureDesc {
                width: 2,
                height: 2,
                format: PixelFormat::Abgr8888,
                usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
            },
        )
        .unwrap();

    assert!(compatible.open_shared_resource(&shared, token).is_ok());
    assert!(matches!(
        foreign.open_shared_resource(&shared, token),
        Err(Error::INVALID_CALL)
    ));
}

#[test]
fn legacy_reopen_checks_the_renderer_even_for_matching_adapter_guids() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let queue = TestRenderer::default();
    let unrelated = TestRenderer::default();
    let profile = d3d9::SdkProfile::D3d9Ex;
    let producer_factory = d3d9::Factory::for_renderer(profile, Default::default(), &queue);
    let consumer_factory = d3d9::Factory::for_renderer(profile, Default::default(), &unrelated);
    assert_eq!(
        producer_factory.adapter_guid(0).unwrap(),
        consumer_factory.adapter_guid(0).unwrap()
    );
    let params = d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888);
    let mut producer = producer_factory.create_device(1, 1, params).unwrap();
    let mut compatible = producer_factory.create_device(2, 2, params).unwrap();
    let mut foreign = consumer_factory.create_device(3, 3, params).unwrap();
    let mut shared = d3d9::SharedResources::new();
    let desc = d3d9::SharedTextureDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Abgr8888,
        usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
    };
    let (texture, token) = shared.export_texture(&mut producer, desc).unwrap();
    let alias = shared.open_texture(&mut compatible, token, desc).unwrap();
    assert_eq!(
        alias.surface(0, 0).unwrap().image().id(),
        texture.surface(0, 0).unwrap().image().id()
    );
    assert!(matches!(
        shared.open_texture(&mut foreign, token, desc),
        Err(d3d9::Error::INVALID_CALL)
    ));
}
