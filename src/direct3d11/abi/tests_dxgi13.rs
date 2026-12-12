use super::*;
use crate::{
    dxgi::SwapChainTarget,
    graphics::{BlitCompletion, PixelFormat},
};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Broker {
    pub(super) debug: bool,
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
        host.dxgi13.debug = true;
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
    submissions: Cell<u32>,
    cleanup: Cell<u32>,
    pending: BlitCompletion,
}
impl Renderer for TrimBackend {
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
