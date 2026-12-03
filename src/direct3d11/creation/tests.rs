use super::*;
use crate::graphics::{Clear, DeviceLimits, DeviceLoss, Draw, Image, PixelFormat, RenderError};
use std::{
    cell::Cell,
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Backend {
    device_inspections: Cell<u8>,
    prepared: usize,
    allocation_error: bool,
}

impl Renderer for Backend {
    fn draw(&mut self, _draw: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _clear: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn with_present_window<T>(
        &mut self,
        _: u64,
        _: u64,
        submit: impl FnOnce(&mut Self) -> std::result::Result<T, RenderError>,
    ) -> std::result::Result<T, RenderError> {
        submit(self)
    }

    fn present_image(&mut self, _: &Image) -> std::result::Result<(), RenderError> {
        Ok(())
    }

    fn copy_rect(
        &mut self,
        _: &Image,
        _: crate::graphics::Rect,
        _: &Image,
        _: u32,
        _: u32,
    ) -> std::result::Result<(), RenderError> {
        Ok(())
    }

    fn device_loss(&self) -> Option<DeviceLoss> {
        self.device_inspections
            .set(self.device_inspections.get() + 1);
        None
    }

    fn is_fallback_adapter(&self) -> Option<bool> {
        Some(false)
    }

    fn supports_modern_draw(&self) -> bool {
        true
    }

    fn device_limits(&self) -> DeviceLimits {
        DeviceLimits {
            texture_2d: 16_384,
            texture_3d: 2048,
            streams: 32,
            render_targets: 8,
            multisample_four: true,
            ..DeviceLimits::default()
        }
    }

    async fn prepare_images(&mut self, images: &[Image]) -> std::result::Result<(), RenderError> {
        self.prepared += images.len();
        if self.allocation_error {
            Err(RenderError::OutOfMemory)
        } else {
            Ok(())
        }
    }
}

fn factory() -> dxgi::Factory {
    dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap()
}

fn prepare_supported(factory: &dxgi::Factory, renderer: &impl Renderer) -> Prepared {
    prepare(factory, renderer, DeviceRequest::default(), |_, _| {
        Ok(FeatureLevel::Level11_0)
    })
    .unwrap()
}

use crate::direct3d11::test_dxbc as dxbc_fixtures;

#[test]
fn shader_objects_enforce_the_device_feature_level() {
    let factory = factory();
    let renderer = Backend::default();
    let vertex_4 = dxbc_fixtures::vertex_shader();
    let pixel_5 = dxbc_fixtures::pixel_shader();
    let mut pixel_4_1 = pixel_5.clone();
    let program = u32::from_le_bytes(pixel_5[40..44].try_into().unwrap()) as usize;
    pixel_4_1[program..program + 4].copy_from_slice(b"SHDR");
    pixel_4_1[program + 8..program + 12].copy_from_slice(&0x41u32.to_le_bytes());

    for (level, accepted) in [
        (FeatureLevel::Level9_3, [false, false, false]),
        (FeatureLevel::Level10_0, [true, false, false]),
        (FeatureLevel::Level10_1, [true, true, false]),
        (FeatureLevel::Level11_0, [true, true, true]),
    ] {
        let device = prepare(&factory, &renderer, DeviceRequest::default(), |_, _| {
            Ok(level)
        })
        .unwrap()
        .finish(
            &renderer,
            DeviceOutputs {
                device: true,
                immediate_context: false,
            },
        )
        .device
        .unwrap();
        assert_eq!(device.feature_level(), Some(level));
        let actual = [
            device.create_vertex_shader(&vertex_4).err(),
            device.create_pixel_shader(&pixel_4_1).err(),
            device.create_pixel_shader(&pixel_5).err(),
        ];
        assert_eq!(
            actual,
            accepted.map(|accepted| (!accepted).then_some(Error::UNSUPPORTED)),
            "{level:?}"
        );
    }
}

#[test]
fn extended_unordered_access_slots_require_feature_level_11_1() {
    use crate::direct3d11::OutputUavSlot;

    let factory = factory();
    let renderer = Backend::default();
    for level in [FeatureLevel::Level11_0, FeatureLevel::Level11_1] {
        let device = prepare(&factory, &renderer, DeviceRequest::default(), |_, _| {
            Ok(level)
        })
        .unwrap()
        .finish(
            &renderer,
            DeviceOutputs {
                device: true,
                immediate_context: false,
            },
        )
        .device
        .unwrap();
        let context = device.immediate_context();
        let extended = level == FeatureLevel::Level11_1;
        let binding = OutputUavSlot {
            view: None,
            initial_count: u32::MAX,
        };
        for (slot, valid) in [(7, true), (8, extended), (63, extended), (64, false)] {
            let expected = if valid {
                Ok(())
            } else {
                Err(Error::INVALID_ARGUMENT)
            };
            assert_eq!(
                context.set_compute_unordered_access_view(slot, None),
                expected
            );
            assert_eq!(
                context.set_output_merger(None, Some((slot, &[binding]))),
                expected
            );
        }
        let hull = dxbc_fixtures::fence_only_hull_shader();
        assert_eq!(
            device.create_hull_shader(&hull).err(),
            (!extended).then_some(Error::UNSUPPORTED),
        );
        for slot in [7, 63] {
            let supported = slot == 7 || extended;
            assert_eq!(
                device
                    .create_compute_shader(&dxbc_fixtures::extended_uav_shader(false, &[slot], 0))
                    .is_ok(),
                supported,
            );
            assert_eq!(
                device
                    .create_pixel_shader(&dxbc_fixtures::extended_uav_shader(true, &[slot], 0))
                    .is_ok(),
                supported,
            );
        }
    }
}

fn ready<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("CPU backend should complete without an asynchronous wait"),
    }
}

#[test]
fn bad_adapter_driver_software_sdk_and_flag_requests_are_invalid() {
    let own = factory();
    let local = own.enum_adapter(0).unwrap();
    let renderer = Backend::default();
    for options in [
        DeviceRequest {
            sdk_version: 0,
            ..Default::default()
        },
        DeviceRequest {
            flags: 0x4000_0000,
            ..Default::default()
        },
        DeviceRequest {
            software: 1,
            ..Default::default()
        },
        DeviceRequest {
            adapter: Some(&local),
            ..Default::default()
        },
        DeviceRequest {
            driver_type: DRIVER_SOFTWARE,
            ..Default::default()
        },
        DeviceRequest {
            driver_type: DRIVER_UNKNOWN,
            ..Default::default()
        },
        DeviceRequest {
            driver_type: 6,
            ..Default::default()
        },
    ] {
        assert_eq!(
            prepare(&own, &renderer, options, |_, _| panic!(
                "invalid input reached qualification"
            ))
            .err(),
            Some(Error::INVALID_ARGUMENT)
        );
    }
}

#[test]
fn an_explicit_adapter_retains_its_factory_instead_of_the_default_inventory() {
    let default_factory = factory();
    let explicit_factory = factory();
    let adapter = explicit_factory.enum_adapter(0).unwrap();
    let renderer = Backend::default();
    let request = DeviceRequest {
        adapter: Some(&adapter),
        driver_type: DRIVER_UNKNOWN,
        ..Default::default()
    };
    let prepared = prepare(&default_factory, &renderer, request, |_, _| {
        Ok(FeatureLevel::Level11_0)
    })
    .unwrap();
    assert!(prepared.adapter.same_object(&adapter));
    assert!(!prepared.adapter.parent().same_object(&default_factory));
}

#[test]
fn debug_and_recognized_unavailable_driver_requests_are_distinguished() {
    let factory = factory();
    let renderer = Backend::default();
    for options in [
        DeviceRequest {
            flags: CREATE_DEVICE_DEBUG,
            ..Default::default()
        },
        DeviceRequest {
            flags: CREATE_DEVICE_DEBUGGABLE,
            ..Default::default()
        },
    ] {
        assert_eq!(
            create_device(&factory, &renderer, options, DeviceOutputs::default()).err(),
            Some(Error::SDK_COMPONENT_MISSING)
        );
    }
    for options in [
        DeviceRequest {
            driver_type: DRIVER_WARP,
            ..Default::default()
        },
        DeviceRequest {
            driver_type: DRIVER_SOFTWARE,
            software: 1,
            ..Default::default()
        },
        DeviceRequest {
            flags: CREATE_DEVICE_VIDEO_SUPPORT,
            ..Default::default()
        },
    ] {
        assert_eq!(
            create_device(&factory, &renderer, options, DeviceOutputs::default()).err(),
            Some(Error::UNSUPPORTED)
        );
    }
}

#[test]
fn real_qualification_rejects_partial_draw_coverage_even_with_sufficient_gpu_limits() {
    let factory = factory();
    let renderer = Backend::default();
    assert_eq!(
        create_device(
            &factory,
            &renderer,
            DeviceRequest::default(),
            DeviceOutputs::default()
        )
        .err(),
        Some(Error::UNSUPPORTED)
    );
    assert_eq!(
        create_device(
            &factory,
            &renderer,
            DeviceRequest {
                feature_levels: Some(&[0xb000, 0x6]),
                ..Default::default()
            },
            DeviceOutputs::default()
        )
        .err(),
        Some(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn query_only_leaves_device_and_context_unallocated() {
    let factory = factory();
    let renderer = Backend::default();
    let prepared = prepare_supported(&factory, &renderer);
    let before = renderer.device_inspections.get();
    let creation = prepared.finish(&renderer, DeviceOutputs::default());
    assert_eq!(creation.feature_level, FeatureLevel::Level11_0);
    assert!(creation.device.is_none() && creation.immediate_context.is_none());
    assert_eq!(renderer.device_inspections.get(), before);
}

#[test]
fn combined_creation_publishes_a_single_device_only_after_swap_chain_success() {
    let factory = factory();
    let mut renderer = Backend::default();
    let chain = dxgi::SwapChainDesc {
        width: 8,
        height: 8,
        format: PixelFormat::Abgr8888,
        buffer_count: 1,
        effect: dxgi::SwapEffect::Discard,
        output: dxgi::Output::Headless,
    };
    let flags = DeviceOutputs {
        device: true,
        immediate_context: true,
    };
    renderer.allocation_error = true;
    let prepared = prepare_supported(&factory, &renderer);
    assert_eq!(
        ready(prepared.finish_with_swap_chain(
            &mut renderer,
            flags,
            Some((chain, dxgi::SwapChainDetails::default()))
        ))
        .err(),
        Some(Error::OUT_OF_MEMORY)
    );
    assert_eq!(renderer.prepared, 1);

    renderer.allocation_error = false;
    let prepared = prepare_supported(&factory, &renderer);
    let (created, swap_chain) = ready(prepared.finish_with_swap_chain(
        &mut renderer,
        flags,
        Some((chain, dxgi::SwapChainDetails::default())),
    ))
    .unwrap();
    let device = created.device.unwrap();
    assert_eq!(device.feature_level(), Some(FeatureLevel::Level11_0));
    assert!(device.same_object(&created.immediate_context.unwrap().device()));
    assert!(device.same_object(swap_chain.unwrap().device()));
}

#[test]
fn swap_chain_only_keeps_the_d3d11_owner_available() {
    let factory = factory();
    let mut renderer = Backend::default();
    let desc = dxgi::SwapChainDesc {
        width: 8,
        height: 8,
        format: PixelFormat::Abgr8888,
        buffer_count: 1,
        effect: dxgi::SwapEffect::Discard,
        output: dxgi::Output::Headless,
    };
    let prepared = prepare_supported(&factory, &renderer);
    let (created, chain) = ready(prepared.finish_with_swap_chain(
        &mut renderer,
        DeviceOutputs::default(),
        Some((desc, dxgi::SwapChainDetails::default())),
    ))
    .unwrap();
    assert!(created.device.is_none() && created.immediate_context.is_none());
    let chain = chain.unwrap();
    let device = chain.device();
    let buffer = chain.dxgi().get_buffer(0).unwrap();
    assert!(device.texture_from_back_buffer(buffer).is_ok());
}

#[allow(dead_code)]
#[path = "../../../tests/support/dxbc_level9.rs"]
mod downlevel_fixtures;

#[test]
fn native_level_nine_uses_downlevel_shaders_and_ia_rules() {
    use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage};
    use crate::graphics::{modern::Viewport, programmable::IndexWidth};

    let factory = factory();
    let mut renderer = Backend::default();
    let device = prepare(&factory, &renderer, DeviceRequest::default(), |_, _| {
        Ok(FeatureLevel::Level9_1)
    })
    .unwrap()
    .make_device(&renderer);
    let context = device.immediate_context();

    assert!(
        device
            .create_vertex_shader(downlevel_fixtures::VERTEX_9_1)
            .is_ok()
    );
    assert!(
        device
            .create_pixel_shader(downlevel_fixtures::COLOR_9_1)
            .is_ok()
    );
    assert!(matches!(
        device.create_vertex_shader(&dxbc_fixtures::vertex_shader()),
        Err(Error::UNSUPPORTED)
    ));
    assert_eq!(device.check_format_support(42), Ok(0));
    assert!(context.set_vertex_buffer(15, None, 0, 0).is_ok());
    assert_eq!(
        context.set_vertex_buffer(16, None, 0, 0),
        Err(Error::INVALID_ARGUMENT)
    );

    let buffer = device
        .create_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind::INDEX,
                usage: BufferUsage::Default,
            },
            None,
        )
        .unwrap();
    assert!(
        context
            .set_index_buffer(Some(&buffer), IndexWidth::U16, 0)
            .is_ok()
    );
    assert_eq!(
        context.set_index_buffer(Some(&buffer), IndexWidth::U32, 0),
        Err(Error::UNSUPPORTED)
    );
    assert_eq!(context.index_buffer().unwrap().1, IndexWidth::U16);
    assert_eq!(
        context.draw_instanced(&mut renderer, 0, 0, 0, 0),
        Err(Error::UNSUPPORTED)
    );
    assert_eq!(
        context.draw_indexed_instanced(&mut renderer, 0, 0, 0, 0, 0),
        Err(Error::UNSUPPORTED)
    );
    assert!(context.draw(&mut renderer, 0, 0).is_ok());
    assert!(context.draw_indexed(&mut renderer, 0, 0, 0).is_ok());
    assert_eq!(
        context.set_viewport(Some(Viewport {
            x: -1.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            near: 0.0,
            far: 1.0
        })),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn feature_level_nine_volume_limit_does_not_inherit_renderer_capacity() {
    use crate::direct3d11::{Texture3DDesc, TextureBind, TextureUsage};

    let factory = factory();
    let renderer = Backend::default();
    let desc = Texture3DDesc {
        width: 256,
        height: 1,
        depth: 1,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::SHADER_RESOURCE,
        usage: TextureUsage::Default,
    };
    for level in [
        FeatureLevel::Level9_1,
        FeatureLevel::Level9_2,
        FeatureLevel::Level9_3,
    ] {
        let device = prepare(&factory, &renderer, DeviceRequest::default(), |_, _| {
            Ok(level)
        })
        .unwrap()
        .make_device(&renderer);
        assert!(device.create_texture_3d(desc, None).is_ok());
        assert_eq!(
            device
                .create_texture_3d(Texture3DDesc { width: 512, ..desc }, None)
                .err(),
            Some(Error::UNSUPPORTED)
        );
    }
    let mid = prepare(&factory, &renderer, DeviceRequest::default(), |_, _| {
        Ok(FeatureLevel::Level10_0)
    })
    .unwrap()
    .make_device(&renderer);
    assert!(
        mid.create_texture_3d(Texture3DDesc { width: 512, ..desc }, None)
            .is_ok()
    );
}

#[test]
fn flip_present_unbinds_the_logical_render_target_only_when_it_rotates() {
    let factory = factory();
    let mut renderer = Backend::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let context = device.immediate_context();
    let mut chain = ready(CreatedSwapChain::create(
        &factory,
        &mut renderer,
        device.clone(),
        dxgi::SwapChainDesc {
            width: 4,
            height: 4,
            format: PixelFormat::Abgr8888,
            buffer_count: 3,
            effect: dxgi::SwapEffect::FlipSequential,
            output: dxgi::Output::Window {
                handle: 22,
                extent: [4, 4],
            },
        },
        dxgi::SwapChainDetails::default(),
    ))
    .unwrap();
    let buffer = chain.dxgi().get_buffer(0).unwrap();
    let texture = device.texture_from_back_buffer(buffer.clone()).unwrap();
    let target = device.create_render_target_view(&texture).unwrap();
    context.set_render_targets(Some(&target), None).unwrap();
    assert!(context.render_targets().0.is_some());
    let original = buffer.storage_id();
    assert_eq!(
        ready(chain.present(&mut renderer, 0, dxgi::PRESENT_TEST)),
        Ok(dxgi::PresentStatus::Tested)
    );
    assert!(context.render_targets().0.is_some());
    assert_eq!(
        ready(chain.present(&mut renderer, 5, 0)),
        Err(Error::INVALID_CALL)
    );
    assert!(context.render_targets().0.is_some());
    assert_eq!(buffer.storage_id(), original);
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(dxgi::PresentStatus::Presented)
    );
    assert!(context.render_targets().0.is_none());
    let rotated = buffer.storage_id();
    assert_ne!(rotated, original);
    context.set_render_targets(Some(&target), None).unwrap();
    assert_eq!(
        ready(chain.present1(
            &mut renderer,
            0,
            dxgi::PRESENT_DO_NOT_SEQUENCE,
            dxgi::PresentParameters::default()
        )),
        Ok(dxgi::PresentStatus::Presented)
    );
    assert!(context.render_targets().0.is_some());
    assert_eq!(buffer.storage_id(), rotated);
}
