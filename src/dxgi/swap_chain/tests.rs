use super::*;
use crate::dxgi::AdapterDesc;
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
