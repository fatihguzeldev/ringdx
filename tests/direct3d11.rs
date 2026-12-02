use ringdx::{
    direct3d11::{Device, Error},
    dxgi::{AdapterDesc, Factory},
    graphics::{Clear, DeviceLoss, Draw, RenderError, Renderer},
};

#[derive(Default)]
struct TestRenderer {
    loss: DeviceLoss,
    submissions: usize,
    remove_on_submit: bool,
}

impl Renderer for TestRenderer {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }
    fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn submit_pending(&mut self) -> Result<(), RenderError> {
        self.submissions += 1;
        if self.remove_on_submit {
            return Err(RenderError::DeviceLost);
        }
        Ok(())
    }
}

#[test]
fn immediate_context_keeps_its_device_and_object_identity() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let context = device.immediate_context();
    assert!(context.same_object(&device.immediate_context()));
    assert!(!context.same_object(&sibling.immediate_context()));
    assert!(context.device().same_object(&device));
    drop(device);
    assert!(context.same_object(&context.device().immediate_context()));
    context.flush(&mut queue).unwrap();
    assert_eq!(queue.submissions, 1);
}

#[test]
fn flushing_rejects_a_foreign_or_removed_backend_without_submitting() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let mut foreign = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    assert_eq!(context.flush(&mut foreign), Err(Error::INVALID_CALL));
    assert_eq!(foreign.submissions, 0);
    queue.loss.report();
    assert_eq!(context.flush(&mut queue), Err(Error::DEVICE_REMOVED));
    assert_eq!(queue.submissions, 0);
}

#[test]
fn a_backend_removal_result_stays_visible_on_the_device() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer {
        remove_on_submit: true,
        ..Default::default()
    };
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let result = device.immediate_context().flush(&mut queue);
    assert_eq!(result, Err(Error::DEVICE_REMOVED));
    queue.remove_on_submit = false;
    assert_eq!(
        device.immediate_context().flush(&mut queue),
        Err(Error::DEVICE_REMOVED)
    );
    assert_eq!(queue.submissions, 1);
}
