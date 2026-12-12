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
struct Backend {
    retirement: Option<BlitCompletion>,
    reenter: Option<super::super::SharedTextures>,
    discarded: Vec<u64>,
}

impl Renderer for Backend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        Ok(self.retirement.clone())
    }

    fn discard_offered_buffer(
        &mut self,
        buffer: &crate::graphics::modern::BufferMemory,
        _: Option<&crate::graphics::modern::BufferMemory>,
    ) -> std::result::Result<(), RenderError> {
        self.discarded.push(buffer.id());
        if let Some(registry) = self.reenter.take() {
            assert_eq!(registry.discard_offered_resources(self, 1), Ok(0));
        }
        Ok(())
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
    let mut renderer = Backend::default();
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

#[test]
fn readonly_nt_video_alias_cannot_offer_the_producers_planes() {
    use crate::{
        direct3d11::{SharedResourceAccess, SharedTextures, TextureData},
        graphics::VideoFormat,
    };

    let mut renderer = Backend::default();
    let producer = device(&renderer);
    let consumer = Device::new(producer.dxgi_device().adapter().clone(), &renderer);
    let registry = SharedTextures::default();
    let mut source = producer
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 1,
                format: PixelFormat::Video(VideoFormat::Nv12),
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[TextureData {
                bytes: &[17, 19, 23, 29, 47, 49],
                row_pitch: 2,
            }]),
        )
        .unwrap();
    registry.enable_nt_sharing(&mut source).unwrap();
    let handle = registry
        .create_resource_handle(&source, SharedResourceAccess::READ, None)
        .unwrap();
    let alias = registry
        .open_resource_handle(&consumer, handle.token())
        .unwrap();
    let mutex = alias.keyed_mutex().unwrap();
    mutex.try_acquire(0).unwrap();
    let unrelated = buffer(&consumer, BufferUsage::Default);
    let offered = [
        OfferResource::Buffer(unrelated.clone()),
        OfferResource::Texture2D(alias),
    ];

    assert_eq!(
        registry.offer_resources(&consumer, &mut renderer, &offered, OfferPriority::Low),
        Err(Error(0x8007_0005)),
    );
    assert!(!unrelated.1.memory.is_offered());
    assert!(
        source
            .storage
            .levels()
            .iter()
            .all(|plane| !plane.is_offered())
    );
    assert_eq!(registry.discard_offered_resources(&mut renderer, 1), Ok(0));
    mutex.release(&mut renderer, 0).unwrap();
    source.keyed_mutex().unwrap().try_acquire(0).unwrap();
    let [luma, chroma] = source.storage.levels() else {
        panic!("NV12 must have two planes");
    };
    let pitch = luma.pitch() as usize;
    assert_eq!(
        luma.try_read(|bytes| [bytes[0], bytes[1], bytes[pitch], bytes[pitch + 1]])
            .unwrap(),
        [17, 19, 23, 29]
    );
    assert!(chroma.try_read(|bytes| &bytes[..2] == [47, 49]).unwrap());
}

#[test]
fn pressure_waits_for_gpu_retirement_and_can_reenter_the_offer_registry() {
    let mut renderer = Backend::default();
    let device = device(&renderer);
    let registry = super::super::SharedTextures::default();
    let low = buffer(&device, BufferUsage::Default);
    let high = buffer(&device, BufferUsage::Default);
    let offered_low = [OfferResource::Buffer(low.clone())];
    let offered_high = [OfferResource::Buffer(high.clone())];
    let retirement = BlitCompletion::default();
    renderer.retirement = Some(retirement.clone());
    for (resources, priority) in [
        (&offered_high, OfferPriority::High),
        (&offered_low, OfferPriority::Low),
    ] {
        registry
            .offer_resources(&device, &mut renderer, resources, priority)
            .unwrap();
    }
    assert_eq!(registry.discard_offered_resources(&mut renderer, 16), Ok(0));
    assert!(renderer.discarded.is_empty());

    retirement.complete();
    assert_eq!(
        registry.discard_offered_resources(&mut renderer, 16),
        Ok(16)
    );
    assert_eq!(renderer.discarded, [low.1.memory.id()]);
    assert_eq!(
        ready(registry.reclaim_resources(&device, &mut renderer, &offered_high)).unwrap(),
        [false]
    );
    assert_eq!(&*high.1.snapshot().unwrap(), &[42; 16]);

    registry
        .offer_resources(&device, &mut renderer, &offered_high, OfferPriority::Low)
        .unwrap();
    renderer.reenter = Some(registry.clone());
    assert_eq!(
        registry.discard_offered_resources(&mut renderer, 16),
        Ok(16)
    );
    assert_eq!(renderer.discarded, [low.1.memory.id(), high.1.memory.id()]);
    assert_eq!(
        ready(registry.reclaim_resources(&device, &mut renderer, &offered_low)).unwrap(),
        [true]
    );
    assert_eq!(
        ready(registry.reclaim_resources(&device, &mut renderer, &offered_high)).unwrap(),
        [true]
    );
}

#[test]
fn ordinary_offers_prune_released_allocations_without_pressure() {
    let mut renderer = Backend::default();
    let device = device(&renderer);
    let registry = super::super::SharedTextures::default();
    for _ in 0..128 {
        let buffer = buffer(&device, BufferUsage::Default);
        registry
            .offer_resources(
                &device,
                &mut renderer,
                &[OfferResource::Buffer(buffer)],
                OfferPriority::Low,
            )
            .unwrap();
    }
    assert!(registry.offers.records.borrow().len() <= 3);
}

#[test]
fn host_pressure_ignores_an_equal_luid_from_another_virtual_session() {
    let mut renderer = Backend::default();
    let target = device(&renderer);
    let foreign = device(&renderer);
    let target_buffer = buffer(&target, BufferUsage::Default);
    let foreign_buffer = buffer(&foreign, BufferUsage::Default);
    let registry = super::super::SharedTextures::default();
    registry
        .offer_resources(
            &foreign,
            &mut renderer,
            &[OfferResource::Buffer(foreign_buffer.clone())],
            OfferPriority::Low,
        )
        .unwrap();
    registry
        .offer_resources(
            &target,
            &mut renderer,
            &[OfferResource::Buffer(target_buffer.clone())],
            OfferPriority::High,
        )
        .unwrap();
    assert_eq!(
        registry
            .offers
            .discard(&mut renderer, 32, Some(target.dxgi_device().adapter())),
        Ok(16)
    );
    assert_eq!(renderer.discarded, [target_buffer.1.memory.id()]);
    assert_eq!(
        ready(registry.reclaim_resources(
            &foreign,
            &mut renderer,
            &[OfferResource::Buffer(foreign_buffer)]
        ))
        .unwrap(),
        [false]
    );
}

#[test]
fn budget_charges_shared_mips_once_until_the_last_view_is_released() {
    let renderer = Backend::default();
    let device = device(&renderer);
    let adapter = device.dxgi_device().adapter();
    let usage = || {
        adapter
            .query_video_memory_info(0, 0, 0)
            .unwrap()
            .current_usage
    };
    let vertex = buffer(&device, BufferUsage::Default);
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                height: 2,
                mip_levels: 2,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    assert_eq!(usage(), 16 + 32 + 8);
    let view = device.create_shader_resource_view(&texture, 0, 2).unwrap();
    drop(texture);
    assert_eq!(usage(), 56);
    drop(vertex);
    assert_eq!(usage(), 40);
    drop(view);
    assert_eq!(usage(), 0);
}

#[test]
fn decommit_retires_the_charge_and_never_reactivates_the_identity() {
    let mut renderer = Backend::default();
    let device = device(&renderer);
    let registry = super::super::SharedTextures::default();
    let buffers = std::array::from_fn::<_, 3, _>(|_| buffer(&device, BufferUsage::Default));
    let resources = buffers.clone().map(OfferResource::Buffer);
    let offer = |renderer: &mut Backend, index, flags| {
        registry.offer_resources1(
            &device,
            renderer,
            &resources[index..=index],
            OfferPriority::Low,
            flags,
        )
    };
    assert_eq!(offer(&mut renderer, 0, 2), Err(Error::INVALID_ARGUMENT));
    offer(&mut renderer, 0, 0).unwrap();
    offer(&mut renderer, 1, 1).unwrap();
    offer(&mut renderer, 2, 1).unwrap();
    assert_eq!(
        registry.discard_offered_resources(&mut renderer, 17),
        Ok(32)
    );
    assert_eq!(
        device
            .dxgi_device()
            .adapter()
            .query_video_memory_info(0, 0, 0)
            .unwrap()
            .current_usage,
        32
    );
    assert_eq!(
        ready(registry.reclaim_resources1(&device, &mut renderer, &resources)).unwrap(),
        [
            ReclaimResult::Discarded,
            ReclaimResult::NotCommitted,
            ReclaimResult::Ok
        ]
    );
    assert_eq!(offer(&mut renderer, 1, 1), Err(Error::INVALID_ARGUMENT));
    assert_eq!(
        ready(registry.reclaim_resources1(&device, &mut renderer, &resources[1..=1])),
        Err(Error::INVALID_ARGUMENT)
    );
    let context = device.immediate_context();
    assert_eq!(
        context.set_vertex_buffer(0, Some(&buffers[1]), 4, 0),
        Err(Error::INVALID_CALL)
    );
    context
        .set_vertex_buffer(0, Some(&buffers[0]), 4, 0)
        .unwrap();
}
