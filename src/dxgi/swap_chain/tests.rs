use super::*;
use crate::dxgi::{
    AdapterDesc, PRESENT_DO_NOT_SEQUENCE, PRESENT_RESTART, PRESENT_TEST, PresentStatus,
};
use crate::graphics::{BlitCompletion, Clear, DeviceLoss, Draw, RenderError};
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Cpu {
    loss: DeviceLoss,
    preparation: Option<BlitCompletion>,
    failure: Option<RenderError>,
    shown: Vec<u64>,
    receipt: Option<BlitCompletion>,
    hidden: Option<BlitCompletion>,
    copies: usize,
    fail_copy: Option<usize>,
}

impl Renderer for Cpu {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }

    async fn prepare_images(&mut self, _: &[Image]) -> std::result::Result<(), RenderError> {
        if let Some(wait) = self.preparation.take() {
            wait.wait().await;
        }
        self.failure.take().map_or(Ok(()), Err)
    }

    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        panic!("unexpected draw")
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        panic!("unexpected clear")
    }

    fn present_image(&mut self, image: &Image) -> std::result::Result<(), RenderError> {
        self.shown.push(image.id());
        Ok(())
    }

    fn copy_rect(
        &mut self,
        source: &Image,
        region: crate::graphics::Rect,
        destination: &Image,
        x: u32,
        y: u32,
    ) -> std::result::Result<(), RenderError> {
        self.copies += 1;
        if self.fail_copy == Some(self.copies) {
            return Err(RenderError::OutOfMemory);
        }
        source
            .try_read(|bytes| {
                destination.try_write(|dst| {
                    let span = (region.right - region.left) as usize * 4;
                    for row in 0..(region.bottom - region.top) {
                        let target = ((y + row) * destination.pitch() + x * 4) as usize;
                        let input =
                            ((region.top + row) * source.pitch() + region.left * 4) as usize;
                        dst[target..target + span].copy_from_slice(&bytes[input..input + span]);
                    }
                })
            })
            .unwrap()
            .unwrap();
        Ok(())
    }

    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        Ok(self.receipt.clone())
    }

    fn output_hidden(&self, _: u64, _: u64) -> Option<BlitCompletion> {
        self.hidden.clone()
    }

    fn with_present_window<T>(
        &mut self,
        window: u64,
        _: u64,
        f: impl FnOnce(&mut Self) -> std::result::Result<T, RenderError>,
    ) -> std::result::Result<T, RenderError> {
        if window != 19 {
            return Err(RenderError::Unsupported);
        }
        f(self)
    }
}

#[test]
fn offscreen_frames_publish_in_order_and_preserve_sealed_contents() {
    let mut renderer = Cpu::default();
    let mut chain = create(&mut renderer, SwapEffect::Discard, Output::Headless);
    let source = chain.get_buffer(0).unwrap();
    let first = BlitCompletion::default();
    let second = BlitCompletion::default();
    renderer.receipt = Some(first.clone());
    source.image().write(|bytes| bytes.fill(42));
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    assert!(chain.offscreen_frame().unwrap().is_none());
    renderer.receipt = Some(second.clone());
    source.image().write(|bytes| bytes.fill(81));
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    source.image().write(|bytes| bytes.fill(123));
    first.complete();
    let frame0 = chain.offscreen_frame().unwrap().unwrap();
    assert_eq!(frame0.serial(), 1);
    assert_eq!(frame0.extent(), [2, 2]);
    second.complete();
    let frame1 = chain.offscreen_frame().unwrap().unwrap();
    assert_eq!(frame1.serial(), 2);
    let observed = Image::new(2, 2, frame0.format()).unwrap();
    frame0.copy_to(&mut renderer, &observed).unwrap();
    assert!(observed.try_read(|bytes| bytes == [42; 16]).unwrap());
    frame1.copy_to(&mut renderer, &observed).unwrap();
    assert!(observed.try_read(|bytes| bytes == [81; 16]).unwrap());
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("expected immediate completion"),
    }
}

fn create(renderer: &mut Cpu, effect: SwapEffect, output: Output) -> SwapChain {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), renderer);
    ready(factory.create_swap_chain(
        &device,
        renderer,
        SwapChainDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Abgr8888,
            buffer_count: 2,
            effect,
            output,
        },
    ))
    .unwrap()
}

fn resize() -> ResizeBuffers {
    ResizeBuffers {
        width: 5,
        height: 3,
        format: None,
        buffer_count: 0,
    }
}

#[test]
fn resize_rejects_guest_views_without_discarding_old_pixels() {
    let mut renderer = Cpu::default();
    let mut chain = create(&mut renderer, SwapEffect::Sequential, Output::Headless);
    let old_desc = chain.desc();
    let old_generation = chain.generation();
    let buffer = chain.get_buffer(0).unwrap();
    let aliased_view = buffer.clone();
    assert!(buffer.same_object(&chain.get_buffer(0).unwrap()));
    assert!(buffer.device().same_device(chain.device()));
    assert!(aliased_view.is_writable());
    assert!(!chain.get_buffer(1).unwrap().is_writable());
    let gpu = buffer.image().clone();
    gpu.write(|bytes| bytes.fill(0x97));
    drop(buffer);
    assert_eq!(
        ready(chain.resize_buffers(&mut renderer, resize())),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(chain.desc(), old_desc);
    assert_eq!(chain.generation(), old_generation);
    assert_eq!(chain.get_buffer(0).unwrap().image().id(), gpu.id());
    assert!(gpu.try_read(|b| b == [0x97; 16]).unwrap());
    drop(aliased_view);

    ready(chain.resize_buffers(&mut renderer, resize())).unwrap();
    assert_eq!(chain.generation(), old_generation + 1);
    assert_ne!(chain.get_buffer(0).unwrap().image().id(), gpu.id());
    assert_eq!(chain.desc().format, old_desc.format);
    assert_eq!(chain.desc().buffer_count, old_desc.buffer_count);
    assert_eq!((chain.desc().width, chain.desc().height), (5, 3));
    assert!(gpu.try_read(|b| b == [0x97; 16]).unwrap());
}

#[test]
fn pending_resize_failure_or_device_loss_preserves_the_current_generation() {
    let mut renderer = Cpu::default();
    let mut chain = create(&mut renderer, SwapEffect::Sequential, Output::Headless);
    let desc = chain.desc();
    let old = chain.get_buffer(0).unwrap().image().id();
    renderer.failure = Some(RenderError::OutOfMemory);
    assert_eq!(
        ready(chain.resize_buffers(&mut renderer, resize())),
        Err(Error::OUT_OF_MEMORY)
    );
    assert_eq!(chain.desc(), desc);
    assert_eq!(chain.generation(), 1);
    assert_eq!(chain.get_buffer(0).unwrap().image().id(), old);

    let complete = BlitCompletion::default();
    let loss = renderer.loss.clone();
    renderer.preparation = Some(complete.clone());
    {
        let mut future = std::pin::pin!(chain.resize_buffers(&mut renderer, resize()));
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        loss.report();
        assert_eq!(
            future.as_mut().poll(&mut context),
            Poll::Ready(Err(Error::DEVICE_REMOVED))
        );
        assert!(!complete.is_complete());
    }
    complete.complete();
    assert_eq!(chain.desc(), desc);
    assert_eq!(chain.generation(), 1);
    assert!(matches!(chain.get_buffer(0), Err(Error::DEVICE_REMOVED)));
}

#[test]
fn window_extent_is_used_for_zero_dimensions_and_discard_exposes_only_zero() {
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::Discard,
        Output::Window {
            handle: 19,
            extent: [2, 2],
        },
    );
    assert!(matches!(chain.get_buffer(1), Err(Error::INVALID_CALL)));
    let desc = chain.desc();
    chain.set_window_extent([8, 9]).unwrap();
    assert_eq!(chain.desc(), desc);
    ready(chain.resize_buffers(
        &mut renderer,
        ResizeBuffers {
            width: 0,
            height: 0,
            format: Some(PixelFormat::Argb8888),
            buffer_count: 1,
        },
    ))
    .unwrap();
    assert_eq!((chain.desc().width, chain.desc().height), (8, 9));
    assert_eq!(chain.desc().format, PixelFormat::Argb8888);
    assert_eq!(chain.desc().buffer_count, 1);
}

#[test]
fn resize_publishes_flags_with_the_compatible_back_buffer_generation() {
    let mut renderer = Cpu::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let desc = SwapChainDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Argb8888,
        buffer_count: 2,
        effect: SwapEffect::Sequential,
        output: Output::Headless,
    };
    let flags = GDI_COMPATIBLE | ALLOW_MODE_SWITCH;
    let mut chain = ready(factory.create_swap_chain_with_details(
        &device,
        &mut renderer,
        desc,
        SwapChainDetails {
            flags,
            ..Default::default()
        },
    ))
    .unwrap();
    assert!(chain.get_buffer(0).unwrap().is_gdi_compatible());
    assert!(!chain.get_buffer(1).unwrap().is_gdi_compatible());
    let change = ResizeBuffers {
        format: Some(PixelFormat::Abgr8888),
        ..resize()
    };
    assert_eq!(
        ready(chain.resize_buffers_with_flags(&mut renderer, change, flags)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(chain.desc(), desc);
    assert_eq!(chain.details().flags, flags);
    assert_eq!(chain.generation(), 1);
    ready(chain.resize_buffers_with_flags(&mut renderer, change, NONPREROTATED)).unwrap();
    assert_eq!(chain.desc().format, PixelFormat::Abgr8888);
    assert_eq!(chain.details().flags, NONPREROTATED);
    assert_eq!(chain.generation(), 2);
    assert!(!chain.get_buffer(0).unwrap().is_gdi_compatible());
}

#[test]
fn present_rotates_storage_without_changing_the_identity_of_held_sequential_views() {
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::Sequential,
        Output::Window {
            handle: 19,
            extent: [2, 2],
        },
    );
    let zero = chain.get_buffer(0).unwrap();
    let one = chain.get_buffer(1).unwrap();
    let first = zero.storage_id();
    let second = one.storage_id();

    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_DO_NOT_SEQUENCE)),
        Ok(PresentStatus::Ignored),
    );
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_TEST)),
        Ok(PresentStatus::Tested)
    );
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_RESTART)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(chain.present_count(), 0);
    assert!(renderer.shown.is_empty());
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
    assert_eq!(renderer.shown, [first]);
    assert_eq!(chain.present_count(), 1);
    assert!(zero.same_object(&chain.get_buffer(0).unwrap()));
    assert!(one.same_object(&chain.get_buffer(1).unwrap()));
    assert_eq!(zero.storage_id(), second);
    assert_eq!(one.storage_id(), first);
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_DO_NOT_SEQUENCE)),
        Ok(PresentStatus::Presented)
    );
    assert_eq!(zero.storage_id(), second);
    assert_eq!(renderer.shown, [first, second]);
    assert_eq!(chain.present_count(), 2);
}

#[test]
fn full_chain_drops_no_frames_and_wakes_on_visibility_or_device_loss() {
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::Sequential,
        Output::Window {
            handle: 19,
            extent: [2, 2],
        },
    );
    let receipt = BlitCompletion::default();
    let hidden = BlitCompletion::default();
    renderer.receipt = Some(receipt.clone());
    renderer.hidden = Some(hidden.clone());

    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
    {
        let mut more = std::pin::pin!(chain.present(&mut renderer, 0, 0));
        let mut context = Context::from_waker(Waker::noop());
        assert!(more.as_mut().poll(&mut context).is_pending());
        hidden.complete();
        assert_eq!(
            more.as_mut().poll(&mut context),
            Poll::Ready(Ok(PresentStatus::Occluded))
        );
    }
    assert_eq!(chain.present_count(), 2);
    assert_eq!(renderer.shown.len(), 2);
    renderer.hidden = None;

    let loss = renderer.loss.clone();
    {
        let mut more = std::pin::pin!(chain.present(&mut renderer, 0, 0));
        let mut context = Context::from_waker(Waker::noop());
        assert!(more.as_mut().poll(&mut context).is_pending());
        loss.report();
        assert_eq!(
            more.as_mut().poll(&mut context),
            Poll::Ready(Err(Error::DEVICE_REMOVED))
        );
    }
    receipt.complete();
    assert_eq!(chain.present_count(), 2);
    assert_eq!(renderer.shown.len(), 2);
}

#[test]
fn device_latency_changes_recheck_backpressure_without_retiring_frames() {
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::Sequential,
        Output::Window {
            handle: 19,
            extent: [2, 2],
        },
    );
    let device = chain.device().clone();
    let prior = BlitCompletion::default();
    renderer.receipt = Some(prior.clone());
    device.set_maximum_frame_latency(1).unwrap();
    ready(chain.present(&mut renderer, 0, 0)).unwrap();

    #[derive(Default)]
    struct WakeCount(std::sync::atomic::AtomicU32);
    impl std::task::Wake for WakeCount {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    let woke = std::sync::Arc::new(WakeCount::default());
    let waker = Waker::from(woke.clone());
    let mut context = Context::from_waker(&waker);
    {
        let mut more = std::pin::pin!(chain.present(&mut renderer, 0, 0));
        assert!(more.as_mut().poll(&mut context).is_pending());
        device.set_maximum_frame_latency(2).unwrap();
        assert_eq!(woke.0.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(
            more.as_mut().poll(&mut context),
            Poll::Ready(Ok(PresentStatus::Presented))
        );
    }
    assert!(!prior.is_complete());
    assert_eq!(chain.present_count(), 2);

    device.set_maximum_frame_latency(1).unwrap();
    let mut more = std::pin::pin!(chain.present(&mut renderer, 0, 0));
    assert!(more.as_mut().poll(&mut context).is_pending());
    prior.complete();
    assert_eq!(
        more.as_mut().poll(&mut context),
        Poll::Ready(Ok(PresentStatus::Presented))
    );
}

#[test]
fn flip_timing_restarts_on_clock_regression_and_both_mode_transitions() {
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::FlipSequential,
        Output::Window {
            handle: 19,
            extent: [2; 2],
        },
    );
    let old = chain.presentation_statistics().unwrap().clone();
    old.record(10, 1000);
    let disjoint = Err(Error::FRAME_STATISTICS_DISJOINT);
    assert_eq!(chain.latest_flip_timing(), disjoint);
    assert_eq!(chain.latest_flip_timing().unwrap().clock_ns, 1000);
    old.record(11, 800);
    old.record(12, 840);
    assert_eq!(chain.latest_flip_timing(), disjoint);
    assert_eq!(chain.latest_flip_timing().unwrap().clock_ns, 840);
    for i in 0..2 {
        chain.fullscreen_mode_changed();
        old.record(13, 2000);
        assert_eq!(chain.latest_flip_timing(), disjoint);
        assert_eq!(chain.latest_flip_timing(), disjoint);
        ready(chain.resize_buffers(&mut renderer, resize())).unwrap();
        chain.presentation_statistics().unwrap().record(i, 500);
        assert_eq!(chain.latest_flip_timing(), disjoint);
        assert_eq!(chain.latest_flip_timing().unwrap().refresh, i);
    }
}

#[test]
fn restart_and_failed_mode_resize_preserve_two_pending_presents() {
    let mut r = Cpu::default();
    let f = Factory::new(vec![AdapterDesc::new(7)]).unwrap();
    let d = Device::new(f.enum_adapter(0).unwrap(), &r);
    let mut chain = ready(f.create_swap_chain(
        &d,
        &mut r,
        SwapChainDesc {
            width: 2,
            height: 2,
            buffer_count: 3,
            format: PixelFormat::Abgr8888,
            effect: SwapEffect::FlipSequential,
            output: Output::Window {
                handle: 19,
                extent: [2; 2],
            },
        },
    ))
    .unwrap();
    let receipts = [BlitCompletion::default(), BlitCompletion::default()];
    for receipt in &receipts {
        r.receipt = Some(receipt.clone());
        ready(chain.present(&mut r, 1, 0)).unwrap();
    }
    let before = (
        chain.present_count(),
        chain.current_back_buffer_index(),
        chain.generation(),
    );
    assert_eq!(before.0, 2);
    assert_eq!(
        ready(chain.present(&mut r, 0, PRESENT_RESTART)),
        Err(Error::INVALID_CALL)
    );
    for receipt in receipts {
        chain.fullscreen_mode_changed();
        r.failure = Some(RenderError::OutOfMemory);
        assert_eq!(
            ready(chain.resize_buffers(&mut r, resize())),
            Err(Error::OUT_OF_MEMORY)
        );
        assert_eq!(ready(chain.present(&mut r, 0, 0)), Err(Error::INVALID_CALL));
        assert_eq!(
            (
                chain.present_count(),
                chain.current_back_buffer_index(),
                chain.generation()
            ),
            before
        );
        assert!(!receipt.is_complete());
        receipt.complete();
    }
    ready(chain.resize_buffers(&mut r, resize())).unwrap();
    assert_eq!(chain.generation(), before.2 + 1);
}

#[test]
fn a_retiring_frame_does_not_consume_a_replacement_back_buffer_slot() {
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::Sequential,
        Output::Window {
            handle: 19,
            extent: [2, 2],
        },
    );
    let single = ResizeBuffers {
        buffer_count: 1,
        ..resize()
    };
    ready(chain.resize_buffers(&mut renderer, single)).unwrap();
    let old_receipt = BlitCompletion::default();
    renderer.receipt = Some(old_receipt.clone());
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );

    ready(chain.resize_buffers(&mut renderer, single)).unwrap();
    let replacement = chain.get_buffer(0).unwrap().storage_id();
    renderer.receipt = Some(BlitCompletion::default());
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
    assert!(!old_receipt.is_complete());
    assert_eq!(renderer.shown.last(), Some(&replacement));
}

#[test]
fn flip_window_is_reserved_until_views_and_accepted_work_retire_across_factories() {
    let mut renderer = Cpu::default();
    let registry = crate::dxgi::AdapterRegistry::new(vec![crate::dxgi::AdapterSnapshot::new(
        AdapterDesc::new(1),
        Vec::new(),
    )])
    .unwrap();
    let first = registry.create_factory();
    let second = registry.create_factory();
    let device = Device::new(first.enum_adapter(0).unwrap(), &renderer);
    let target = Output::Window {
        handle: 19,
        extent: [2, 2],
    };
    let desc = SwapChainDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Abgr8888,
        buffer_count: 3,
        effect: SwapEffect::FlipSequential,
        output: target,
    };
    let mut chain = ready(first.create_swap_chain(&device, &mut renderer, desc)).unwrap();
    assert!(matches!(
        ready(second.create_swap_chain(&device, &mut renderer, desc)),
        Err(Error::INVALID_CALL)
    ));
    let view = chain.get_buffer(0).unwrap();
    let initial_storage = view.storage_id();
    let pending = BlitCompletion::default();
    renderer.receipt = Some(pending.clone());
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
    assert_ne!(view.storage_id(), initial_storage);
    assert!(view.same_object(&chain.get_buffer(0).unwrap()));
    assert_eq!(renderer.copies, 0);
    drop(chain);
    drop(view);
    assert!(matches!(
        ready(second.create_swap_chain(&device, &mut renderer, desc)),
        Err(Error::INVALID_CALL)
    ));
    pending.complete();
    renderer.failure = Some(RenderError::OutOfMemory);
    assert!(matches!(
        ready(second.create_swap_chain(&device, &mut renderer, desc)),
        Err(Error::OUT_OF_MEMORY)
    ));
    assert!(ready(second.create_swap_chain(&device, &mut renderer, desc)).is_ok());
}

#[test]
fn flip_partial_uses_the_last_accepted_image_then_scrolls_and_overwrites_dirty_pixels() {
    use crate::{
        dxgi::{PRESENT_DO_NOT_WAIT, PresentParameters, PresentScroll},
        graphics::Rect,
    };
    let mut renderer = Cpu::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let mut chain = ready(factory.create_swap_chain(
        &device,
        &mut renderer,
        SwapChainDesc {
            width: 4,
            height: 2,
            format: PixelFormat::Abgr8888,
            buffer_count: 3,
            effect: SwapEffect::FlipSequential,
            output: Output::Headless,
        },
    ))
    .unwrap();
    let buffer = chain.get_buffer(0).unwrap();
    let input = |colors: [u8; 8]| {
        buffer.image().write(|bytes| {
            for (pixel, color) in bytes.chunks_exact_mut(4).zip(colors) {
                pixel.fill(color);
            }
        });
    };
    input([1, 2, 3, 4, 5, 6, 7, 8]);
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    let first = chain.offscreen_frame().unwrap().unwrap();
    input([0, 0, 99, 0, 88, 0, 0, 0]);
    let parameters = PresentParameters {
        dirty: &[
            Rect {
                left: 2,
                top: 0,
                right: 3,
                bottom: 1,
            },
            Rect {
                left: 0,
                top: 1,
                right: 1,
                bottom: 2,
            },
        ],
        scroll: Some(PresentScroll {
            destination: Rect {
                left: 1,
                top: 0,
                right: 4,
                bottom: 2,
            },
            offset: [1, 0],
        }),
    };
    let current = buffer.storage_id();
    assert_eq!(
        ready(chain.present1(&mut renderer, 0, PRESENT_TEST, parameters)),
        Ok(PresentStatus::Tested)
    );
    assert_eq!(chain.present_count(), 1);
    assert_eq!(buffer.storage_id(), current);
    let invalid = PresentParameters {
        dirty: &[Rect {
            left: 4,
            top: 0,
            right: 5,
            bottom: 1,
        }],
        scroll: None,
    };
    assert_eq!(
        ready(chain.present1(&mut renderer, 0, PRESENT_DO_NOT_WAIT, invalid)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(buffer.storage_id(), current);

    // Fail after a whole batch mutated the staging image. Retrying must
    // still scroll from the first accepted frame and use the same slot.
    renderer.fail_copy = Some(renderer.copies + 35);
    let mut dirty = [parameters.dirty[0]; 65];
    dirty[0] = buffer.image().bounds();
    let failing = PresentParameters {
        dirty: &dirty,
        ..parameters
    };
    assert_eq!(
        ready(chain.present1(&mut renderer, 0, 0, failing)),
        Err(Error::OUT_OF_MEMORY)
    );
    assert_eq!(chain.present_count(), 1);
    assert_eq!(buffer.storage_id(), current);
    assert_eq!(chain.offscreen_frame().unwrap().unwrap().serial(), 1);
    ready(chain.present1(&mut renderer, 0, 0, parameters)).unwrap();
    let second = chain.offscreen_frame().unwrap().unwrap();
    let observed = Image::new(4, 2, PixelFormat::Abgr8888).unwrap();
    first.copy_to(&mut renderer, &observed).unwrap();
    let pixels = |bytes: &[u8]| {
        bytes
            .chunks_exact(4)
            .map(|pixel| pixel[0])
            .collect::<Vec<_>>()
    };
    assert_eq!(observed.try_read(pixels).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8]);
    second.copy_to(&mut renderer, &observed).unwrap();
    assert_eq!(
        observed.try_read(pixels).unwrap(),
        [1, 1, 99, 3, 88, 5, 6, 7]
    );
    assert_ne!(buffer.storage_id(), current);
    // Skip displaying the next accepted frame. It must still be the base
    // for the following dirty update even after the three slots wrap.
    for (x, value) in [(1, 31u8), (3, 47)] {
        let mut changed = [0; 8];
        changed[x] = value;
        input(changed);
        let dirty = [Rect {
            left: x as u32,
            top: 0,
            right: x as u32 + 1,
            bottom: 1,
        }];
        ready(chain.present1(
            &mut renderer,
            0,
            0,
            PresentParameters {
                dirty: &dirty,
                scroll: None,
            },
        ))
        .unwrap();
    }
    let last = chain.offscreen_frame().unwrap().unwrap();
    assert_eq!(last.serial(), 4);
    last.copy_to(&mut renderer, &observed).unwrap();
    assert_eq!(
        observed.try_read(pixels).unwrap(),
        [1, 31, 99, 47, 88, 5, 6, 7]
    );
}

#[test]
fn flip_frame_admission_does_not_rotate_when_a_nonblocking_present_is_full() {
    use crate::dxgi::PRESENT_DO_NOT_WAIT;
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::FlipSequential,
        Output::Window {
            handle: 19,
            extent: [2; 2],
        },
    );
    let hidden = BlitCompletion::default();
    hidden.complete();
    renderer.hidden = Some(hidden);
    let first = BlitCompletion::default();
    renderer.receipt = Some(first.clone());
    assert_eq!(
        ready(chain.present(&mut renderer, 2, 0)),
        Ok(PresentStatus::Presented)
    );
    let source = chain.get_buffer(0).unwrap().storage_id();
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_DO_NOT_WAIT)),
        Err(Error::WAS_STILL_DRAWING)
    );
    assert_eq!(chain.present_count(), 1);
    assert_eq!(chain.get_buffer(0).unwrap().storage_id(), source);
    first.complete();
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_DO_NOT_WAIT)),
        Ok(PresentStatus::Presented)
    );
    chain.fullscreen_mode_changed();
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Err(Error::INVALID_CALL)
    );
    ready(chain.resize_buffers(&mut renderer, resize())).unwrap();
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
}

#[test]
fn restricted_fullscreen_never_publishes_source_pixels_to_the_denied_monitor() {
    use crate::dxgi::{FullscreenLease, ModeChange, PRESENT_RESTRICT_TO_OUTPUT, Scanout};
    struct Active;
    impl FullscreenLease for Active {
        fn is_active(&self) -> bool {
            true
        }

        fn leave(&mut self) -> Result<ModeChange<()>> {
            Ok(ModeChange::Complete(()))
        }
    }
    let mut renderer = Cpu::default();
    let mut chain = create(
        &mut renderer,
        SwapEffect::FlipSequential,
        Output::Window {
            handle: 19,
            extent: [2, 2],
        },
    );
    let device = chain.device().clone();
    let allowed = device.adapter().monitor(31);
    let denied = device.adapter().monitor(32);
    let claim = denied.claim_fullscreen(&device, 1).unwrap();
    chain.fullscreen = Some(FullscreenState::new(
        denied.clone(),
        Box::new(Active),
        claim,
        1,
    ));
    chain.set_restriction(Some(allowed));

    ready(chain.present(&mut renderer, 0, PRESENT_RESTRICT_TO_OUTPUT)).unwrap();
    assert!(matches!(denied.frame(&device), Ok(Scanout::Masked)));
    assert_eq!(renderer.copies, 0);

    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    assert!(matches!(denied.frame(&device), Ok(Scanout::Visible(_, 1))));
    assert_eq!(renderer.copies, 1);
}

#[test]
fn discard_flip_rejects_partial_frames_and_preserves_the_effective_color() {
    use crate::dxgi::PresentParameters;
    let mut renderer = Cpu::default();
    let mut chain = create(&mut renderer, SwapEffect::FlipDiscard, Output::Headless);
    let dirty = [crate::graphics::Rect {
        left: 0,
        top: 0,
        right: 1,
        bottom: 1,
    }];
    let parameters = PresentParameters {
        dirty: &dirty,
        scroll: None,
    };
    let usage = || {
        chain
            .device()
            .adapter()
            .query_video_memory_info(0, 0, 0)
            .unwrap()
            .current_usage
    };
    assert_eq!(usage(), 32);
    assert_eq!(chain.desc().check_color_space_support(0), Ok(1));
    assert_eq!(chain.desc().check_color_space_support(12), Ok(0));
    assert_eq!(chain.set_color_space(1), Err(Error::INVALID_CALL));
    assert_eq!(chain.set_color_space(26), Err(Error::INVALID_ARGUMENT));
    assert_eq!(
        chain.set_hdr_metadata(1, &[0; 27]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(chain.set_hdr_metadata(1, &[0; 28]), Err(Error::UNSUPPORTED));
    assert_eq!(chain.set_hdr_metadata(0, &[]), Ok(()));
    assert_eq!(chain.desc().color_space(), 0);
    assert_eq!(
        ready(chain.present1(&mut renderer, 0, 0, parameters)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0x200)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(chain.present_count(), 0);
    assert_eq!(chain.current_back_buffer_index(), 0);
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(PresentStatus::Presented)
    );
    assert_eq!(chain.current_back_buffer_index(), 1);
    let mut sequential = create(&mut renderer, SwapEffect::FlipSequential, Output::Headless);
    assert_eq!(
        ready(sequential.present1(&mut renderer, 0, 0, parameters)),
        Ok(PresentStatus::Presented)
    );
}

#[test]
fn indexed_chain_preserves_each_queue_and_state_across_failed_presents_and_resize() {
    use crate::direct3d::d3d12::{Devices, QueueType, ResourceState, Transition};
    use crate::dxgi::PRESENT_DO_NOT_WAIT;
    let mut renderer = Cpu::default();
    let factory = Factory::new(vec![AdapterDesc::new(3)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let devices = Devices::default();
    let device = devices.create(7, adapter.clone(), &renderer).unwrap();
    let other = devices.create(8, adapter.clone(), &renderer).unwrap();
    let first = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let second = device
        .create_command_queue(QueueType::Direct, 0, 1)
        .unwrap();
    let copy = device.create_command_queue(QueueType::Copy, 0, 0).unwrap();
    let foreign = other.create_command_queue(QueueType::Direct, 0, 0).unwrap();
    let desc = SwapChainDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Abgr8888,
        buffer_count: 3,
        effect: SwapEffect::FlipDiscard,
        output: Output::Window {
            handle: 19,
            extent: [2; 2],
        },
    };
    assert!(matches!(
        ready(factory.create_swap_chain_for_queue(&copy, &mut renderer, desc)),
        Err(Error::INVALID_CALL)
    ));
    let mut chain =
        ready(factory.create_swap_chain_for_queue(&first, &mut renderer, desc)).unwrap();
    let slots = [first.clone(), second.clone(), first.clone()];
    let request = ResizeBuffers {
        width: 2,
        height: 2,
        ..resize()
    };
    ready(chain.resize_buffers1(&mut renderer, request, Some(&[0, 1, 0]), Some(&slots))).unwrap();
    assert_eq!(
        adapter
            .query_video_memory_info(7, 0, 0)
            .unwrap()
            .current_usage,
        48
    );
    let views = [0, 1, 2].map(|i| chain.get_buffer(i).unwrap());
    assert!(views.iter().all(BackBuffer::is_writable));
    for (view, queue) in views.iter().zip(&slots) {
        assert!(view.direct_queue().unwrap().same_object(queue));
    }
    let ids = views.each_ref().map(BackBuffer::storage_id);
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_TEST)),
        Ok(PresentStatus::Tested)
    );
    assert_eq!(chain.current_back_buffer_index(), 0);
    let texture = device.texture_from_back_buffer(views[0].clone()).unwrap();
    let transition = |before, after| {
        let allocator = device.create_command_allocator(QueueType::Direct).unwrap();
        let mut list = device.create_command_list(0, &allocator).unwrap();
        list.transition_texture(&texture, before, after, Transition::Full);
        list.close().unwrap();
        first.execute_command_lists(&[&list]).unwrap();
    };
    transition(ResourceState::PRESENT, ResourceState::RENDER_TARGET);
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(chain.present_count(), 0);
    transition(ResourceState::RENDER_TARGET, ResourceState::PRESENT);
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    assert_eq!(renderer.shown, [ids[0]]);
    assert!(chain.present_queue().unwrap().same_object(&second));
    let fence = device.create_fence(0, 0).unwrap();
    second.wait(&fence, 5).unwrap();
    assert_eq!(
        ready(chain.present(&mut renderer, 0, PRESENT_DO_NOT_WAIT)),
        Err(Error::WAS_STILL_DRAWING)
    );
    assert_eq!(chain.current_back_buffer_index(), 1);
    first.signal(&fence, 5).unwrap();
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    assert_eq!(fence.completed_value(), 5);
    assert_eq!(renderer.shown, [ids[0], ids[1]]);
    assert_eq!(views.each_ref().map(BackBuffer::storage_id), ids);
    assert_eq!(
        ready(chain.resize_buffers1(&mut renderer, request, None, None)),
        Err(Error::INVALID_CALL)
    );
    drop(views);
    drop(texture);
    for invalid in [foreign, copy] {
        let queues = [first.clone(), invalid, second.clone()];
        assert_eq!(
            ready(chain.resize_buffers1(&mut renderer, request, None, Some(&queues))),
            Err(Error::INVALID_CALL)
        );
    }
    assert_eq!(
        ready(chain.resize_buffers1(&mut renderer, request, Some(&[1; 2]), None)),
        Err(Error::INVALID_CALL)
    );
    renderer.failure = Some(RenderError::OutOfMemory);
    assert_eq!(
        ready(chain.resize_buffers1(&mut renderer, request, None, None)),
        Err(Error::OUT_OF_MEMORY)
    );
    assert_eq!(chain.current_back_buffer_index(), 2);
    assert_eq!(chain.get_buffer(2).unwrap().storage_id(), ids[2]);
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    assert_eq!(renderer.shown, ids);
    ready(chain.resize_buffers1(&mut renderer, request, None, None)).unwrap();
    assert_eq!(chain.current_back_buffer_index(), 0);
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    assert!(chain.present_queue().unwrap().same_object(&first));
    let mut ordinary = create(&mut renderer, SwapEffect::FlipSequential, Output::Headless);
    assert_eq!(
        ready(ordinary.resize_buffers1(&mut renderer, request, None, None)),
        Err(Error::INVALID_CALL)
    );
    ready(ordinary.resize_buffers(&mut renderer, request)).unwrap();
}

#[test]
fn signal_after_present_covers_the_original_slot_only() {
    use crate::direct3d::d3d12::{Devices, QueueType};
    let mut renderer = Cpu::default();
    let factory = Factory::new(vec![AdapterDesc::new(3)]).unwrap();
    let device = Devices::default()
        .create(1, factory.enum_adapter(0).unwrap(), &renderer)
        .unwrap();
    let first = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let next = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    let mut chain = ready(factory.create_swap_chain_for_queue(
        &first,
        &mut renderer,
        SwapChainDesc {
            width: 2,
            height: 2,
            buffer_count: 2,
            effect: SwapEffect::FlipSequential,
            format: PixelFormat::Abgr8888,
            output: Output::Headless,
        },
    ))
    .unwrap();
    ready(chain.resize_buffers1(
        &mut renderer,
        ResizeBuffers {
            width: 2,
            height: 2,
            buffer_count: 2,
            format: None,
        },
        None,
        Some(&[first.clone(), next.clone()]),
    ))
    .unwrap();
    let retirement = BlitCompletion::default();
    renderer.receipt = Some(retirement.clone());
    ready(chain.present(&mut renderer, 0, 0)).unwrap();
    let frame = device.create_fence(0, 0).unwrap();
    let peer = device.create_fence(0, 0).unwrap();
    first.signal(&frame, 1).unwrap();
    next.signal(&peer, 1).unwrap();
    device.submit(&mut renderer).unwrap();
    assert_eq!(peer.completed_value(), 1);
    assert_eq!(frame.completed_value(), 0);
    retirement.complete();
    assert_eq!(frame.completed_value(), 1);
    assert_eq!(chain.offscreen_frame().unwrap().unwrap().serial(), 1);
}
