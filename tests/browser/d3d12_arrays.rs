// End-to-end guest descriptor tables, including a volatile entry written only
// after Close. No test-only entry points into the shader or D3D12 internals.
async fn verify_large_srvs(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            Result as GuestResult,
            abi::{BufferMapping12, Host, Interface, InterfaceRef, Process, Write},
        },
        graphics::PointerWidth,
    };
    use std::{cell::RefCell, rc::Rc};
    struct Data(RefCell<Vec<u8>>);
    impl d3d12::BufferLease for Data {
        fn read(&self, start: u32, dst: &mut [u8]) -> d3d12::Result<()> {
            dst.copy_from_slice(&self.0.borrow()[start as usize..][..dst.len()]);
            Ok(())
        }
        fn write(&self, start: u32, src: &[u8]) -> d3d12::Result<()> {
            self.0.borrow_mut()[start as usize..][..src.len()].copy_from_slice(src);
            Ok(())
        }
    }
    struct Guest {
        host: super::FeatureLevelGuest,
        src: Rc<Data>,
        result: Rc<Data>,
    }
    impl Host for Guest {
        fn pointer_width(&self) -> PointerWidth {
            self.host.width
        }
        fn validate_read(&self, ptr: u64, n: usize) -> GuestResult<()> {
            self.host.validate_read(ptr, n)
        }
        fn validate_write(&self, ptr: u64, n: usize) -> GuestResult<()> {
            self.host.validate_write(ptr, n)
        }
        fn read(&self, ptr: u64, dst: &mut [u8]) -> GuestResult<()> {
            self.host.read(ptr, dst)
        }
        fn interface(&self, ptr: u64) -> GuestResult<InterfaceRef> {
            self.host.interface(ptr)
        }
        fn publish(&mut self, writes: &[Write<'_>]) -> GuestResult<()> {
            self.host.publish(writes)
        }
        fn d3d12_buffer_mapping(&mut self, _: u32, writable: bool) -> GuestResult<BufferMapping12> {
            Ok(BufferMapping12 {
                address: 1536,
                lease: if writable {
                    self.src.clone()
                } else {
                    self.result.clone()
                },
            })
        }
    }
    for (raw, multiple) in [(false, false), (true, false), (false, true)] {
        let before = renderer.statistics().readbacks;
        let mut h = Guest {
            host: super::FeatureLevelGuest {
                width: PointerWidth::Bits64,
                memory: [0; 2048],
                interfaces: vec![],
                window: None,
            },
            src: Rc::new(Data(RefCell::new(
                bytemuck::cast_slice::<u32, u8>(&[11, 12, 21, 22, 31, 32, 41, 42]).to_vec(),
            ))),
            result: Rc::new(Data(RefCell::new(vec![0; 96]))),
        };
        let mut p = Process::new(Factory::new(vec![AdapterDesc::new(51)]).map_err(js)?);
        p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
        let dev = h.host.pointer(64).map_err(js)?;
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, renderer, $obj, $slot, $args)
                    .await
                    .map_err(stage(concat!(
                        "large SRV ",
                        stringify!($obj),
                        " slot ",
                        stringify!($slot)
                    )))?
            };
        }
        macro_rules! create {
            ($iid:ident,$slot:expr,$($args:expr),*) => {{
                h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
                call!(dev,$slot,&[$($args,)*80,64]);
                h.host.pointer(64).map_err(js)?
            }}
        }
        let n = if raw { u32::MAX } else { 1_000_000 };
        // RTS0 1.0 contains a table at t17,space5 and a root UAV at u0.
        h.host.words(
            128,
            &[
                u32::from_le_bytes(*b"DXBC"),
                0,
                0,
                0,
                0,
                1,
                128,
                1,
                36,
                u32::from_le_bytes(*b"RTS0"),
                84,
                1,
                2,
                24,
                0,
                0,
                0,
                0,
                0,
                48,
                4,
                0,
                56,
                1,
                64,
                0,
                0,
                0,
                n,
                17,
                5,
                0,
            ],
        );
        let root = create!(RootSignature12, 16, 0, 128, 128);
        let shader = modern_shader_bytes::compute_large_srv_array(raw, n);
        h.host.memory[768..768 + shader.len()].copy_from_slice(&shader);
        h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice::<u64, u8>(&[
            root,
            768,
            shader.len() as u64,
        ]));
        let pso = create!(PipelineState12, 11, 256);
        h.host.words(320, &[2]);
        let q = create!(CommandQueue12, 8, 320);
        let alloc = create!(CommandAllocator12, 9, 2);
        let list = create!(GraphicsCommandList12, 12, 0, 2, alloc, pso);
        h.host.words(352, &[0, 1_000_000, 1, 0]);
        let heap = create!(DescriptorHeap12, 14, 352);
        let step = call!(dev, 15, &[0]);
        call!(heap, 9, &[64]);
        let cpu = h.host.pointer(64).map_err(js)?;
        call!(heap, 10, &[64]);
        let gpu = h.host.pointer(64).map_err(js)?;
        h.host.words(384, &[2]);
        h.host
            .words(416, &[1, 0, 0, 0, 32, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
        let src = create!(Resource12, 27, 384, 0, 416, 0xac3, 0);
        call!(src, 8, &[0, 32, 64]);
        call!(src, 9, &[0, 0]);
        h.host.words(384, &[1]);
        let second = if multiple {
            // Populate bytes 8..24 on the GPU, before the same list reads
            // them in reverse element order through distant descriptors.
            let second = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
            call!(list, 15, &[second, 8, src, 0, 16]);
            h.host.memory[520..528].copy_from_slice(&second.to_le_bytes());
            h.host.words(528, &[u32::MAX, 0x400, 0x40]);
            call!(list, 26, &[1, 512]);
            second
        } else {
            src
        };
        h.host.words(432, &[96]);
        h.host.words(464, &[4]);
        let dst = create!(Resource12, 27, 384, 0, 416, 8, 0);
        h.host.words(384, &[3]);
        h.host.words(464, &[0]);
        let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
        h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
        call!(list, 28, &[1, 480]);
        call!(list, 29, &[root]);
        call!(list, 31, &[0, gpu]);
        let address = call!(dst, 11, &[]);
        call!(list, 41, &[1, address]);
        call!(list, 14, &[1, 1, 1]);
        h.host.memory[520..528].copy_from_slice(&dst.to_le_bytes());
        h.host.words(528, &[u32::MAX, 8, 0x800]);
        call!(list, 26, &[1, 512]);
        call!(list, 15, &[result, 0, dst, 0, 96]);
        call!(list, 9, &[]);
        for (slot, element) in [(0, 0), (127, 1), (128, 2), (999_998, 0), (999_999, 3)] {
            let (buffer, element) = match slot {
                999_998 => (0, 0),
                127 if multiple => (second, 2),
                999_999 if multiple => (second, 1),
                _ => (src, element),
            };
            let (format, stride, words) = if raw { (39, 0, 2) } else { (0, 8, 1) };
            h.host.words(
                560,
                &[
                    format,
                    1,
                    0x1688,
                    0,
                    element * words,
                    0,
                    words,
                    stride,
                    u32::from(raw),
                ],
            );
            call!(dev, 18, &[buffer, 560, cpu + slot * step]);
        }
        h.host.memory[608..616].copy_from_slice(&list.to_le_bytes());
        call!(q, 10, &[1, 608]);
        call!(result, 8, &[0, 0, 64]);
        let mut expected: [u32; 24] = [
            11, 12, 0, 0, 21, 22, 0, 0, 31, 32, 0, 0, 0, 0, 0, 0, 41, 42, 0, 0, 31, 32, 0, 0,
        ];
        if multiple {
            expected[16..18].copy_from_slice(&[11, 12]);
        }
        if h.result.0.borrow().as_slice() != bytemuck::cast_slice::<u32, u8>(&expected)
            || renderer.statistics().readbacks != before + 1
        {
            return Err(js(format!(
                "Large descriptor table raw={raw} multiple={multiple} returned {:?}",
                h.result.0.borrow()
            )));
        }
        call!(result, 9, &[0, 0]);
    }
    Ok(())
}
