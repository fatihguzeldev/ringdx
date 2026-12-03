use super::*;
use crate::{
    dxgi,
    graphics::{BlitCompletion, Clear, DeviceLoss, Draw, PointerWidth, RenderError},
};
use std::{
    future::Future,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    task::{Context, Poll, Waker},
};

struct Guest(Arc<dyn Fn() + Send + Sync>);

impl Host for Guest {
    fn pointer_width(&self) -> PointerWidth {
        PointerWidth::Bits32
    }

    fn validate_read(&self, _: u64, _: usize) -> Result<()> {
        unreachable!()
    }

    fn validate_write(&self, _: u64, _: usize) -> Result<()> {
        unreachable!()
    }

    fn read(&self, _: u64, _: &mut [u8]) -> Result<()> {
        unreachable!()
    }

    fn interface(&self, _: u64) -> Result<super::super::InterfaceRef> {
        unreachable!()
    }

    fn publish(&mut self, _: &[super::super::Write<'_>]) -> Result<()> {
        unreachable!()
    }

    fn dxgi_retain_queue_event(&self, handle: u64) -> Result<Arc<dyn Fn() + Send + Sync>> {
        assert_eq!(handle, 42);
        Ok(self.0.clone())
    }
}

#[derive(Default)]
struct Backend {
    receipt: BlitCompletion,
    loss: DeviceLoss,
}

impl Renderer for Backend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }

    fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
        Ok(Some(self.receipt.clone()))
    }
}

fn signal(count: &Arc<AtomicU32>) -> Arc<dyn Fn() + Send + Sync> {
    let count = count.clone();
    Arc::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
    })
}

#[test]
fn enqueue_event_coalesces_by_receipt_and_retained_handle_generation() {
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    let mut backend = Backend::default();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter, &backend);
    let mut process = Process::new(factory);
    let first = Arc::new(AtomicU32::new(0));
    let second = Arc::new(AtomicU32::new(0));
    let mut guest = Guest(signal(&first));
    let mut enqueue = |guest: &mut Guest, backend: &mut Backend, handle: u64| {
        let arguments = [handle];
        let call =
            process.dxgi_device2_call(guest, backend, &device, 16, Arguments::new(&arguments));
        match pin!(call).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => panic!("EnqueueSetEvent must return without parking the guest"),
        }
    };

    assert_eq!(
        enqueue(&mut guest, &mut backend, 0),
        Err(Error::INVALID_ARGUMENT)
    );
    for _ in 0..2 {
        assert_eq!(enqueue(&mut guest, &mut backend, 42), Ok(0));
    }
    guest.0 = signal(&second);
    assert_eq!(enqueue(&mut guest, &mut backend, 42), Ok(0));
    assert_eq!(second.load(Ordering::Relaxed), 0);

    let first_serial = std::mem::take(&mut backend.receipt);
    assert_eq!(enqueue(&mut guest, &mut backend, 42), Ok(0));
    first_serial.complete();
    assert_eq!(first.load(Ordering::Relaxed), 1);
    assert_eq!(second.load(Ordering::Relaxed), 1);

    backend.loss.report();
    backend.receipt.complete();
    assert_eq!(second.load(Ordering::Relaxed), 2);
}
