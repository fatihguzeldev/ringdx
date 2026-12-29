use super::*;
use crate::{
    direct3d11::{OfferPriority, OfferResource, SharedTextures},
    dxgi,
    graphics::{Clear, DeviceLoss, Draw, RenderError},
};

#[derive(Default)]
struct Backend {
    loss: DeviceLoss,
    clears: Vec<u64>,
    generated: Vec<(u64, u64)>,
    submissions: u32,
    tiles: u32,
    marker: Option<BlitCompletion>,
}

impl Renderer for Backend {
    async fn prepare_images(
        &mut self,
        _: &[crate::graphics::Image],
    ) -> std::result::Result<(), RenderError> {
        Ok(())
    }
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }
    fn tiled_resources_tier(&self) -> u32 {
        self.tiles
    }
    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        Ok(self.marker.clone())
    }
    fn supports_modern_draw(&self) -> bool {
        true
    }
    fn draw_modern(
        &mut self,
        _: &crate::graphics::modern::Draw<'_>,
    ) -> std::result::Result<(), RenderError> {
        Ok(())
    }
    fn supports_depth_shader_views(&self) -> bool {
        true
    }
    fn modern_texture_support(
        &self,
        format: PixelFormat,
    ) -> crate::graphics::modern::TextureSupport {
        let rgba = format == PixelFormat::Abgr8888;
        let depth = format == PixelFormat::Z24S8;
        crate::graphics::modern::TextureSupport {
            depth_stencil: depth,
            mip: rgba,
            texture_1d: rgba,
            texture_2d: rgba || depth,
            texture_3d: rgba,
            render_target: rgba,
            shader_load: rgba || depth,
            multisample_load: rgba,
            sample_count_four: rgba,
            ..Default::default()
        }
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn generate_mip(
        &mut self,
        source: &crate::graphics::Image,
        adjacent: Option<(&crate::graphics::Image, f32)>,
        dest: &crate::graphics::Image,
    ) -> std::result::Result<(), RenderError> {
        assert!(adjacent.is_none());
        self.generated.push((source.id(), dest.id()));
        Ok(())
    }

    fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.clears.push(clear.target.id());
        Ok(())
    }
    fn submit_pending(&mut self) -> std::result::Result<(), RenderError> {
        self.submissions += 1;
        Ok(())
    }
}

fn explicit(renderer: &Backend) -> d3d12::Device {
    let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(12)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    d3d12::Devices::default()
        .create(1, adapter, renderer)
        .unwrap()
}

#[test]
fn ordered_selection_stops_at_the_first_level_before_qualification() {
    let level = Some(0xc100);
    assert_eq!(select_level(level, None), Ok(0xc100));
    assert_eq!(select_level(level, Some(&[0xc100, 0xb000])), Ok(0xc100));
    assert_eq!(select_level(level, Some(&[0xb000, 0xc100])), Ok(0xb000));
    assert_eq!(
        select_level(Some(0xc000), Some(&[0xc100, 0xb000])),
        Ok(0xb000)
    );
    assert_eq!(
        select_level(Some(0xc000), Some(&[0xc100])),
        Err(Error::UNSUPPORTED)
    );
    assert_eq!(
        select_level(level, Some(&[0xb000, 1])),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(select_level(None, Some(&[0xb000])), Err(Error::UNSUPPORTED));
}

#[test]
fn queues_retain_identity_and_are_checked_before_binding() {
    let renderer = Backend::default();
    let native = explicit(&renderer);
    let first = native
        .create_command_queue(QueueType::Direct, 0, 1)
        .unwrap();
    let second = native
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let private = Device::bind_on12(&native, &renderer, &[], 0).unwrap();
    assert!(!private.direct_queues().unwrap()[0].same_object(&first));
    assert!(private.d3d12_device().unwrap().same_object(&native));
    assert!(private.feature_level().is_none());
    let multi = Device::bind_on12(&native, &renderer, &[first.clone(), second.clone()], 1).unwrap();
    assert!(multi.direct_queues().unwrap()[1].same_object(&second));
    let foreign = explicit(&renderer)
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    for bad in [
        first.clone(),
        foreign,
        native
            .create_command_queue(QueueType::Compute, 0, 0)
            .unwrap(),
        native.create_command_queue(QueueType::Copy, 0, 0).unwrap(),
    ] {
        assert!(matches!(
            Device::bind_on12(&native, &renderer, &[first.clone(), bad], 1),
            Err(Error::INVALID_ARGUMENT)
        ));
    }
    assert!(matches!(
        Device::bind_on12(&native, &renderer, &[], 2),
        Err(Error::INVALID_ARGUMENT)
    ));
}

use crate::graphics::PixelFormat;
use ResourceState as S;

fn set_resident(charge: &Rc<crate::graphics::AllocationCharge>, resident: bool) {
    let mut batch = crate::graphics::ResidencyBatch::default();
    batch.add(charge).unwrap();
    batch.apply(resident).unwrap();
}

fn check_texture_eviction(
    wrapper: &Device,
    backend: &mut Backend,
    texture: &d3d12::Texture,
    charge: &Rc<crate::graphics::AllocationCharge>,
) {
    let wrapped = wrapper
        .create_wrapped_texture(
            texture,
            ResourceFlags::default(),
            S::RENDER_TARGET,
            S::COMMON,
        )
        .unwrap();
    let view = wrapper.create_render_target_view(&wrapped).unwrap();
    let context = wrapper.immediate_context();
    let clear = |backend: &mut Backend| context.clear_render_target_view(backend, &view, [1.; 4]);
    set_resident(charge, false);
    assert_eq!(clear(backend), Err(Error::INVALID_CALL));
    let queue = &wrapper.direct_queues().unwrap()[0];
    assert!(wrapper.unwrap_underlying_resource(&wrapped, queue).is_err());
    assert!(backend.clears.is_empty());
    let resources = [TextureResource::Texture2D(wrapped)];
    wrapper.release_wrapped_resources(Some(&resources)).unwrap();
    assert_eq!(texture.state(), S::RENDER_TARGET);
    context.flush(backend).unwrap();
    assert_eq!(texture.state(), S::COMMON);
    assert!(wrapper.acquire_wrapped_resources(&resources).is_err());
    set_resident(charge, true);
    wrapper.acquire_wrapped_resources(&resources).unwrap();
    clear(backend).unwrap();
    assert_eq!(backend.clears, [texture.interop_image().id()]);
}

#[test]
fn eviction_of_an_acquired_resource_blocks_access_until_resident() {
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let target = native
        .create_render_target(8, 8, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    target
        .visit_charges(|charge| {
            check_texture_eviction(&wrapper, &mut backend, &target, charge);
            Ok(())
        })
        .unwrap();
}

#[test]
fn reserved_wrappers_still_require_tiled_resource_support() {
    let backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let buffer = native
        .create_reserved_buffer(65536, S::COMMON, false)
        .unwrap();
    assert!(matches!(
        wrapper.create_wrapped_buffer(
            &buffer,
            ResourceFlags {
                misc: 0x10,
                ..Default::default()
            },
            S::INDIRECT_ARGUMENT,
            S::COMMON
        ),
        Err(Error::UNSUPPORTED)
    ));
    let texture = native
        .create_reserved_texture_2d([128, 128], PixelFormat::Abgr8888, 1, S::COMMON)
        .unwrap();
    assert!(matches!(
        wrapper.create_wrapped_texture(
            &texture,
            ResourceFlags::default(),
            S::RENDER_TARGET,
            S::COMMON
        ),
        Err(Error::UNSUPPORTED)
    ));
    assert_eq!(buffer.state(), S::COMMON);
    assert_eq!(texture.state(), S::COMMON);
}

#[test]
fn placed_texture_aliases_have_distinct_leases_and_acquire_atomically() {
    use d3d12::texture::{TextureHeap, layout::Layout};
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let heap = TextureHeap::new(&native, 65536, 65536, 0x84).unwrap();
    let place = || {
        heap.place(
            &native,
            0,
            Layout {
                dimension: 3,
                width: 8,
                height: 8,
                layers: 1,
                mips: 1,
                format: 28,
            },
            crate::graphics::modern::Sampling::SINGLE,
            1,
            S::COMMON,
        )
        .unwrap()
    };
    let a = place();
    let b = place();
    let wrap = |resource| {
        wrapper
            .create_wrapped_texture(
                resource,
                ResourceFlags::default(),
                S::RENDER_TARGET,
                S::COMMON,
            )
            .map(TextureResource::Texture2D)
    };
    check_texture_eviction(&wrapper, &mut backend, &a, heap.residency());
    let first = wrap(&a).unwrap();
    assert!(matches!(wrap(&b), Err(Error::INVALID_ARGUMENT)));
    let release = || wrapper.release_wrapped_resources(None).unwrap();
    release();
    wrapper.immediate_context().flush(&mut backend).unwrap();
    let second = wrap(&b).unwrap();
    release();
    wrapper.immediate_context().flush(&mut backend).unwrap();
    let both = [first, second];
    assert_eq!(
        wrapper.acquire_wrapped_resources(&both),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!((a.state(), b.state()), (S::COMMON, S::COMMON));
    wrapper.acquire_wrapped_resources(&both[1..]).unwrap();
    assert_eq!((a.state(), b.state()), (S::COMMON, S::RENDER_TARGET));
}

#[test]
fn aliases_have_one_guard_and_release_only_publishes_at_flush() {
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let target = native
        .create_render_target(8, 8, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let wrap = || {
        wrapper.create_wrapped_texture(
            &target,
            ResourceFlags::default(),
            S::RENDER_TARGET,
            S::COPY_SOURCE,
        )
    };
    let first = wrap().unwrap();
    let second = wrap().unwrap();
    assert_eq!(
        SharedTextures::default().offer_resources1(
            &wrapper,
            &mut backend,
            &[OfferResource::Texture2D(first.clone())],
            OfferPriority::Low,
            1,
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(!first.same_object(&second));
    assert_eq!(first.image().id(), target.interop_image().id());
    let rtv = wrapper.create_render_target_view(&first).unwrap();
    let aliases = [
        TextureResource::Texture2D(first),
        TextureResource::Texture2D(second),
    ];
    let context = wrapper.immediate_context();
    let clear = |backend: &mut Backend| context.clear_render_target_view(backend, &rtv, [1.; 4]);
    wrapper.acquire_wrapped_resources(&aliases[0..1]).unwrap();
    assert_eq!(
        wrapper.release_wrapped_resources(Some(&aliases)),
        Err(Error::INVALID_ARGUMENT)
    );
    clear(&mut backend).unwrap();
    assert_eq!(&backend.clears, &[target.interop_image().id()]);
    wrapper.release_wrapped_resources(None).unwrap();
    assert_eq!(target.state(), S::RENDER_TARGET);
    assert_eq!(clear(&mut backend), Err(Error::INVALID_CALL));
    assert_eq!(backend.submissions, 0);
    context.flush(&mut backend).unwrap();
    assert_eq!(target.state(), S::COPY_SOURCE);
    wrapper.acquire_wrapped_resources(&aliases[1..]).unwrap();
    assert_eq!(target.state(), S::RENDER_TARGET);
    clear(&mut backend).unwrap();
    drop(aliases);
    assert_eq!(target.state(), S::RENDER_TARGET);
    drop(rtv);
    assert_eq!(target.state(), S::COPY_SOURCE);
}

#[test]
fn checkout_and_return_keep_identity_and_admit_dependencies_atomically() {
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let queue = &wrapper.direct_queues().unwrap()[0];
    let texture = wrapper
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                height: 4,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let rtv = wrapper.create_render_target_view(&texture).unwrap();
    let context = wrapper.immediate_context();
    let clear = |backend: &mut Backend| context.clear_render_target_view(backend, &rtv, [1.; 4]);
    let unwrap = || wrapper.unwrap_underlying_resource(&texture, queue);
    let first = unwrap().unwrap();
    assert_eq!(backend.submissions, 0);
    assert!(unwrap().is_err());
    assert_eq!(clear(&mut backend), Err(Error::INVALID_CALL));
    let fence = native.create_fence(0, 0).unwrap();
    let other = native.create_fence(0, 0).unwrap();
    let foreign = explicit(&backend).create_fence(0, 0).unwrap();
    let ret = |waits: &[(&d3d12::Fence, u64)]| wrapper.return_underlying_resource(&texture, waits);
    assert!(ret(&[(&fence, 5), (&foreign, 1)]).is_err());
    assert!(!queue.has_pending_work());
    assert_eq!(clear(&mut backend), Err(Error::INVALID_CALL));
    ret(&[(&fence, 5), (&other, 7)]).unwrap();
    assert_eq!(backend.submissions, 0);
    assert!(ret(&[]).is_err());
    assert_eq!(clear(&mut backend), Err(Error::WAS_STILL_DRAWING));
    fence.signal(5).unwrap();
    assert_eq!(clear(&mut backend), Err(Error::WAS_STILL_DRAWING));
    other.signal(7).unwrap();
    clear(&mut backend).unwrap();
    assert_eq!(&backend.clears, &[first.interop_image().id()]);
    assert!(first.same_object(&unwrap().unwrap()));
    ret(&[(&other, 8)]).unwrap();
    backend.loss.report();
    assert_eq!(clear(&mut backend), Err(Error::DEVICE_REMOVED));
    assert!(matches!(wrapper.d3d12_device(), Err(Error::DEVICE_REMOVED)));
}

#[test]
fn default_buffers_share_the_exact_allocation_and_reject_incompatible_flags() {
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let original = native
        .create_buffer(d3d12::HeapType::Default, 16, S::COMMON)
        .unwrap();
    let flags = ResourceFlags {
        misc: 0x10,
        ..Default::default()
    };
    let wrap =
        |flags| wrapper.create_wrapped_buffer(&original, flags, S::INDIRECT_ARGUMENT, S::COMMON);
    assert!(wrap(ResourceFlags { stride: 4, ..flags }).is_err());
    assert!(
        wrap(ResourceFlags {
            cpu_access: 1,
            ..flags
        })
        .is_err()
    );
    assert_eq!(original.state(), S::COMMON);
    let indirect = wrap(flags).unwrap();
    assert_eq!(
        SharedTextures::default().offer_resources1(
            &wrapper,
            &mut backend,
            &[OfferResource::Buffer(indirect.clone())],
            OfferPriority::Low,
            1,
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        original.interop_memory().unwrap().id(),
        indirect.1.memory.id()
    );
    let charge = original.committed_charge().unwrap();
    set_resident(charge, false);
    assert_eq!(
        indirect.check_indirect(&wrapper, 4, 12),
        Err(Error::INVALID_CALL)
    );
    set_resident(charge, true);
    indirect.check_indirect(&wrapper, 4, 12).unwrap();
    wrapper.release_wrapped_resources(None).unwrap();
    assert_eq!(
        indirect.check_indirect(&wrapper, 4, 12),
        Err(Error::INVALID_CALL)
    );
    wrapper.immediate_context().flush(&mut backend).unwrap();
    assert_eq!(original.state(), S::COMMON);
}

#[test]
fn wrapping_cannot_upgrade_a_committed_buffers_permissions() {
    let backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let buffer = native
        .create_buffer_with_flags(d3d12::HeapType::Default, 16, S::COMMON, 0)
        .unwrap();
    for (bind, input) in [
        (BufferBind::RENDER_TARGET, S::COMMON),
        (BufferBind::UNORDERED_ACCESS, S::COMMON),
        (BufferBind::VERTEX, S::UNORDERED_ACCESS),
    ] {
        let flags = ResourceFlags {
            bind: bind.0,
            ..Default::default()
        };
        assert!(matches!(
            wrapper.create_wrapped_buffer(&buffer, flags, input, S::COMMON),
            Err(Error::INVALID_ARGUMENT)
        ));
    }
    assert_eq!(buffer.state(), S::COMMON);
}

#[test]
fn output_bindings_follow_the_native_resource_even_when_input_is_common() {
    let backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let buffer = native
        .create_buffer_with_flags(d3d12::HeapType::Default, 16, S::COMMON, 5)
        .unwrap();
    let view = wrapper
        .create_wrapped_buffer(&buffer, Default::default(), S::RENDER_TARGET, S::COMMON)
        .unwrap();
    assert_eq!(
        view.desc().bind,
        BufferBind::SHADER_RESOURCE | BufferBind::RENDER_TARGET | BufferBind::UNORDERED_ACCESS
    );
    assert_eq!(buffer.state(), S::RENDER_TARGET);
    assert_eq!(view.1.memory.id(), buffer.interop_memory().unwrap().id());

    let sampled = native
        .create_texture_2d([1, 1], PixelFormat::Abgr8888, 1, 0, S::COMMON)
        .unwrap();
    let override_rt = ResourceFlags {
        bind: TextureBind::RENDER_TARGET.0,
        ..Default::default()
    };
    assert!(matches!(
        wrapper.create_wrapped_texture(&sampled, override_rt, S::COMMON, S::COMMON),
        Err(Error::INVALID_ARGUMENT)
    ));
    let wrapped = wrapper
        .create_wrapped_texture(&sampled, Default::default(), S::COMMON, S::COMMON)
        .unwrap();
    assert_eq!(wrapped.desc().bind, TextureBind::SHADER_RESOURCE);
    let color = native
        .create_texture_2d([1, 1], PixelFormat::Abgr8888, 1, 1, S::COMMON)
        .unwrap();
    let explicit = wrapper
        .create_wrapped_texture(&color, override_rt, S::COMMON, S::COMMON)
        .unwrap();
    assert_eq!(explicit.desc().bind, TextureBind::RENDER_TARGET);
}

#[test]
fn handback_cannot_overtake_a_blocked_list_on_a_different_checkout_lane() {
    let mut renderer = Backend::default();
    let native = explicit(&renderer);
    let wrapper = Device::bind_on12(&native, &renderer, &[], 0).unwrap();
    let producer = native
        .create_command_queue(QueueType::Direct, 0, 1)
        .unwrap();
    let texture = native
        .create_render_target(2, 2, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let view = wrapper
        .create_wrapped_texture(&texture, Default::default(), S::RENDER_TARGET, S::COMMON)
        .unwrap();
    let target = wrapper
        .unwrap_underlying_resource(&view, &producer)
        .unwrap();
    let allocator = native.create_command_allocator(QueueType::Direct).unwrap();
    let mut list = native.create_command_list(0, &allocator).unwrap();
    list.transition_texture(
        &target,
        S::COMMON,
        S::RENDER_TARGET,
        d3d12::Transition::Full,
    );
    list.clear_render_target(&target, [0.; 4]);
    list.transition_texture(
        &target,
        S::RENDER_TARGET,
        S::COMMON,
        d3d12::Transition::Full,
    );
    list.close().unwrap();
    let gate = native.create_fence(0, 0).unwrap();
    producer.wait(&gate, 1).unwrap();
    producer.execute_command_lists(&[&list]).unwrap();
    native.submit(&mut renderer).unwrap();
    assert_eq!(
        wrapper.return_underlying_resource(&view, &[]),
        Err(Error::WAS_STILL_DRAWING)
    );
    assert!(renderer.clears.is_empty());
    gate.signal(1).unwrap();
    native.submit(&mut renderer).unwrap();
    wrapper.return_underlying_resource(&view, &[]).unwrap();
    assert_eq!(&renderer.clears, &[target.interop_image().id()]);
}

#[test]
fn both_interfaces_observe_the_same_lane_and_checkpoint_without_stalling_other_lanes() {
    use crate::graphics::fence::{FenceBroker, GENERIC_ALL};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut gpu = Backend::default();
    let native = explicit(&gpu);
    let wrapper = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    let lane = &wrapper.direct_queues().unwrap()[0];
    let independent = native
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let ctx = wrapper.immediate_context();
    let gate = native.create_fence(0, 1).unwrap();
    let broker = FenceBroker::default();
    let handle = gate.create_shared_handle(&broker, GENERIC_ALL).unwrap();
    let gate11 = wrapper.open_shared_fence(&broker, handle.token()).unwrap();
    let done11 = wrapper.create_fence(0, 0).unwrap();
    let done12 = native.create_fence(0, 0).unwrap();
    let fired = Arc::new(AtomicUsize::default());
    let event = fired.clone();
    assert_eq!(
        ctx.enqueue_event(&mut gpu, Arc::new(|| panic!("missing Flush1 marker")), true),
        Err(Error::UNSUPPORTED)
    );
    lane.wait(&gate, 3).unwrap();
    ctx.signal(&mut gpu, &done11, 17).unwrap();
    ctx.enqueue_event(
        &mut gpu,
        Arc::new(move || {
            event.fetch_add(1, Ordering::Relaxed);
        }),
        false,
    )
    .unwrap();
    independent.signal(&done12, 11).unwrap();
    native.submit(&mut gpu).unwrap();
    assert_eq!(done12.completed_value(), 11);
    assert_eq!(done11.completed_value(), 0);
    assert_eq!(fired.load(Ordering::Relaxed), 0);
    gate.signal(3).unwrap();
    native.submit(&mut gpu).unwrap();
    assert_eq!(done11.completed_value(), 17);
    assert_eq!(fired.load(Ordering::Relaxed), 1);
    ctx.wait(&gate11, 5).unwrap();
    lane.signal(&done12, 23).unwrap();
    native.submit(&mut gpu).unwrap();
    assert_eq!(done12.completed_value(), 11);
    assert_eq!(ctx.flush(&mut gpu), Err(Error::WAS_STILL_DRAWING));
    gate.signal(5).unwrap();
    gate.signal(0).unwrap();
    ctx.flush(&mut gpu).unwrap();
    assert_eq!(done12.completed_value(), 23);
}

#[test]
fn losing_a_waiting_lane_cancels_its_observers_and_events() {
    let mut gpu = Backend::default();
    let native = explicit(&gpu);
    let wrapper = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    let ctx = wrapper.immediate_context();
    let gate = wrapper.create_fence(0, 0).unwrap();
    ctx.wait(&gate, 1).unwrap();
    ctx.enqueue_event(
        &mut gpu,
        std::sync::Arc::new(|| panic!("retired event")),
        false,
    )
    .unwrap();
    gpu.loss.report();
    assert_eq!(ctx.1.queue.ready(), Err(Error::DEVICE_REMOVED));
    assert_eq!(native.submit(&mut gpu), Err(d3d12::Error::DEVICE_REMOVED));
}

#[test]
fn consecutive_context_waits_advance_at_their_heads_without_an_external_submit() {
    use crate::graphics::fence::{FenceBroker, GENERIC_ALL};
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    let mut gpu = Backend::default();
    let native = explicit(&gpu);
    let wrapper = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    let ctx = wrapper.immediate_context();
    let broker = FenceBroker::default();
    let shared = |initial| {
        let fence = native.create_fence(initial, 1).unwrap();
        let handle = fence.create_shared_handle(&broker, GENERIC_ALL).unwrap();
        let view = wrapper.open_shared_fence(&broker, handle.token()).unwrap();
        (fence, view)
    };
    for rewind_second in [false, true] {
        let (a, first) = shared(0);
        let (b, second) = shared(7);
        ctx.wait(&first, 3).unwrap();
        ctx.wait(&second, 7).unwrap();
        let mut waiter = pin!(ctx.wait_ready());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(waiter.as_mut().poll(&mut cx).is_pending());
        if rewind_second {
            b.signal(0).unwrap();
        }
        a.signal(3).unwrap();
        a.signal(0).unwrap();
        if rewind_second {
            // B was satisfied at enqueue but no longer is at the head.
            assert!(waiter.as_mut().poll(&mut cx).is_pending());
            b.signal(7).unwrap();
        }
        assert_eq!(waiter.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
        ctx.flush(&mut gpu).unwrap();
    }
}

#[test]
fn array_wrappers_transfer_all_planes_and_target_the_selected_native_image() {
    use d3d12::texture::layout::Layout;
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let queue = &wrapper.direct_queues().unwrap()[0];
    let context = wrapper.immediate_context();
    for (samples, mips) in [(1, 3), (4, 1)] {
        let texture = native
            .create_texture_layout(
                Layout {
                    dimension: 3,
                    width: 16,
                    height: 16,
                    layers: 2,
                    mips,
                    format: 28,
                },
                samples,
                1,
                S::COMMON,
            )
            .unwrap();
        let plane = |i| texture.subresource(i).unwrap();
        let check = |state| {
            for i in 0..texture.subresource_count() {
                assert_eq!(plane(i).state(), state);
            }
        };
        let last = plane(2 * mips - 1);
        let wrap = |t| {
            wrapper.create_wrapped_texture(t, Default::default(), S::RENDER_TARGET, S::COPY_SOURCE)
        };
        // A lease on only the last plane must also block whole-resource acquisition.
        let held = wrap(&last).unwrap();
        assert!(matches!(wrap(&texture), Err(Error::INVALID_CALL)));
        assert_eq!(plane(0).state(), S::COMMON);
        drop(held);
        let view = wrap(&texture).unwrap();
        assert_eq!(
            (
                view.array_size(),
                view.desc().mip_levels,
                view.sample_count()
            ),
            (2, mips, samples)
        );
        check(S::RENDER_TARGET);
        let rtv = wrapper
            .create_render_target_view_at_layer(&view, mips - 1, 1)
            .unwrap();
        context
            .clear_render_target_view(&mut backend, &rtv, [1.; 4])
            .unwrap();
        assert_eq!(backend.clears.pop(), Some(last.interop_image().id()));
        let returned = wrapper.unwrap_underlying_resource(&view, queue).unwrap();
        assert!(returned.same_object(&texture));
        check(S::COMMON);
        assert_eq!(
            context.clear_render_target_view(&mut backend, &rtv, [1.; 4]),
            Err(Error::INVALID_CALL)
        );
        wrapper.return_underlying_resource(&view, &[]).unwrap();
        wrapper.release_wrapped_resources(None).unwrap();
        check(S::COMMON);
        context.flush(&mut backend).unwrap();
        check(S::COPY_SOURCE);
        let single = wrap(&last).unwrap();
        wrapper.release_wrapped_resources(None).unwrap();
        context.flush(&mut backend).unwrap();
        let mut batch = [
            TextureResource::Texture2D(view.clone()),
            TextureResource::Texture2D(single),
        ];
        for _ in 0..2 {
            assert_eq!(
                wrapper.acquire_wrapped_resources(&batch),
                Err(Error::INVALID_ARGUMENT)
            );
            check(S::COPY_SOURCE);
            batch.reverse();
        }
        wrapper
            .acquire_wrapped_resources(&[TextureResource::Texture2D(view.clone())])
            .unwrap();
        check(S::RENDER_TARGET);
    }
}

#[test]
fn reserved_wrappers_pin_heap_mappings_through_gpu_retirement() {
    use crate::graphics::tiled::{
        TILE_BYTES as PAGE, TileCoordinate, TileRange, TileRangeKind, TileRegion,
    };
    use d3d12::{HeapType, Reserved, TextureHeap, TileHeap};
    let mut backend = Backend {
        tiles: 2,
        ..Default::default()
    };
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let queue = &wrapper.direct_queues().unwrap()[0];
    let context = wrapper.immediate_context();
    let texture = native
        .create_reserved_texture_2d([128, 128], PixelFormat::Abgr8888, 1, S::COMMON)
        .unwrap();
    let buffer = native
        .create_reserved_buffer(PAGE, S::COMMON, false)
        .unwrap();
    let image_heap = TextureHeap::new(&native, PAGE.into(), PAGE.into(), 0x84).unwrap();
    let buffer_heap = native.create_buffer_heap(HeapType::Default, PAGE).unwrap();
    let set = |resource, heap: Option<TileHeap<'_>>| {
        let kind = if heap.is_some() {
            TileRangeKind::Sequential { first_tile: 0 }
        } else {
            TileRangeKind::Null
        };
        queue.update_tile_mappings(
            resource,
            &[(
                TileCoordinate::default(),
                TileRegion {
                    tiles: 1,
                    box_size: None,
                },
            )],
            heap,
            vec![TileRange { count: 1, kind }],
        )
    };
    let image = Reserved::Texture(&texture);
    let page = Reserved::Buffer(&buffer);
    set(image, Some(TileHeap::Textures(&image_heap))).unwrap();
    set(page, Some(TileHeap::Buffers(&buffer_heap))).unwrap();
    native.submit(&mut backend).unwrap();
    let b = wrapper
        .create_wrapped_buffer(
            &buffer,
            ResourceFlags {
                misc: TILED,
                ..Default::default()
            },
            S::COPY_SOURCE,
            S::COMMON,
        )
        .unwrap();
    let t = wrapper
        .create_wrapped_texture(&texture, Default::default(), S::RENDER_TARGET, S::COMMON)
        .unwrap();
    assert!(set(page, None).is_err());
    assert!(set(image, None).is_err());
    let rtv = wrapper.create_render_target_view(&t).unwrap();
    set_resident(image_heap.residency(), false);
    assert_eq!(
        context.clear_render_target_view(&mut backend, &rtv, [1.; 4]),
        Err(Error::INVALID_CALL)
    );
    set_resident(image_heap.residency(), true);
    context
        .clear_render_target_view(&mut backend, &rtv, [1.; 4])
        .unwrap();
    assert_eq!(backend.clears, [texture.interop_image().id()]);
    assert!(!b.1.is_mapped());
    assert!(
        wrapper
            .unwrap_underlying_resource(&t, queue)
            .unwrap()
            .same_object(&texture)
    );
    assert_eq!(
        context.clear_render_target_view(&mut backend, &rtv, [1.; 4]),
        Err(Error::INVALID_CALL)
    );
    wrapper.return_underlying_resource(&t, &[]).unwrap();
    wrapper.release_wrapped_resources(None).unwrap();
    assert!(set(image, None).is_err());
    let marker = BlitCompletion::default();
    backend.marker = Some(marker.clone());
    context.flush(&mut backend).unwrap();
    set(image, None).unwrap();
    set(page, None).unwrap();
    native.submit(&mut backend).unwrap();
    // The original pages are no longer mapped. The outstanding D3D11
    // submission must still prevent repurposing either heap.
    let place_buffer = || native.create_placed_buffer(&buffer_heap, 0, 4, S::COMMON);
    let place_texture =
        || image_heap.place_2d(&native, 0, [4, 4], PixelFormat::Abgr8888, 1, S::COMMON);
    assert!(place_buffer().is_err() && place_texture().is_err());
    marker.complete();
    native.retire_completed();
    assert!(place_buffer().is_ok() && place_texture().is_ok());
}

#[test]
fn ordinary_array_checkouts_keep_every_existing_image_and_native_permission() {
    let backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let queue = &wrapper.direct_queues().unwrap()[0];
    for (samples, mip_levels) in [(1, 3), (4, 1)] {
        let desc = Texture2DDesc {
            width: 16,
            height: 16,
            mip_levels,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let texture = if samples == 1 {
            wrapper.create_texture_2d_array(desc, 2, None).unwrap()
        } else {
            wrapper
                .create_multisampled_texture_2d_array(desc, samples, 2)
                .unwrap()
        };
        let TextureStorage::Owned(allocation) = &texture.storage else {
            unreachable!()
        };
        let first = wrapper.unwrap_underlying_resource(&texture, queue).unwrap();
        assert_eq!(first.subresource_count(), mip_levels * 2);
        assert_eq!(first.sample_count(), samples);
        assert_eq!(first.flags(), 1 | 8);
        for layer in 0..2 {
            for mip in 0..mip_levels {
                let image = first.subresource(layer * mip_levels + mip).unwrap();
                assert_eq!(
                    image.interop_image().id(),
                    allocation.subresource(mip, layer).unwrap().id()
                );
            }
        }
        wrapper.return_underlying_resource(&texture, &[]).unwrap();
        assert!(
            wrapper
                .unwrap_underlying_resource(&texture, queue)
                .unwrap()
                .same_object(&first)
        );
        wrapper.return_underlying_resource(&texture, &[]).unwrap();
    }
}

#[test]
fn linear_arrays_and_volume_mips_keep_their_dimensions_and_checkout_guards() {
    use d3d12::texture::layout::Layout;
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let queue = &wrapper.direct_queues().unwrap()[0];
    let context = wrapper.immediate_context();
    let create = |dimension, height| {
        native
            .create_texture_layout(
                Layout {
                    dimension,
                    width: 8,
                    height,
                    layers: 4,
                    mips: 2,
                    format: 28,
                },
                1,
                1,
                S::COMMON,
            )
            .unwrap()
    };
    let linear = create(2, 1);
    let array = wrapper
        .create_wrapped_texture(
            &linear,
            Default::default(),
            S::RENDER_TARGET,
            S::COPY_SOURCE,
        )
        .unwrap();
    assert!(array.is_one_dimensional());
    let rtv = wrapper
        .create_render_target_view_at_layer(&array, 1, 3)
        .unwrap();
    context
        .clear_render_target_view(&mut backend, &rtv, [1.; 4])
        .unwrap();
    assert_eq!(
        backend.clears.pop(),
        Some(linear.subresource(7).unwrap().interop_image().id())
    );
    let native_volume = create(4, 8);
    let volume = wrapper
        .create_wrapped_volume(
            &native_volume,
            Default::default(),
            S::RENDER_TARGET,
            S::COPY_SOURCE,
        )
        .unwrap();
    let rtv = wrapper
        .create_volume_render_target_view(&volume, 1, 1, 1)
        .unwrap();
    context
        .clear_render_target_view(&mut backend, &rtv, [1.; 4])
        .unwrap();
    let slice = native_volume.slice(1, 1).unwrap();
    assert_eq!(backend.clears.pop(), Some(slice.interop_image().id()));
    let returned = wrapper.unwrap_underlying_volume(&volume, queue).unwrap();
    assert!(returned.same_object(&native_volume));
    assert_eq!(slice.state(), S::COMMON);
    assert_eq!(
        context.clear_render_target_view(&mut backend, &rtv, [1.; 4]),
        Err(Error::INVALID_CALL)
    );
    wrapper.return_underlying_volume(&volume, &[]).unwrap();
    wrapper
        .release_wrapped_resources(Some(&[
            TextureResource::Texture3D(volume),
            TextureResource::Texture1D(array),
        ]))
        .unwrap();
    context.flush(&mut backend).unwrap();
    assert_eq!(slice.state(), S::COPY_SOURCE);
    assert_eq!(linear.subresource(7).unwrap().state(), S::COPY_SOURCE);
}

#[test]
fn wrapped_typeless_depth_keeps_both_shader_aspects_and_the_native_attachment() {
    use crate::{direct3d11::DepthTextureFormat, graphics::modern::TextureAspect};
    use d3d12::texture::layout::Layout;
    let backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let texture = native
        .create_texture_layout(
            Layout {
                dimension: 3,
                width: 16,
                height: 16,
                layers: 1,
                mips: 1,
                format: 44,
            },
            1,
            2,
            S::COMMON,
        )
        .unwrap();
    let wrapped = wrapper
        .create_wrapped_texture(
            &texture,
            ResourceFlags::default(),
            S::DEPTH_WRITE,
            S::COMMON,
        )
        .unwrap();
    assert_eq!(
        wrapped.typeless_depth_format(),
        Some(DepthTextureFormat::R24G8Typeless)
    );
    wrapper.create_depth_stencil_view(&wrapped, 0).unwrap();
    for aspect in [TextureAspect::Depth, TextureAspect::Stencil] {
        wrapper
            .create_depth_shader_resource_view(&wrapped, aspect, 0, 1)
            .unwrap();
    }
    let queue = &wrapper.direct_queues().unwrap()[0];
    let checked = wrapper.unwrap_underlying_resource(&wrapped, queue).unwrap();
    assert!(checked.same_object(&texture));
    assert_eq!(
        (checked.dxgi_format(), checked.attachment_format()),
        (44, 45)
    );
    wrapper.return_underlying_resource(&wrapped, &[]).unwrap();
}

#[test]
fn placed_buffers_keep_distinct_bounds_and_transfer_aliases_atomically() {
    let mut backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let heap = native
        .create_buffer_heap(d3d12::HeapType::Default, 131072)
        .unwrap();
    let place = |at| {
        native
            .create_placed_buffer(&heap, at, 16, S::COMMON)
            .unwrap()
    };
    let (left, right, alias) = (place(0), place(65536), place(65536));
    let wrap = |buffer| {
        wrapper.create_wrapped_buffer(
            buffer,
            ResourceFlags {
                bind: BufferBind::CONSTANT.0,
                ..Default::default()
            },
            S::VERTEX_AND_CONSTANT_BUFFER,
            S::COMMON,
        )
    };
    let first = wrap(&left).unwrap();
    let second = wrap(&right).unwrap();
    assert_eq!(first.1.memory.id(), second.1.memory.id());
    assert!(matches!(wrap(&alias), Err(Error::INVALID_ARGUMENT)));
    let context = wrapper.immediate_context();
    context.update_buffer(&first, &[1; 16]).unwrap();
    context.update_buffer(&second, &[2; 16]).unwrap();
    assert_eq!(&*first.1.snapshot().unwrap(), &[1; 16]);
    assert_eq!(&*second.1.snapshot().unwrap(), &[2; 16]);
    let release = |backend: &mut Backend| {
        wrapper.release_wrapped_resources(None).unwrap();
        context.flush(backend).unwrap();
    };
    release(&mut backend);
    let third = wrap(&alias).unwrap();
    assert_eq!(&*third.1.snapshot().unwrap(), &[2; 16]);
    release(&mut backend);
    let batch = [first, second, third].map(TextureResource::Buffer);
    assert_eq!(
        wrapper.acquire_wrapped_resources(&batch),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!([left.state(), right.state(), alias.state()], [S::COMMON; 3]);
    wrapper.acquire_wrapped_resources(&batch[..2]).unwrap();
    assert_eq!(alias.state(), S::COMMON);
}

#[test]
fn ordinary_typeless_color_checkout_keeps_resource_and_typed_image_formats() {
    use crate::graphics::modern::TextureAspect;
    let backend = Backend::default();
    let native = explicit(&backend);
    let wrapper = Device::bind_on12(&native, &backend, &[], 0).unwrap();
    let queue = &wrapper.direct_queues().unwrap()[0];
    let original = wrapper
        .create_typeless_color_texture_2d(
            Texture2DDesc {
                width: 8,
                height: 8,
                mip_levels: 2,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            27,
            1,
            2,
            None,
        )
        .unwrap();
    let underlying = wrapper
        .unwrap_underlying_resource(&original, queue)
        .unwrap();
    assert_eq!(
        (underlying.dxgi_format(), underlying.attachment_format()),
        (27, 28)
    );
    assert_eq!(underlying.aspect(28), Ok(TextureAspect::Color));
    assert_eq!(underlying.aspect(27), Err(d3d12::Error::INVALID_ARGUMENT));
    assert_eq!(underlying.aspect(0), Err(d3d12::Error::INVALID_ARGUMENT));
    assert_eq!(underlying.aspect(29), Ok(TextureAspect::Color));
    assert_eq!(underlying.view_format(29), Ok(PixelFormat::Abgr8888Srgb));
    assert_eq!(
        underlying.view_format(87),
        Err(d3d12::Error::INVALID_ARGUMENT)
    );
    let TextureStorage::Owned(allocation) = &original.storage else {
        unreachable!()
    };
    assert!(
        underlying
            .interop_images()
            .map(|image| image.id())
            .eq(allocation.levels.iter().map(|image| image.id()))
    );
    wrapper.return_underlying_resource(&original, &[]).unwrap();
    wrapper
        .create_color_shader_resource_view(&original, 28, 0, 2)
        .unwrap();
    let again = wrapper
        .unwrap_underlying_resource(&original, queue)
        .unwrap();
    assert!(again.same_object(&underlying));
    wrapper.return_underlying_resource(&original, &[]).unwrap();
}

#[test]
fn cached_draw_checks_live_wrapper_access_after_checkout_release_and_eviction() {
    use crate::{
        direct3d11::InputElement,
        graphics::{
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
        test_dxbc as fixture,
    };
    let mut gpu = Backend::default();
    let native = explicit(&gpu);
    let device = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    let queue = &device.direct_queues().unwrap()[0];
    let context = device.immediate_context();
    let target = native
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let wrapper = device
        .create_wrapped_texture(
            &target,
            ResourceFlags::default(),
            S::RENDER_TARGET,
            S::COMMON,
        )
        .unwrap();
    let view = device.create_render_target_view(&wrapper).unwrap();
    let input = native
        .create_buffer(d3d12::HeapType::Default, 48, S::COMMON)
        .unwrap();
    let vertices = device
        .create_wrapped_buffer(
            &input,
            ResourceFlags {
                bind: BufferBind::VERTEX.0,
                ..Default::default()
            },
            S::VERTEX_AND_CONSTANT_BUFFER,
            S::COMMON,
        )
        .unwrap();
    let vertex = device
        .create_vertex_shader(&fixture::position_only_vertex_shader())
        .unwrap();
    let pixel = device
        .create_pixel_shader(&fixture::color_target_pixel_shader([1.; 4]))
        .unwrap();
    let layout = device
        .create_input_layout(
            &[InputElement {
                semantic: "POSITION",
                semantic_index: 0,
                format: VertexFormat::Float4,
                slot: 0,
                offset: 0,
                per_instance: false,
            }],
            &vertex,
        )
        .unwrap();
    context.set_render_target(Some(&view)).unwrap();
    context.set_vertex_shader(Some(&vertex)).unwrap();
    context.set_pixel_shader(Some(&pixel)).unwrap();
    context.set_input_layout(Some(&layout)).unwrap();
    context
        .set_vertex_buffer(0, Some(&vertices), 16, 0)
        .unwrap();
    context.set_topology(Some(Assembly::Triangles)).unwrap();
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 4.,
            height: 4.,
            near: 0.,
            far: 1.,
        }))
        .unwrap();
    let draw = |gpu: &mut Backend| context.draw(gpu, 3, 0);
    draw(&mut gpu).unwrap();
    let _checked = device.unwrap_underlying_resource(&wrapper, queue).unwrap();
    assert_eq!(draw(&mut gpu), Err(Error::INVALID_CALL));
    device.return_underlying_resource(&wrapper, &[]).unwrap();
    draw(&mut gpu).unwrap();
    let resource = [TextureResource::Buffer(vertices)];
    device.release_wrapped_resources(Some(&resource)).unwrap();
    assert_eq!(draw(&mut gpu), Err(Error::INVALID_CALL));
    context.flush(&mut gpu).unwrap();
    device.acquire_wrapped_resources(&resource).unwrap();
    draw(&mut gpu).unwrap();
    let charge = input.committed_charge().unwrap();
    set_resident(charge, false);
    assert_eq!(draw(&mut gpu), Err(Error::INVALID_CALL));
    set_resident(charge, true);
    draw(&mut gpu).unwrap();
}

#[test]
fn wrapped_stream_output_preserves_append_cursor_and_placement() {
    use crate::direct3d11::{STREAM_OUTPUT_APPEND, StreamOutputTarget};
    let gpu = Backend::default();
    let native = explicit(&gpu);
    let device = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    let ctx = device.immediate_context();
    let heap = native
        .create_buffer_heap(d3d12::HeapType::Default, 2 * 65536)
        .unwrap();
    let native = native
        .create_placed_buffer(&heap, 65536, 48, S::COMMON)
        .unwrap();
    let wrap = || {
        device
            .create_wrapped_buffer(
                &native,
                ResourceFlags {
                    bind: (BufferBind::STREAM_OUTPUT | BufferBind::VERTEX).0,
                    ..Default::default()
                },
                S::STREAM_OUT,
                S::COMMON,
            )
            .unwrap()
    };
    let first = wrap();
    let alias = wrap();
    assert!(!first.same_object(&alias));
    assert_eq!(alias.1.base(), 65536);
    ctx.set_vertex_buffer(0, Some(&alias), 16, 0).unwrap();
    assert_eq!(
        ctx.set_stream_output_targets(&[
            Some(StreamOutputTarget {
                buffer: &first,
                offset: 0
            }),
            Some(StreamOutputTarget {
                buffer: &alias,
                offset: 0
            }),
        ]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(ctx.vertex_buffer(0).unwrap().0.same_object(&alias));
    ctx.set_stream_output_targets(&[Some(StreamOutputTarget {
        buffer: &first,
        offset: 16,
    })])
    .unwrap();
    assert!(ctx.vertex_buffer(0).is_none());
    ctx.set_vertex_buffer(0, Some(&alias), 16, 0).unwrap();
    assert!(ctx.vertex_buffer(0).is_none());
    ctx.set_stream_output_targets(&[Some(StreamOutputTarget {
        buffer: &alias,
        offset: STREAM_OUTPUT_APPEND,
    })])
    .unwrap();
    let cursor = alias.1.stream_cursor.as_ref().unwrap();
    assert_eq!(cursor.id(), first.1.stream_cursor.as_ref().unwrap().id());
    assert_eq!(&cursor.cpu_contents().unwrap()[..4], &16u32.to_le_bytes());
    device
        .release_wrapped_resources(Some(&[TextureResource::Buffer(first)]))
        .unwrap();
    assert_eq!(
        ctx.set_stream_output_targets(&[Some(StreamOutputTarget {
            buffer: &alias,
            offset: 0
        })]),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(&cursor.cpu_contents().unwrap()[..4], &16u32.to_le_bytes());
}

#[test]
fn wrapped_cube_arrays_keep_native_faces_and_explicit_mip_flags() {
    use crate::graphics::modern::TextureDimension;
    use d3d12::texture::layout::Layout;
    let mut gpu = Backend::default();
    let native = explicit(&gpu);
    let device = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    for (layers, dimension) in [
        (6, TextureDimension::Cube),
        (12, TextureDimension::CubeArray),
    ] {
        let original = native
            .create_texture_layout(
                Layout {
                    dimension: 3,
                    width: 8,
                    height: 8,
                    layers,
                    mips: 2,
                    format: 28,
                },
                1,
                1,
                S::COMMON,
            )
            .unwrap();
        let wrap = |misc, bind| {
            device.create_wrapped_texture(
                &original,
                ResourceFlags {
                    misc,
                    bind,
                    ..Default::default()
                },
                S::RENDER_TARGET,
                S::COMMON,
            )
        };
        assert!(matches!(
            wrap(GENERATE_MIPS | RESOURCE_CLAMP, 0),
            Err(Error::INVALID_ARGUMENT)
        ));
        assert!(matches!(
            wrap(GENERATE_MIPS, TextureBind::SHADER_RESOURCE.0),
            Err(Error::INVALID_ARGUMENT)
        ));
        assert!(matches!(
            wrap(RESOURCE_CLAMP, TextureBind::RENDER_TARGET.0),
            Err(Error::INVALID_ARGUMENT)
        ));
        assert_eq!(original.state(), S::COMMON);
        let cube = wrap(TEXTURE_CUBE | GENERATE_MIPS, 0).unwrap();
        let view = device.create_shader_resource_view(&cube, 0, 2).unwrap();
        assert_eq!(view.dimension(), dimension);
        let ctx = device.immediate_context();
        ctx.generate_mips(&mut gpu, &view).unwrap();
        let face = |i| original.subresource(i).unwrap().interop_image().id();
        assert!(
            gpu.generated
                .drain(..)
                .eq((0..layers).map(|i| (face(i * 2), face(i * 2 + 1))))
        );
        let clamp = TextureResource::Texture2D(wrap(RESOURCE_CLAMP, 0).unwrap());
        assert!(clamp.allows_guest_min_lod());
        ctx.set_resource_min_lod(&clamp, 0.5).unwrap();
        assert_eq!(ctx.resource_min_lod(&clamp), Ok(0.5));
        assert!(!TextureResource::Texture2D(cube).allows_guest_min_lod());
    }
}

#[test]
fn keyed_wrappers_handoff_the_same_native_lease_without_implicit_keys() {
    use std::{
        pin::pin,
        task::{Context, Poll, Waker},
    };
    let mut renderer = Backend::default();
    let native = explicit(&renderer);
    let a = Device::bind_on12(&native, &renderer, &[], 0).unwrap();
    let b = Device::bind_on12(&native, &renderer, &[], 0).unwrap();
    let texture = native
        .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
        .unwrap();
    let wrap = |device: &Device| {
        device
            .create_wrapped_texture(
                &texture,
                ResourceFlags {
                    misc: 0x100,
                    ..Default::default()
                },
                S::RENDER_TARGET,
                S::COMMON,
            )
            .unwrap()
    };
    let first = wrap(&a);
    let second = wrap(&a);
    let first_mutex = first.keyed_mutex().unwrap();
    let alias = second.keyed_mutex().unwrap();
    let queue = &a.direct_queues().unwrap()[0];
    assert_eq!(first.image().id(), texture.interop_image().id());
    assert_eq!(first_mutex.try_acquire(1), Err(dxgi::Error(0x102)));
    let view = a.create_render_target_view(&first).unwrap();
    let clear = |r: &mut Backend| {
        a.immediate_context()
            .clear_render_target_view(r, &view, [1.; 4])
    };
    assert_eq!(clear(&mut renderer), Err(Error::INVALID_CALL));
    first_mutex.try_acquire(0).unwrap();
    assert_eq!(texture.state(), S::RENDER_TARGET);
    assert!(a.unwrap_underlying_resource(&first, queue).is_err());
    assert!(alias.try_acquire(0).is_err());
    let other = wrap(&b);
    let other_mutex = other.keyed_mutex().unwrap();
    let key = 1u64 << 48;
    let mut wait = pin!(other_mutex.begin_acquire(key).unwrap().unwrap().wait());
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
    let single = [TextureResource::Texture2D(first.clone())];
    assert!(a.acquire_wrapped_resources(&single).is_err());
    assert!(a.release_wrapped_resources(Some(&single)).is_err());
    a.release_wrapped_resources(None).unwrap();
    clear(&mut renderer).unwrap();
    alias.release(&mut renderer, key).unwrap();
    assert_eq!(texture.state(), S::COMMON);
    assert_eq!(first_mutex.try_acquire(key), Err(dxgi::Error(0x102)));
    assert_eq!(wait.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
    assert_eq!(texture.state(), S::RENDER_TARGET);
    assert_eq!(clear(&mut renderer), Err(Error::INVALID_CALL));
    other_mutex.release(&mut renderer, 3).unwrap();
    first_mutex.try_acquire(3).unwrap();
    let mut wait = pin!(other_mutex.begin_acquire(4).unwrap().unwrap().wait());
    assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
    renderer.loss.report();
    assert_eq!(
        wait.as_mut().poll(&mut cx),
        Poll::Ready(Err(dxgi::Error(0x80)))
    );
}

#[test]
fn lost_checkout_cancels_the_return_without_advancing_the_back_buffer() {
    fn ready<T>(f: impl Future<Output = T>) -> T {
        use std::task::{Context, Poll, Waker};
        match std::pin::pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(v) => v,
            Poll::Pending => panic!("unexpected async swap chain"),
        }
    }
    for reverse in [false, true] {
        let mut gpu = Backend::default();
        let native = explicit(&gpu);
        let wrapper = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
        let queue = &wrapper.direct_queues().unwrap()[0];
        let factory = native.dxgi_device().adapter().parent();
        let mut chain = ready(factory.create_swap_chain_for_queue(
            queue,
            &mut gpu,
            dxgi::SwapChainDesc {
                width: 4,
                height: 4,
                buffer_count: 2,
                effect: dxgi::SwapEffect::FlipSequential,
                format: PixelFormat::Abgr8888,
                output: dxgi::Output::Headless,
            },
        ))
        .unwrap();
        let backing = native
            .texture_from_back_buffer(chain.get_buffer(0).unwrap())
            .unwrap();
        let texture = wrapper
            .create_wrapped_texture(
                &backing,
                ResourceFlags::default(),
                S::RENDER_TARGET,
                S::COMMON,
            )
            .unwrap();
        let checked = wrapper.unwrap_underlying_resource(&texture, queue).unwrap();
        assert!(checked.same_object(&backing));
        let gate = native.create_fence(0, 0).unwrap();
        wrapper
            .return_underlying_resource(&texture, &[(&gate, 1)])
            .unwrap();
        assert!(queue.has_pending_work());
        let resize = dxgi::ResizeBuffers {
            width: 6,
            height: 4,
            buffer_count: 2,
            format: None,
        };
        drop(checked);
        assert_eq!(
            ready(chain.resize_buffers(&mut gpu, resize)),
            Err(dxgi::Error::INVALID_CALL)
        );
        assert_eq!(
            chain.get_buffer(0).unwrap().image().id(),
            backing.interop_image().id()
        );
        if reverse {
            drop(backing);
            gpu.loss.report();
            drop(texture)
        } else {
            drop(texture);
            gpu.loss.report();
            drop(backing)
        }
        assert_eq!(
            ready(chain.resize_buffers(&mut gpu, resize)),
            Err(dxgi::Error::DEVICE_REMOVED)
        );
        assert_eq!(gate.signal(1), Err(d3d12::Error::DEVICE_REMOVED));
        assert!(matches!(wrapper.d3d12_device(), Err(Error::DEVICE_REMOVED)));
        assert!(gpu.clears.is_empty());
    }
}
