use super::*;
use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage, ConstantStage};

#[test]
fn device1_and_context1_keep_identity_and_project_all_stage_ranges() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let backend = &mut Backend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), backend);
        let mut process = Process::new(factory);
        let first = host.base + 64;
        let second = host.base + 80;
        let third = host.base + 96;
        let offsets = host.base + 128;
        let counts = host.base + 144;
        process
            .output(
                &mut host,
                first,
                Object::Device(device.clone()),
                Interface::Device,
            )
            .unwrap();
        let base_device = memory::pointer(&host, first).unwrap();
        let iid = host.store(160, &Interface::Device1.iid());
        ready(process.invoke(&mut host, backend, base_device, 0, &[iid, second])).unwrap();
        let device1 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(base_device).unwrap().id,
            host.interface(device1).unwrap().id
        );
        ready(process.invoke(&mut host, backend, base_device, 40, &[first])).unwrap();
        ready(process.invoke(&mut host, backend, device1, 43, &[second])).unwrap();
        let base_context = memory::pointer(&host, first).unwrap();
        let context1 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(base_context).unwrap().id,
            host.interface(context1).unwrap().id
        );
        assert_eq!(
            host.interface(context1).unwrap().interface(),
            Interface::DeviceContext1
        );
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: 65_792,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .unwrap();
        process
            .output(&mut host, first, Object::Buffer(buffer), Interface::Buffer)
            .unwrap();
        let guest_buffer = memory::pointer(&host, first).unwrap();
        for (stage, index) in [
            (ConstantStage::Vertex, 0),
            (ConstantStage::Hull, 1),
            (ConstantStage::Domain, 2),
            (ConstantStage::Geometry, 3),
            (ConstantStage::Pixel, 4),
            (ConstantStage::Compute, 5),
        ] {
            let first_constant = 4096 + 16 * index;
            host.store(128, &first_constant.to_le_bytes());
            host.store(144, &16u32.to_le_bytes());
            ready(process.invoke(
                &mut host,
                backend,
                context1,
                119 + index,
                &[3, 1, first, offsets, counts],
            ))
            .unwrap();
            let (bound, range) = device
                .immediate_context()
                .constant_buffer_range(stage, 3)
                .unwrap();
            assert!(bound.same_object(&process.buffer(&host, guest_buffer).unwrap().unwrap()));
            assert_eq!(range, [first_constant, 16]);
            ready(process.invoke(
                &mut host,
                backend,
                context1,
                125 + index,
                &[3, 1, third, offsets, counts],
            ))
            .unwrap();
            assert_eq!(memory::pointer(&host, third).unwrap(), guest_buffer);
            assert_eq!(
                memory::read::<4>(&host, offsets).unwrap(),
                first_constant.to_le_bytes()
            );
            assert_eq!(
                memory::read::<4>(&host, counts).unwrap(),
                16u32.to_le_bytes()
            );
        }
        host.store(144, &4097u32.to_le_bytes());
        assert_eq!(
            ready(process.invoke(
                &mut host,
                backend,
                context1,
                119,
                &[3, 1, first, offsets, counts]
            )),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            device
                .immediate_context()
                .constant_buffer_range(ConstantStage::Vertex, 3)
                .unwrap()
                .1,
            [4096, 16]
        );
        ready(process.invoke(&mut host, backend, base_context, 7, &[3, 1, first])).unwrap();
        assert_eq!(
            device
                .immediate_context()
                .constant_buffer_range(ConstantStage::Vertex, 3)
                .unwrap()
                .1,
            [0, 4096]
        );
        ready(process.invoke(&mut host, backend, context1, 119, &[3, 1, 0, 0, 0])).unwrap();
        assert!(
            device
                .immediate_context()
                .constant_buffer_range(ConstantStage::Vertex, 3)
                .is_none()
        );
    }
}
