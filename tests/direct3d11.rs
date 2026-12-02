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

#[test]
fn opening_a_legacy_texture_checks_the_backend_and_retains_its_shared_token() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let queue = TestRenderer::default();
    let foreign = TestRenderer::default();
    let legacy = d3d9::Factory::for_renderer(d3d9::SdkProfile::D3d9Ex, Default::default(), &queue);
    let desc = AdapterDesc::new(legacy.adapter_luid(0).unwrap())
        .with_legacy_id(legacy.adapter_guid(0).unwrap());
    let factory = Factory::new(vec![desc]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let foreign = Device::new(factory.enum_adapter(0).unwrap(), &foreign);
    let mut legacy_device = legacy
        .create_device(
            1,
            1,
            d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888),
        )
        .unwrap();
    let mut shared = d3d9::SharedResources::new();
    let (texture, token) = shared
        .export_texture(
            &mut legacy_device,
            d3d9::SharedTextureDesc {
                width: 2,
                height: 2,
                format: PixelFormat::Abgr8888,
                usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
            },
        )
        .unwrap();
    assert!(matches!(
        foreign.open_shared_resource(&shared, token),
        Err(Error::INVALID_CALL)
    ));

    let first = device.open_shared_resource(&shared, token).unwrap();
    drop(texture);
    let second = device.open_shared_resource(&shared, token).unwrap();
    assert!(first.same_object(&first.clone()));
    assert!(!first.same_object(&second));
    assert!(second.device().same_object(&device));
    let view = device.create_render_target_view(&second).unwrap();
    assert!(view.resource().same_object(&second));
    assert!(view.device().same_object(&device));
    drop((first, second));
    assert!(device.open_shared_resource(&shared, token).is_ok());
    drop(view);
    assert!(matches!(
        device.open_shared_resource(&shared, token),
        Err(Error::INVALID_ARGUMENT)
    ));
}
