use super::*;
use crate::{
    dxgi,
    graphics::{Clear, Draw, RenderError, Renderer},
};

struct Cpu;

impl Renderer for Cpu {
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn device() -> Device {
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    Device::new(factory.enum_adapter(0).unwrap(), &Cpu)
}

#[test]
fn dynamic_map_is_exclusive_and_publishes_an_immutable_snapshot_on_unmap() {
    let device = device();
    let context = device.immediate_context();
    let dynamic = device
        .create_buffer(
            BufferDesc {
                byte_width: 4,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Dynamic,
            },
            Some(&[1, 2, 3, 4]),
        )
        .unwrap();
    let staging = device
        .create_buffer(
            BufferDesc {
                byte_width: 4,
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
            },
            None,
        )
        .unwrap();
    let previous = dynamic.1.snapshot().unwrap();

    assert!(matches!(
        context.map_buffer(&dynamic, MapMode::Read),
        Err(Error::INVALID_ARGUMENT)
    ));
    let mut write = context
        .map_buffer(&dynamic, MapMode::WriteNoOverwrite)
        .unwrap();
    write.bytes_mut().unwrap()[2] = 9;
    assert!(write.bytes().is_none());
    assert!(matches!(
        context.map_buffer(&dynamic, MapMode::WriteDiscard),
        Err(Error::INVALID_CALL)
    ));
    assert_eq!(
        context.copy_buffer(&staging, &dynamic),
        Err(Error::INVALID_CALL)
    );
    write.unmap().unwrap();
    assert_eq!(&*previous, &[1, 2, 3, 4]);
    assert_eq!(&*dynamic.1.snapshot().unwrap(), &[1, 2, 9, 4]);

    context.copy_buffer(&staging, &dynamic).unwrap();
    let read = context.map_buffer(&staging, MapMode::Read).unwrap();
    assert_eq!(read.bytes().unwrap(), &[1, 2, 9, 4]);
    read.unmap().unwrap();

    let mut discarded = context.map_buffer(&dynamic, MapMode::WriteDiscard).unwrap();
    discarded.bytes_mut().unwrap().fill(11);
    drop(discarded);
    assert_eq!(&*dynamic.1.snapshot().unwrap(), &[1, 2, 9, 4]);
}

#[test]
fn staging_copy_regions_check_bounds_and_apply_only_to_the_destination() {
    let device = device();
    let context = device.immediate_context();
    let make = |bytes, access, initial| {
        device
            .create_buffer(
                BufferDesc {
                    byte_width: bytes,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(access),
                },
                initial,
            )
            .unwrap()
    };
    let src = make(4, CpuAccess::Read, Some(&[1, 2, 3, 4]));
    let dst = make(6, CpuAccess::ReadWrite, None);
    assert_eq!(
        context.copy_buffer_region(&dst, 5, &src, 1..3),
        Err(Error::INVALID_ARGUMENT)
    );
    context.copy_buffer_region(&dst, 2, &src, 1..4).unwrap();
    let map = context.map_buffer(&dst, MapMode::ReadWrite).unwrap();
    assert_eq!(map.bytes().unwrap(), &[0, 0, 2, 3, 4, 0]);
    map.unmap().unwrap();
    assert_eq!(&*src.1.snapshot().unwrap(), &[1, 2, 3, 4]);
}
