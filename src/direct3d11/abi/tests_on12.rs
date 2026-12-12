use super::super::d3d12::Object as Native;
use super::*;
use crate::direct3d::d3d12::ResourceState as S;
use crate::graphics::PixelFormat;

#[test]
fn on12_exports_and_revisions_share_parent_and_backing_identities() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let output = host.base + 64;
        let dev_iid = host.store(96, &Interface::Device12.iid());
        let queue_iid = host.store(128, &Interface::CommandQueue12.iid());
        let desc = host.store(176, &[0; 16]);
        let on12_iid = host.store(208, &Interface::On12_2.iid());
        let tex_iid = host.store(240, &Interface::Texture2D.iid());
        let native_iid = host.store(256, &Interface::Resource12.iid());
        let flags = host.store(272, &[0; 16]);
        process
            .bind_d3d12_device(&mut host, &Backend, 0, output)
            .unwrap();
        let native = memory::pointer(&host, output).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut host, &mut Backend, $o, $s, $a))
            };
        }
        call!(native, 8, &[desc, queue_iid, output]).unwrap();
        let queue = memory::pointer(&host, output).unwrap();
        let queues = host.store(304, &queue.to_le_bytes());
        let f = frame(
            &mut host,
            800,
            &[native, 0, 0, 0, queues, 1, 0, output, 0, 0],
            None,
        );
        let completion =
            ready(process.invoke_export(&mut host, &mut Backend, Export::D3D11On12CreateDevice, f))
                .unwrap();
        assert_eq!(completion.value, ReturnValue::HResult(Error::UNSUPPORTED.0));
        assert_eq!(memory::pointer(&host, output).unwrap(), queue);
        process
            .bind_d3d11_on12_device(&mut host, &Backend, native, &[queue], 1, output)
            .unwrap();
        let wrapper = memory::pointer(&host, output).unwrap();
        call!(wrapper, 0, &[on12_iid, output]).unwrap();
        let on12 = memory::pointer(&host, output).unwrap();
        assert_eq!(
            host.interface(wrapper).unwrap().id,
            host.interface(on12).unwrap().id
        );
        call!(on12, 6, &[dev_iid, output]).unwrap();
        assert_eq!(
            host.interface(memory::pointer(&host, output).unwrap())
                .unwrap(),
            host.interface(native).unwrap()
        );
        let Object::D3d12(Native::Device(device)) =
            process.get(&host, native, Interface::Device12).unwrap()
        else {
            unreachable!()
        };
        let texture = device
            .create_render_target(4, 4, PixelFormat::Abgr8888, S::COMMON)
            .unwrap();
        process
            .output(
                &mut host,
                output,
                Object::D3d12(Native::Texture(texture.clone())),
                Interface::Resource12,
            )
            .unwrap();
        let resource = memory::pointer(&host, output).unwrap();
        assert_eq!(
            call!(on12, 3, &[resource, flags, 4, 0, dev_iid, output]),
            Err(NO_INTERFACE)
        );
        assert_eq!(texture.state(), S::COMMON);
        assert_eq!(call!(on12, 3, &[resource, flags, 4, 0, tex_iid, 0]), Ok(1));
        assert_eq!(texture.state(), S::COMMON);
        call!(on12, 3, &[resource, flags, 4, 0, tex_iid, output]).unwrap();
        let tex = memory::pointer(&host, output).unwrap();
        assert_eq!(texture.state(), S::RENDER_TARGET);
        let textures = host.store(320, &tex.to_le_bytes());
        call!(on12, 5, &[textures, 1]).unwrap();
        call!(on12, 7, &[tex, queue, native_iid, output]).unwrap();
        assert_eq!(
            host.interface(memory::pointer(&host, output).unwrap())
                .unwrap(),
            host.interface(resource).unwrap()
        );
        assert!(call!(on12, 8, &[tex, 1, 0, 0]).is_err());
        call!(on12, 8, &[tex, 0, 0, 0]).unwrap();
        call!(on12, 4, &[0, 0]).unwrap();
    }
}
