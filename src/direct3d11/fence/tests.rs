use super::*;
use crate::graphics::{Clear, DeviceLoss, Draw, RenderError};
use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Backend {
    loss: DeviceLoss,
    checkpoints: Vec<BlitCompletion>,
}

impl Renderer for Backend {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }

    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        let completion = BlitCompletion::default();
        self.checkpoints.push(completion.clone());
        Ok(Some(completion))
    }

    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn device(backend: &Backend, process: u64) -> Device {
    let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(9)])
        .unwrap()
        .enum_adapter(0)
        .unwrap();
    Device::new_for_process(adapter, backend, process).unwrap()
}

#[test]
fn waits_latch_only_at_the_head_and_retire_signals_in_order() {
    let mut backend = Backend::default();
    let first = device(&backend, 1);
    let context = first.immediate_context();
    let second =
        Device::new_for_process(first.dxgi_device().adapter().clone(), &backend, 1).unwrap();
    let producer = second.immediate_context();
    let broker = FenceBroker::default();
    let gate = first.create_fence(0, 1).unwrap();
    let handle = gate.create_shared_handle(&broker, GENERIC_ALL).unwrap();
    let opened = second.open_shared_fence(&broker, handle.token()).unwrap();
    assert!(!opened.same_object(&gate));
    assert!(opened.device().same_object(&second));
    assert_eq!(context.wait(&opened, 0), Err(Error::INVALID_ARGUMENT));
    assert_eq!(
        producer.signal(&mut backend, &gate, 4),
        Err(Error::INVALID_ARGUMENT)
    );
    let signal = first.create_fence(11, 0).unwrap();
    let high = (1u64 << 54) + 6;
    context.wait(&signal, 11).unwrap();
    assert!(backend.checkpoints.is_empty());
    context.wait(&gate, high).unwrap();
    context.wait(&signal, 12).unwrap();
    context.signal(&mut backend, &signal, high + 1).unwrap();
    assert_eq!(context.flush(&mut backend), Err(Error::WAS_STILL_DRAWING));
    let mut pending = pin!(context.wait_ready());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(pending.as_mut().poll(&mut cx).is_pending());
    backend.checkpoints[0].complete();
    assert_eq!(signal.completed_value(), 11);
    signal.1.signal(12).unwrap();
    signal.1.signal(2).unwrap();
    producer.signal(&mut backend, &opened, high).unwrap();
    drop(opened);
    drop(handle);
    assert_eq!(gate.completed_value(), 0);
    backend.checkpoints[1].complete();
    assert_eq!(gate.completed_value(), high);
    assert_eq!(signal.completed_value(), 2);
    assert!(pending.as_mut().poll(&mut cx).is_pending());
    signal.1.signal(12).unwrap();
    assert_eq!(pending.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
    assert_eq!(signal.completed_value(), high + 1);
    context.flush(&mut backend).unwrap();
}

#[test]
fn process_backend_and_loss_are_checked_even_for_already_satisfied_waits() {
    let mut backend = Backend::default();
    let first = device(&backend, 1);
    let context = first.immediate_context();
    let unscoped = Device::new(first.dxgi_device().adapter().clone(), &backend);
    assert!(matches!(
        unscoped.create_fence(0, 1),
        Err(Error(0x8007_0005))
    ));
    assert_eq!(unscoped.create_fence(8, 0).unwrap().completed_value(), 8);
    let fence = first.create_fence(u64::MAX, 1).unwrap();
    let broker = FenceBroker::default();
    assert!(fence.create_shared_handle(&broker, 0).is_err());
    let handle = fence.create_shared_handle(&broker, GENERIC_ALL).unwrap();
    assert!(
        Device::new_for_process(first.dxgi_device().adapter().clone(), &backend, 2)
            .unwrap()
            .open_shared_fence(&broker, handle.token())
            .is_err()
    );
    assert!(
        Device::new_for_process(
            first.dxgi_device().adapter().clone(),
            &Backend::default(),
            1
        )
        .unwrap()
        .open_shared_fence(&broker, handle.token())
        .is_err()
    );
    assert!(
        device(&backend, 1)
            .open_shared_fence(&broker, handle.token())
            .is_err()
    );
    context.wait(&fence, u64::MAX).unwrap();
    context.signal(&mut backend, &fence, 2).unwrap();
    backend.checkpoints[0].complete();
    assert_eq!(fence.completed_value(), 2);
    context.wait(&fence, 5).unwrap();
    let mut waiting = pin!(context.wait_ready());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(waiting.as_mut().poll(&mut cx).is_pending());
    backend.loss.report();
    assert_eq!(
        waiting.as_mut().poll(&mut cx),
        Poll::Ready(Err(Error::DEVICE_REMOVED))
    );
    assert_eq!(context.wait(&fence, 0), Err(Error::DEVICE_REMOVED));
    assert_eq!(fence.completed_value(), u64::MAX);
}

#[test]
fn accepted_signals_survive_the_last_immediate_device_reference() {
    let mut backend = Backend::default();
    let producer = device(&backend, 1);
    let broker = FenceBroker::default();
    let (input, output) = {
        let first =
            Device::new_for_process(producer.dxgi_device().adapter().clone(), &backend, 1).unwrap();
        let context = first.immediate_context();
        let share = |fence: &Fence| {
            let handle = fence.create_shared_handle(&broker, GENERIC_ALL).unwrap();
            producer.open_shared_fence(&broker, handle.token()).unwrap()
        };
        let gate = first.create_fence(0, 1).unwrap();
        let done = first.create_fence(0, 1).unwrap();
        context.wait(&gate, 7).unwrap();
        context.signal(&mut backend, &done, 23).unwrap();
        (share(&gate), share(&done))
    };
    backend.checkpoints[0].complete();
    assert_eq!(output.completed_value(), 0);
    producer
        .immediate_context()
        .signal(&mut backend, &input, 7)
        .unwrap();
    backend.checkpoints[1].complete();
    assert_eq!(output.completed_value(), 23);
}
