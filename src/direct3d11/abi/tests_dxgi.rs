use super::*;
use crate::graphics::Rect;
use std::cell::Cell;

fn address(guest: &Guest, offset: usize) -> u64 {
    let end = offset + memory::pointer_bytes(guest);
    let mut bytes = [0; 8];
    bytes[..end - offset].copy_from_slice(&guest.memory[offset..end]);
    u64::from_le_bytes(bytes)
}

fn store_words<const N: usize>(guest: &mut Guest, offset: usize, data: [u32; N]) -> u64 {
    data.into_iter().enumerate().for_each(|(index, word)| {
        guest.store(offset + index * 4, &word.to_le_bytes());
    });
    guest.base + offset as u64
}

pub(super) struct TestDc(pub Rc<Cell<u32>>);

impl DxgiDc for TestDc {
    fn handle(&self) -> u64 {
        117
    }

    fn close(self: Box<Self>, data: &mut [u8]) -> Result<Option<Rect>> {
        data[4..8].fill(42);
        Ok(Some(Rect {
            left: 1,
            top: 0,
            right: 2,
            bottom: 1,
        }))
    }
}

impl Drop for TestDc {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn dxgi_surface_creation_maps_and_unmaps_through_both_guest_layouts() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let out = host.base + 24;
        let device_out = host.base + 8;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::DxgiDevice,
            )
            .unwrap();
        let dxgi = address(&host, 8);
        let desc = store_words(&mut host, 48, [2, 2, 89, 1, 0]);
        let invalid_out = host.base + 1020;
        assert_eq!(
            ready(process.invoke(
                &mut host,
                &mut backend,
                dxgi,
                8,
                &[desc, 2, 2, 0, invalid_out]
            )),
            Err(POINTER)
        );
        assert_eq!(process.entries.len(), 1);
        ready(process.invoke(&mut host, &mut backend, dxgi, 8, &[desc, 2, 2, 0, out])).unwrap();
        let surface = address(&host, 24);
        let another = address(&host, 24 + memory::pointer_bytes(&host));
        assert_ne!(surface, another);
        assert!(
            host.interface(surface)
                .unwrap()
                .interface()
                .derives(Interface::DxgiSurface)
        );
        let mapped = host.base + 96;
        ready(process.invoke(&mut host, &mut backend, surface, 9, &[mapped, 2])).unwrap();
        let pointer = memory::pointer_bytes(&host);
        assert_eq!(
            u32::from_le_bytes(host.memory[96..100].try_into().unwrap()),
            8
        );
        assert_eq!(address(&host, 96 + pointer), host.base + 896);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 9, &[mapped, 2])),
            Err(Error::INVALID_CALL)
        );
        host.memory[896..912].fill(19);
        ready(process.invoke(&mut host, &mut backend, surface, 10, &[])).unwrap();
        assert!(!host.mapped);
        ready(process.invoke(&mut host, &mut backend, surface, 9, &[mapped, 1])).unwrap();
        assert_eq!(&host.memory[896..912], &[19; 16]);
        ready(process.invoke(&mut host, &mut backend, surface, 10, &[])).unwrap();
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 10, &[])),
            Err(Error::INVALID_CALL)
        );
    }
}

#[test]
fn dxgi_gdi_lease_keeps_access_exclusive_and_publishes_tracked_damage() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut host, mut backend) = (Guest::new(width), Backend);
        let closed = Rc::new(Cell::new(0));
        let factory = factory();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &backend);
        let mut process = Process::new(factory);
        let device_out = host.base + 8;
        let texture_out = host.base + 24;
        let surface_out = host.base + 32;
        let dc_out = host.base + 40;
        process
            .output(
                &mut host,
                device_out,
                Object::Device(device),
                Interface::Device,
            )
            .unwrap();
        let device = address(&host, 8);
        let desc = store_words(&mut host, 96, [2, 2, 1, 1, 87, 1, 0, 0, 0x20, 0, 0x200]);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, device, 5, &[desc, 0, texture_out])),
            Err(dxgi::Error::UNSUPPORTED.into())
        );
        host.gdi = Some(closed.clone());
        ready(process.invoke(&mut host, &mut backend, device, 5, &[desc, 0, texture_out])).unwrap();
        let texture = address(&host, 24);
        let Object::Texture2D(native) = process.get(&host, texture, Interface::Texture2D).unwrap()
        else {
            unreachable!()
        };
        native.image().replace_bytes(&[7; 16]).unwrap();
        let iid = host.store(160, &Interface::DxgiSurface1.iid());
        ready(process.invoke(&mut host, &mut backend, texture, 0, &[iid, surface_out])).unwrap();
        let surface = address(&host, 32);
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 12, &[0])),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(&mut host, &mut backend, surface, 11, &[0, dc_out])).unwrap();
        assert_eq!(address(&host, 40), 117);
        assert!(native.image().leased());
        assert_eq!(
            ready(process.invoke(&mut host, &mut backend, surface, 11, &[0, dc_out])),
            Err(Error::INVALID_CALL)
        );
        ready(process.invoke(&mut host, &mut backend, surface, 12, &[0])).unwrap();
        assert_eq!(closed.get(), 1);
        assert!(!native.image().leased());
        assert_eq!(
            native.image().try_read(|v| v.to_vec()).unwrap(),
            [7; 4]
                .into_iter()
                .chain([42; 4])
                .chain([7; 8])
                .collect::<Vec<_>>()
        );
        ready(process.invoke(&mut host, &mut backend, surface, 11, &[1, dc_out])).unwrap();
        ready(process.invoke(&mut host, &mut backend, surface, 12, &[0])).unwrap();
        assert_eq!(closed.get(), 2);
        assert_eq!(
            native.image().try_read(|v| v.to_vec()).unwrap(),
            [0; 4]
                .into_iter()
                .chain([42; 4])
                .chain([0; 8])
                .collect::<Vec<_>>()
        );
    }
}
