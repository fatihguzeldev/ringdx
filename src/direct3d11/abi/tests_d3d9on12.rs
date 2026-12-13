use super::*;
use crate::direct3d::programmed::{
    self as nine,
    com::{ObjectId, Objects},
};

impl D3d9Host for Guest {
    fn d3d9_reference(&self, address: u64) -> Result<ObjectId> {
        self.legacy.get(&address).copied().ok_or(POINTER)
    }
    fn publish_d3d9(&mut self, output: Option<u64>, object: Option<ObjectId>) -> Result<u64> {
        let pointer = object.map_or(0, |id| {
            let p = self
                .legacy
                .iter()
                .find_map(|(&p, &v)| (v == id).then_some(p))
                .unwrap_or(self.base + 0xc00 + 16 * self.legacy.len() as u64);
            self.legacy.insert(p, id);
            p
        });
        if let Some(a) = output {
            let range = self.range(a, memory::pointer_bytes(self))?;
            let bytes = range.len();
            self.memory[range].copy_from_slice(&pointer.to_le_bytes()[..bytes]);
        }
        Ok(pointer)
    }
}

#[test]
fn both_create_exports_and_bridge_slots_share_the_existing_object_tables() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut g = Guest::new(width);
        let mut p = Process::new(dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap());
        let mut legacy = Objects::new(p.process_id());
        let n = memory::pointer_bytes(&g);
        let out = g.base + 64;
        let dev_iid = g.store(96, &Interface::Device12.iid());
        let queue_iid = g.store(128, &Interface::CommandQueue12.iid());
        let resource_iid = g.store(144, &Interface::Resource12.iid());
        let desc = g.store(192, &[0; 16]);
        p.bind_d3d12_device(&mut g, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&g, out).unwrap();
        ready(p.invoke(&mut g, &mut Backend, dev, 8, &[desc, queue_iid, out])).unwrap();
        let queue = memory::pointer(&g, out).unwrap();
        let records = g.store(300, &1u32.to_le_bytes());
        g.store(300 + n, &dev.to_le_bytes()[..n]);
        g.store(300 + 2 * n, &queue.to_le_bytes()[..n]);
        g.store(300 + 3 * n, &queue.to_le_bytes()[..n]);
        g.store(300 + 4 * n, &1u32.to_le_bytes());
        macro_rules! export {
            ($ex:expr,$sdk:expr) => {{
                let f = frame(&mut g, 800, &[$sdk, records, 1, out], None);
                p.invoke_d3d9on12_export(&mut g, &Backend, &mut legacy, Default::default(), $ex, f)
                    .unwrap()
                    .value
            }};
        }
        let invalid = ReturnValue::HResult(nine::Error::INVALID_CALL.0);
        assert_eq!(export!(false, 32), ReturnValue::Pointer(0));
        assert_eq!(
            export!(true, 31),
            ReturnValue::HResult(nine::Error::NOT_AVAILABLE.0)
        );
        assert_eq!(export!(true, 32), invalid);
        assert_eq!(memory::pointer(&g, out).unwrap(), 0);
        g.store(300 + 3 * n, &[0; 8][..n]);
        assert_eq!(export!(true, 32), ReturnValue::HResult(0));
        let factory = g.d3d9_reference(memory::pointer(&g, out).unwrap()).unwrap();
        let mut bytes = [0u8; 68];
        bytes[8] = 21;
        bytes[24] = 1;
        let hwnd = if n == 4 { 28 } else { 32 };
        bytes[hwnd] = 12;
        bytes[hwnd + n] = 1;
        let creation = nine::DeviceCreation {
            adapter: 0,
            behavior: 0x40,
            device_type: 1,
            focus_window: 13,
        };
        let device = legacy
            .create_device(factory, 9, creation, width, &mut bytes, [16, 16], None)
            .unwrap();
        let bridge = legacy
            .query_interface(device, &nine::com::Interface::Device9On12.iid())
            .unwrap();
        let receiver = g.publish_d3d9(None, Some(bridge)).unwrap();
        let back = legacy.device_back_buffer(device, 0, 0).unwrap();
        let resource = g.publish_d3d9(None, Some(back)).unwrap();
        macro_rules! invoke {
            ($slot:expr,$args:expr) => {{
                let f = frame(&mut g, 800, $args, None);
                p.invoke_d3d9on12_frame(&mut g, &mut Backend, &mut legacy, $slot, f)
                    .unwrap()
                    .value
            }};
        }
        let ok = ReturnValue::HResult(0);
        assert_eq!(invoke!(3, &[receiver, dev_iid, out]), ok);
        assert_eq!(
            g.interface(dev),
            g.interface(memory::pointer(&g, out).unwrap())
        );
        let unwrap = &[receiver, resource, queue, resource_iid, out];
        assert_eq!(invoke!(4, unwrap), ok);
        let first = g.interface(memory::pointer(&g, out).unwrap()).unwrap();
        assert_eq!(first.interface, Interface::Resource12_2);
        assert_eq!(invoke!(5, &[receiver, resource, 1, 0, 0]), invalid);
        assert_eq!(invoke!(4, unwrap), invalid);
        assert_eq!(invoke!(5, &[receiver, resource, 0, 0, 0]), ok);
        assert_eq!(invoke!(4, unwrap), ok);
        assert_eq!(g.interface(memory::pointer(&g, out).unwrap()), Ok(first));
        assert_eq!(invoke!(5, &[receiver, resource, 0, 0, 0]), ok);
    }
}
