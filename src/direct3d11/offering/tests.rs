use super::*;
use crate::{
    direct3d11::{BufferBind, BufferDesc, Texture2DDesc, TextureBind},
    graphics::{Clear, Draw, PixelFormat, RenderError},
    shaders::ShaderStage,
};
use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Backend;

impl Renderer for Backend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn device(renderer: &impl Renderer) -> Device {
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    Device::new(factory.enum_adapter(0).unwrap(), renderer)
}

fn buffer(device: &Device, usage: BufferUsage) -> Buffer {
    device
        .create_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind::VERTEX,
                usage,
            },
            Some(&[42; 16]),
        )
        .unwrap()
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("the mock renderer must run synchronously"),
    }
}

#[test]
fn offering_is_atomic_and_rejects_new_bindings_until_reclaimed() {
    let mut renderer = Backend;
    let device = device(&renderer);
    let context = device.immediate_context();
    let registry = super::super::SharedTextures::default();
    let vertex = buffer(&device, BufferUsage::Default);
    let invalid = buffer(&device, BufferUsage::Immutable);
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let target = device.create_render_target_view(&texture).unwrap();
    let resource = device.create_shader_resource_view(&texture, 0, 1).unwrap();
    let offered = [
        OfferResource::Buffer(vertex.clone()),
        OfferResource::Texture2D(texture),
    ];
    context.set_render_target(Some(&target)).unwrap();
    context.set_vertex_buffer(0, Some(&vertex), 4, 0).unwrap();

    let failed_offer = [
        offered[0].clone(),
        OfferResource::Buffer(invalid),
        offered[1].clone(),
    ];
    assert_eq!(
        registry.offer_resources(&device, &mut renderer, &failed_offer, OfferPriority::Low),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(context.vertex_buffer(0).is_some());
    assert!(context.render_target().is_some());

    registry
        .offer_resources(&device, &mut renderer, &offered, OfferPriority::Low)
        .unwrap();
    assert!(context.vertex_buffer(0).is_none());
    assert!(context.render_target().is_none());
    assert_eq!(
        context.set_vertex_buffer(0, Some(&vertex), 4, 0),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        context.set_render_target(Some(&target)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        context.set_shader_resource(ShaderStage::Pixel, 0, Some(&resource)),
        Err(Error::INVALID_CALL)
    );
    let mut deferred = device.create_deferred_context().unwrap();
    assert_eq!(
        deferred.set_vertex_buffer(0, Some(&vertex), 4, 0),
        Err(Error::INVALID_CALL)
    );

    assert_eq!(
        ready(registry.reclaim_resources(&device, &mut renderer, &offered)).unwrap(),
        [false, false]
    );
    assert!(context.vertex_buffer(0).is_none());
    assert!(context.render_target().is_none());
    context.set_vertex_buffer(0, Some(&vertex), 4, 0).unwrap();
    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&resource))
        .unwrap();
    assert!(context.vertex_buffer(0).is_some());
    assert!(context.shader_resource(ShaderStage::Pixel, 0).is_some());
}
