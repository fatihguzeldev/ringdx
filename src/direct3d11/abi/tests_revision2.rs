use super::*;
use crate::direct3d11::{BufferBind, BufferDesc, BufferUsage};

#[test]
fn device2_preserves_context_identity_and_initializes_dense_tiling_outputs() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut backend = Backend;
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let first = host.base + 64;
        let second = host.base + 80;
        let third = host.base + 96;
        process
            .output(
                &mut host,
                first,
                Object::Device(device.clone()),
                Interface::Device,
            )
            .unwrap();
        let base = memory::pointer(&host, first).unwrap();
        let iid = host.store(112, &Interface::Device2.iid());
        ready(process.invoke(&mut host, &mut backend, base, 0, &[iid, second])).unwrap();
        let device2 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(base).unwrap().id,
            host.interface(device2).unwrap().id
        );
        ready(process.invoke(&mut host, &mut backend, base, 40, &[first])).unwrap();
        ready(process.invoke(&mut host, &mut backend, device2, 50, &[second])).unwrap();
        let context = memory::pointer(&host, first).unwrap();
        let context2 = memory::pointer(&host, second).unwrap();
        assert_eq!(
            host.interface(context).unwrap().id,
            host.interface(context2).unwrap().id
        );
        assert_eq!(
            host.interface(context2).unwrap().interface(),
            Interface::DeviceContext2
        );
        ready(process.invoke(&mut host, &mut backend, device2, 51, &[0, third])).unwrap();
        let deferred = memory::pointer(&host, third).unwrap();
        assert_ne!(
            host.interface(context2).unwrap().id,
            host.interface(deferred).unwrap().id
        );
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind(0),
                    usage: BufferUsage::Default,
                },
                None,
            )
            .unwrap();
        process
            .output(&mut host, first, Object::Buffer(buffer), Interface::Buffer)
            .unwrap();
        let buffer = memory::pointer(&host, first).unwrap();
        let outputs = host.store(160, &[255; 40]);
        ready(process.invoke(
            &mut host,
            &mut backend,
            device2,
            52,
            &[
                buffer,
                outputs,
                outputs + 4,
                outputs + 16,
                outputs + 28,
                7,
                outputs + 32,
            ],
        ))
        .unwrap();
        assert_eq!(memory::read::<32>(&host, outputs).unwrap(), [0; 32]);
        assert_eq!(memory::read::<8>(&host, outputs + 32).unwrap(), [255; 8]);
    }
}
