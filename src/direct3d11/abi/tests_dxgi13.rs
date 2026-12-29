use super::*;
use crate::{
    dxgi::SwapChainTarget,
    graphics::{BlitCompletion, PixelFormat},
};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Broker {
    pub(super) debug: bool,
    pub(super) target: Rc<()>,
    pub(super) published: usize,
    pub(super) queued: Vec<std::rc::Weak<(dxgi::NotificationTarget, bool)>>,
    pub(super) debug_factory: Option<dxgi::Factory>,
    pub(super) event: Option<dxgi::FrameLatencyEvent>,
}

fn frame(host: &mut Guest, words: [u64; 4]) -> Frame {
    match host.pointer_width() {
        PointerWidth::Bits64 => Frame::X64 {
            stack_pointer: host.base + 512,
            integer: words,
            xmm_low_word: [0; 4],
        },
        PointerWidth::Bits32 => {
            let data = words.map(|value| u32::try_from(value).unwrap().to_le_bytes());
            let address = host.store(516, data.as_flattened());
            Frame::X86 {
                stack_pointer: (address - 4) as u32,
            }
        }
    }
}

#[test]
fn factory_debug_flags_are_validated_and_retained_at_both_guest_widths() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = Backend;
        let mut process =
            Process::new(dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap());
        let iid = host.store(32, &Interface::DxgiFactory3.iid());
        let output = host.base + 16;
        let stack_bytes = if width == PointerWidth::Bits32 { 12 } else { 0 };
        for (flags, expected) in [
            (2, Error::INVALID_ARGUMENT.0),
            (1, Error::SDK_COMPONENT_MISSING.0),
        ] {
            let frame = frame(&mut host, [flags, iid, output, 0]);
            let result = ready(process.invoke_export(
                &mut host,
                &mut renderer,
                Export::CreateDxgiFactory2,
                frame,
            ))
            .unwrap();
            assert_eq!(
                result,
                Completion {
                    value: ReturnValue::HResult(expected),
                    x86_stack_argument_bytes: stack_bytes
                }
            );
            assert_eq!(memory::pointer(&host, output), Ok(0));
        }
        let known = host.store(80, &[0xda; 16]);
        for (installed, flags, request, code) in [
            (false, 0, known, NO_INTERFACE.0),
            (true, 0, iid, NO_INTERFACE.0),
            (true, 1, known, Error::INVALID_ARGUMENT.0),
            (true, 0, known, 0),
        ] {
            host.dxgi13.debug = installed;
            let call = frame(&mut host, [flags, request, output, 0]);
            let result = ready(process.invoke_export(
                &mut host,
                &mut renderer,
                Export::DxgiGetDebugInterface1,
                call,
            ))
            .unwrap();
            assert_eq!(result.value, ReturnValue::HResult(code));
            assert_eq!(result.x86_stack_argument_bytes, stack_bytes);
            assert_eq!(
                memory::pointer(&host, output),
                Ok(if code == 0 { host.base + 800 } else { 0 })
            );
        }
        let export = frame(&mut host, [1, iid, output, 0]);
        let result = ready(process.invoke_export(
            &mut host,
            &mut renderer,
            Export::CreateDxgiFactory2,
            export,
        ))
        .unwrap();
        assert_eq!(
            result,
            Completion {
                value: ReturnValue::HResult(0),
                x86_stack_argument_bytes: stack_bytes
            }
        );
        let factory = memory::pointer(&host, output).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, factory, 25, &[])),
            Ok(1)
        );
        assert_eq!(host.dxgi13.debug_factory.unwrap().creation_flags(), 1);
    }
}

#[test]
fn waitable_handle_preserves_pointer_width_and_crop_is_generation_scoped() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = Backend;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let chain = ready(CreatedSwapChain::create(
            &factory,
            &mut renderer,
            device,
            dxgi::SwapChainDesc {
                width: 4,
                height: 4,
                format: PixelFormat::Abgr8888,
                buffer_count: 3,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Headless,
            },
            dxgi::SwapChainDetails {
                flags: 0x40,
                target: SwapChainTarget::Composition,
                alpha_mode: 3,
                ..Default::default()
            },
        ))
        .unwrap();
        let chain = Rc::new(RefCell::new(swap_chain::Chain::Immediate(chain)));
        let mut process = Process::new(factory);
        let output = host.base + 16;
        process
            .output(
                &mut host,
                output,
                Object::SwapChain(chain.clone()),
                Interface::DxgiSwapChain2,
            )
            .unwrap();
        let guest_chain = memory::pointer(&host, output).unwrap();
        let event_call = frame(&mut host, [guest_chain, 0, 0, 0]);
        let result = ready(process.invoke_frame(&mut host, &mut renderer, 33, event_call)).unwrap();
        assert_eq!(
            result,
            Completion {
                value: ReturnValue::Pointer(host.base + 712),
                x86_stack_argument_bytes: if width == PointerWidth::Bits32 { 4 } else { 0 },
            }
        );
        let event = host.dxgi13.event.take().unwrap();
        assert!(event.same_object(chain.borrow().dxgi().frame_latency_event().unwrap()));
        assert_eq!(ready(event.wait()), Ok(()));

        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, guest_chain, 29, &[2, 3])),
            Ok(0)
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, guest_chain, 29, &[0, 3])),
            Err(Error::INVALID_ARGUMENT)
        );
        let mut chain = chain.borrow_mut();
        assert_eq!(chain.dxgi().source_size(), Ok([2, 3]));
        let transform = [0.5, 0.0, 0.0, 2.0, 4.0, -1.0];
        chain.dxgi_mut().set_matrix_transform(transform).unwrap();
        assert_eq!(
            chain
                .dxgi_mut()
                .set_matrix_transform([1.0, 1.0, 0.0, 1.0, 0.0, 0.0]),
            Err(dxgi::Error::INVALID_ARGUMENT)
        );
        assert_eq!(chain.dxgi().matrix_transform(), Ok(transform));
        ready(chain.dxgi_mut().resize_buffers(
            &mut renderer,
            dxgi::ResizeBuffers {
                width: 5,
                height: 6,
                format: None,
                buffer_count: 3,
            },
        ))
        .unwrap();
        assert_eq!(chain.dxgi().source_size(), Ok([5, 6]));
        assert_eq!(chain.dxgi().matrix_transform(), Ok(transform));
        assert_eq!(ready(event.wait()), Ok(()));
    }
}

#[derive(Default)]
struct TrimBackend {
    loss: crate::graphics::DeviceLoss,
    shown: u32,
    submissions: Cell<u32>,
    cleanup: Cell<u32>,
    pending: BlitCompletion,
}
impl Renderer for TrimBackend {
    fn device_loss(&self) -> Option<crate::graphics::DeviceLoss> {
        Some(self.loss.clone())
    }
    fn with_present_window<T>(
        &mut self,
        _: u64,
        _: u64,
        present: impl FnOnce(&mut Self) -> std::result::Result<T, RenderError>,
    ) -> std::result::Result<T, RenderError> {
        present(self)
    }
    fn preload(&mut self, _: &crate::graphics::Image) -> std::result::Result<(), RenderError> {
        Ok(())
    }
    fn present_image(
        &mut self,
        _: &crate::graphics::Image,
    ) -> std::result::Result<(), RenderError> {
        self.shown += 1;
        Ok(())
    }
    fn submit_pending(&mut self) -> std::result::Result<(), RenderError> {
        self.submissions.set(self.submissions.get() + 1);
        Ok(())
    }
    fn trim_resources(&mut self) -> std::result::Result<(), RenderError> {
        self.cleanup.set(self.cleanup.get() + 1);
        Ok(())
    }
    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        Ok(Some(self.pending.clone()))
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn copy_rect(
        &mut self,
        _: &crate::graphics::Image,
        _: crate::graphics::Rect,
        _: &crate::graphics::Image,
        _: u32,
        _: u32,
    ) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

// CloseHandle is a host operation. Drop only the guest table entry, while the
// chain and any submitted frame continue to own their event and receipts.
fn close_guest_handle(host: &mut Guest, handle: u64) -> bool {
    handle == host.base + 712 && host.dxgi13.event.take().is_some()
}

#[test]
fn closing_the_guest_latency_handle_preserves_present_across_hide_resize_and_loss() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = TrimBackend::default();
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
        let chain = ready(CreatedSwapChain::create(
            &factory,
            &mut renderer,
            device,
            dxgi::SwapChainDesc {
                width: 4,
                height: 4,
                format: PixelFormat::Abgr8888,
                buffer_count: 3,
                effect: dxgi::SwapEffect::FlipSequential,
                output: dxgi::Output::Window {
                    handle: 412,
                    extent: [4, 4],
                },
            },
            dxgi::SwapChainDetails {
                flags: 0x40,
                versioned: true,
                ..Default::default()
            },
        ))
        .unwrap();
        let chain = Rc::new(RefCell::new(swap_chain::Chain::Immediate(chain)));
        let mut process = Process::new(factory);
        let output = host.base + 16;
        process
            .output(
                &mut host,
                output,
                Object::SwapChain(chain),
                Interface::DxgiSwapChain2,
            )
            .unwrap();
        let guest_chain = memory::pointer(&host, output).unwrap();
        let acquire = |host: &mut Guest, process: &mut Process, renderer: &mut TrimBackend| {
            let call = frame(host, [guest_chain, 0, 0, 0]);
            let result = ready(process.invoke_frame(host, renderer, 33, call)).unwrap();
            let ReturnValue::Pointer(handle) = result.value else {
                panic!("missing wait handle")
            };
            assert_eq!(handle, host.base + 712);
            handle
        };
        let handle = acquire(&mut host, &mut process, &mut renderer);
        assert_eq!(ready(host.dxgi13.event.as_ref().unwrap().wait()), Ok(()));
        assert!(!close_guest_handle(&mut host, handle + 8));
        assert!(close_guest_handle(&mut host, handle));
        assert!(!close_guest_handle(&mut host, handle));
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, guest_chain, 8, &[0, 0])),
            Ok(0)
        );
        assert_eq!(renderer.shown, 1);

        // Minimize the window while the previous flip is pending. Unlike
        // blt chains, flip chains continue to present when not visible.
        host.resizable_window = Some([0, 0]);
        let first = renderer.pending.clone();
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        {
            let mut next =
                std::pin::pin!(process.invoke(&mut host, &mut renderer, guest_chain, 8, &[0, 0]));
            assert!(next.as_mut().poll(&mut context).is_pending());
            first.complete();
            assert_eq!(next.poll(&mut context), std::task::Poll::Ready(Ok(0)));
        }
        assert_eq!(renderer.shown, 2);
        host.resizable_window = Some([4, 4]);
        for extent in [8, 6, 4] {
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut renderer,
                    guest_chain,
                    13,
                    &[3, extent, extent, 0, 0x40]
                )),
                Ok(0)
            );
        }
        let handle = acquire(&mut host, &mut process, &mut renderer);
        let event = host.dxgi13.event.as_ref().unwrap().clone();
        assert_eq!(ready(event.wait()), Ok(()));
        renderer.pending = BlitCompletion::default();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, guest_chain, 8, &[0, 0])),
            Ok(0)
        );
        let mut wait = std::pin::pin!(event.wait());
        assert!(wait.as_mut().poll(&mut context).is_pending());
        renderer.loss.report();
        assert_eq!(
            wait.poll(&mut context),
            std::task::Poll::Ready(Err(dxgi::Error::DEVICE_REMOVED))
        );
        assert!(close_guest_handle(&mut host, handle));
        renderer.pending.complete();
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, guest_chain, 8, &[0, 0])),
            Err(Error::DEVICE_REMOVED)
        );
        assert_eq!(ready(event.wait()), Err(dxgi::Error::DEVICE_REMOVED));
    }
}

#[test]
fn trim_flushes_before_coalescing_without_waiting_for_the_queue() {
    let mut renderer = TrimBackend::default();
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
    let device = dxgi::Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    device.trim(&mut renderer).unwrap();
    device.trim(&mut renderer).unwrap();
    assert_eq!((renderer.submissions.get(), renderer.cleanup.get()), (2, 1));
    renderer.pending.complete();
    renderer.pending = BlitCompletion::default();
    device.trim(&mut renderer).unwrap();
    assert_eq!((renderer.submissions.get(), renderer.cleanup.get()), (3, 2));
}

#[test]
fn generic_flip_retains_the_broker_surface_without_a_backend_owner() {
    struct Target(Rc<Cell<bool>>);
    impl dxgi::CoreWindowLease for Target {
        fn window(&self) -> u64 {
            1753
        }
    }
    impl Drop for Target {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
    let mut renderer = TrimBackend::default();
    let device = dxgi::Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let desc = dxgi::SwapChainDesc {
        width: 4,
        height: 4,
        format: PixelFormat::Abgr8888,
        buffer_count: 2,
        effect: dxgi::SwapEffect::FlipSequential,
        output: dxgi::Output::Window {
            handle: 1753,
            extent: [4, 4],
        },
    };
    let mut chain = ready(factory.create_swap_chain(&device, &mut renderer, desc)).unwrap();
    let retired = Rc::new(Cell::new(false));
    chain.retain_core_window(Box::new(Target(retired.clone())));
    assert_eq!(
        ready(chain.present(&mut renderer, 0, 0)),
        Ok(dxgi::PresentStatus::Presented)
    );
    drop(chain);
    assert!(!retired.get());
    renderer.pending.complete();
    ready(factory.create_swap_chain(&device, &mut renderer, desc)).unwrap();
    assert!(retired.get());
}

#[test]
fn overlay_probe_validates_device_format_and_output_before_clearing_flags() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut renderer = WindowBackend::default();
        let monitor = dxgi::MonitorDesc {
            adapter_luid: 7,
            handle: 14,
            device_name: [0; 32],
            desktop_rect: [0, 0, 64, 64],
            attached_to_desktop: true,
            rotation: 1,
        };
        let topology = |outputs| {
            vec![
                dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(7), outputs),
                dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(8), vec![]),
            ]
        };
        let registry = dxgi::AdapterRegistry::new(topology(vec![monitor])).unwrap();
        let factory = registry.create_factory();
        let adapter = factory.adapter_with_luid(7).unwrap();
        let foreign = factory.adapter_with_luid(8).unwrap();
        let output = adapter.enum_output(0).unwrap();
        let mut process = Process::new(factory);
        let slot = host.base + 16;
        let mut publish = |object, interface| {
            process.output(&mut host, slot, object, interface).unwrap();
            memory::pointer(&host, slot).unwrap()
        };
        let screen = publish(Object::Monitor(output), Interface::DxgiOutput6);
        let local = publish(
            Object::Device(Device::new(adapter, &renderer)),
            Interface::Device,
        );
        let other = publish(
            Object::Device(Device::new(foreign, &renderer)),
            Interface::Device,
        );
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, screen, 23, &[])),
            Ok(0)
        );
        let flags = host.store(64, &[0xab; 4]);
        for (color, device) in [(100, local), (0, other)] {
            assert_eq!(
                ready(process.invoke(
                    &mut host,
                    &mut renderer,
                    screen,
                    25,
                    &[28, color, device, flags]
                )),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(memory::read::<4>(&host, flags), Ok([0xab; 4]));
        }
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, screen, 28, &[0])),
            Err(POINTER)
        );
        ready(process.invoke(&mut host, &mut renderer, screen, 28, &[flags])).unwrap();
        assert_eq!(memory::read::<4>(&host, flags), Ok([0; 4]));
        let mut check = |format, device, valid| {
            let flags = host.store(64, &[0xab; 4]);
            let result = ready(process.invoke(
                &mut host,
                &mut renderer,
                screen,
                24,
                &[format, device, flags],
            ));
            if valid {
                assert_eq!(result, Ok(0));
                assert_eq!(memory::read::<4>(&host, flags), Ok([0; 4]));
            } else {
                assert_eq!(result, Err(Error::INVALID_ARGUMENT));
                assert_eq!(memory::read::<4>(&host, flags), Ok([0xab; 4]));
            }
        };
        check(28, local, true);
        check(0, local, false);
        check(28, other, false);
        registry.publish(topology(vec![])).unwrap();
        check(28, local, false);
        assert_eq!(
            ready(process.invoke(&mut host, &mut renderer, screen, 28, &[flags])),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(memory::read::<4>(&host, flags), Ok([0xab; 4]));
    }
}

#[test]
fn media_reports_retired_intervals_in_host_ticks_without_custom_duration_support() {
    use crate::graphics::Image;
    struct Surface;
    impl dxgi::CoreWindowLease for Surface {
        fn window(&self) -> u64 {
            412
        }
    }
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for decode in [false, true] {
            let mut host = Guest::new(width);
            let mut renderer = WindowBackend::default();
            let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
            let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
            let (object, interface) = if decode {
                let device = device.dxgi_device().clone();
                let buffers = dxgi::DecodeBuffers::new(
                    device.clone(),
                    vec![dxgi::DecodedFrame {
                        luma: Image::new(4, 4, PixelFormat::R8Unorm).unwrap(),
                        chroma: Image::new(2, 2, PixelFormat::Rg8Unorm).unwrap(),
                        chroma_siting: [0.0, 0.5],
                    }],
                )
                .unwrap();
                let chain = dxgi::DecodeSwapChain::new(
                    &factory,
                    device,
                    &mut renderer,
                    buffers,
                    Box::new(Surface),
                    None,
                    0,
                )
                .unwrap();
                (
                    Object::DecodeSwapChain(Rc::new(RefCell::new(Some(chain)))),
                    Interface::DxgiDecodeSwapChain,
                )
            } else {
                let chain = ready(CreatedSwapChain::create(
                    &factory,
                    &mut renderer,
                    device,
                    dxgi::SwapChainDesc {
                        width: 4,
                        height: 4,
                        format: PixelFormat::Abgr8888,
                        buffer_count: 2,
                        effect: dxgi::SwapEffect::FlipSequential,
                        output: dxgi::Output::Window {
                            handle: 412,
                            extent: [4, 4],
                        },
                    },
                    dxgi::SwapChainDetails::default(),
                ))
                .unwrap();
                (
                    Object::SwapChain(Rc::new(RefCell::new(swap_chain::Chain::Immediate(chain)))),
                    Interface::DxgiSwapChain,
                )
            };
            let mut process = Process::new(factory);
            let slot = host.base + 16;
            process.output(&mut host, slot, object, interface).unwrap();
            let chain = memory::pointer(&host, slot).unwrap();
            let iid = host.store(32, &Interface::DxgiSwapChainMedia.iid());
            ready(process.invoke(&mut host, &mut renderer, chain, 0, &[iid, slot])).unwrap();
            let media = memory::pointer(&host, slot).unwrap();
            let stats = host.store(64, &[0xcc; 40]);
            assert_eq!(
                ready(process.invoke(&mut host, &mut renderer, media, 3, &[stats])),
                Err(dxgi::Error::FRAME_STATISTICS_DISJOINT.into())
            );
            assert_eq!(memory::read::<40>(&host, stats), Ok([0xcc; 40]));
            for (count, interval, refresh) in [(1u32, 1, 1u32), (2, 3, 4)] {
                let bounds = host.store(128, &[0xff; 8]);
                assert_eq!(
                    ready(process.invoke(&mut host, &mut renderer, media, 4, &[166_667])),
                    Err(Error::UNSUPPORTED)
                );
                assert_eq!(
                    ready(process.invoke(
                        &mut host,
                        &mut renderer,
                        media,
                        5,
                        &[166_667, bounds, bounds + 4]
                    )),
                    Ok(0)
                );
                assert_eq!(memory::read::<8>(&host, bounds), Ok([0; 8]));
                assert_eq!(
                    ready(process.invoke(&mut host, &mut renderer, media, 4, &[0])),
                    Ok(0)
                );
                let result = if decode {
                    ready(process.invoke(&mut host, &mut renderer, chain, 3, &[0, interval, 0]))
                } else {
                    ready(process.invoke(&mut host, &mut renderer, chain, 8, &[interval, 0]))
                };
                assert_eq!(result, Ok(0));
                assert_eq!(
                    ready(process.invoke(&mut host, &mut renderer, media, 3, &[stats])),
                    Ok(0)
                );
                let mut expected = [0u8; 40];
                expected[..12].copy_from_slice(
                    [count, refresh, refresh]
                        .map(u32::to_le_bytes)
                        .as_flattened(),
                );
                let qpc = 5_000_000_000u64 + u64::from(refresh) * 200_000;
                expected[16..24].copy_from_slice(&qpc.to_le_bytes());
                assert_eq!(memory::read::<40>(&host, stats), Ok(expected));
            }
        }
    }
}
