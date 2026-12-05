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
                    bind: BufferBind::VERTEX,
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

#[test]
fn default_buffer_map_obeys_declared_access_and_reuses_the_allocation() {
    use crate::direct3d11::queries::FEATURE_D3D11_OPTIONS1;

    let mut host = Guest::new(PointerWidth::Bits64);
    let mut backend = Backend;
    let factory = factory();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
    let mut options = [0; 16];
    device
        .check_feature_support(FEATURE_D3D11_OPTIONS1, &mut options)
        .unwrap();
    assert_eq!(&options[12..], &1u32.to_le_bytes());
    let mut process = Process::new(factory);
    let device_out = host.base + 64;
    let buffer_out = host.base + 80;
    let context_out = host.base + 96;
    let desc = host.store(
        112,
        &[16u32, 0, BufferBind::SHADER_RESOURCE.0, 0x30000, 0, 0]
            .map(u32::to_le_bytes)
            .concat(),
    );
    let mapped = host.base + 192;
    process
        .output(
            &mut host,
            device_out,
            Object::Device(device),
            Interface::Device,
        )
        .unwrap();
    let device = memory::pointer(&host, device_out).unwrap();
    ready(process.invoke(&mut host, &mut backend, device, 40, &[context_out])).unwrap();
    let context = memory::pointer(&host, context_out).unwrap();
    ready(process.invoke(&mut host, &mut backend, device, 3, &[desc, 0, buffer_out])).unwrap();
    let buffer = memory::pointer(&host, buffer_out).unwrap();
    ready(process.invoke(&mut host, &mut backend, buffer, 10, &[buffer_out + 128])).unwrap();
    assert_eq!(
        memory::read::<24>(&host, buffer_out + 128).unwrap(),
        memory::read::<24>(&host, desc).unwrap()
    );
    assert_eq!(
        ready(process.invoke(
            &mut host,
            &mut backend,
            context,
            14,
            &[buffer, 0, 4, 0, mapped]
        )),
        Err(Error::INVALID_ARGUMENT)
    );
    ready(process.invoke(
        &mut host,
        &mut backend,
        context,
        14,
        &[buffer, 0, 3, 0, mapped],
    ))
    .unwrap();
    let data = memory::pointer(&host, mapped).unwrap();
    memory::bytes(&mut host, data + 4, &[17, 19, 23, 29]).unwrap();
    ready(process.invoke(&mut host, &mut backend, context, 15, &[buffer, 0])).unwrap();
    ready(process.invoke(
        &mut host,
        &mut backend,
        context,
        14,
        &[buffer, 0, 1, 0, mapped],
    ))
    .unwrap();
    let data = memory::pointer(&host, mapped).unwrap();
    assert_eq!(
        memory::read::<16>(&host, data).unwrap(),
        [0, 0, 0, 0, 17, 19, 23, 29, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    ready(process.invoke(&mut host, &mut backend, context, 15, &[buffer, 0])).unwrap();
}
