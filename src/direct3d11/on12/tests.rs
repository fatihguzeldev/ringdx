use super::*;
use crate::{
    dxgi,
    graphics::{Clear, DeviceLoss, Draw, RenderError},
};

#[derive(Default)]
struct Backend {
    loss: DeviceLoss,
    clears: Vec<u64>,
    submissions: u32,
}

impl Renderer for Backend {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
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
