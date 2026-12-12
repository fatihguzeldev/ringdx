use super::*;
use crate::{
    direct3d::programmed::{self as nine, PresentationParameters},
    graphics::{Clear, Draw, PixelFormat, RenderError},
};

#[derive(Default)]
struct Backend;
impl Renderer for Backend {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        Ok(())
    }
}

fn params() -> PresentationParameters {
    PresentationParameters::windowed(4, 4, PixelFormat::Argb8888)
}

fn adapters() -> dxgi::Factory {
    dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap()
}

fn explicit(session: &Session<'_>) -> Override {
    let device = session
        .devices
        .create(
            session.process,
            session.adapters.enum_adapter(0).unwrap(),
            &Backend,
        )
        .unwrap();
    Override {
        enabled: true,
        device: Some(device),
        ..Default::default()
    }
}

#[test]
fn explicit_overrides_win_without_changing_ordinary_factory_semantics() {
    let s = Session {
        adapters: &adapters(),
        devices: &d3d12::Devices::default(),
        process: 7,
    };
    let mut selected = explicit(&s);
    let device = selected.device.clone().unwrap();
    let direct = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .unwrap();
    selected.queue = Some(direct.clone());
    let create = |sdk, entries: &[Override]| {
        s.direct3d_create9_on12_ex(sdk, Default::default(), &Backend, entries)
    };
    let ordinary = create(32, &[])
        .unwrap()
        .create_device(1, 7, params())
        .unwrap();
    assert_eq!(ordinary.on12_queue().err(), Some(NO_INTERFACE));
    let fallback = Override {
        enabled: true,
        ..Default::default()
    };
    let factory = create(32, &[fallback.clone(), selected.clone()]).unwrap();
    assert_eq!(
        factory.create_device(1, 8, params()).err(),
        Some(Error::INVALID_CALL)
    );
    let mut bridge = factory.create_device(1, 7, params()).unwrap();
    assert!(bridge.get_d3d12_device().unwrap().same_object(&device));
    assert!(bridge.on12_queue().unwrap().same_object(&direct));
    bridge.reset(1, params()).unwrap();
    assert!(bridge.on12_queue().unwrap().same_object(&direct));
    let mut disabled = selected.clone();
    disabled.enabled = false;
    assert_eq!(
        create(32, &[disabled.clone(), selected.clone()]).err(),
        Some(Error::INVALID_CALL)
    );
    assert_eq!(
        create(32, &[fallback, disabled])
            .unwrap()
            .create_device(1, 7, params())
            .unwrap()
            .on12_queue()
            .err(),
        Some(NO_INTERFACE)
    );
    let classic = s
        .direct3d_create9_on12(32, Default::default(), &Backend, &[selected.clone()])
        .unwrap();
    assert_eq!(classic.version(), nine::Version::D3d9);
    assert!(
        classic
            .create_device(1, 7, params())
            .unwrap()
            .on12_queue()
            .unwrap()
            .same_object(&direct)
    );
    selected.queue = Some(device.create_command_queue(QueueType::Copy, 0, 0).unwrap());
    assert_eq!(
        create(32, &[selected.clone()]).err(),
        Some(Error::INVALID_CALL)
    );
    selected.queue = None;
    selected.node_mask = 2;
    assert_eq!(
        create(31, &[selected.clone()]).err(),
        Some(Error::NOT_AVAILABLE)
    );
    assert!(
        s.direct3d_create9_on12(32, Default::default(), &Backend, &[selected])
            .is_none()
    );
}
