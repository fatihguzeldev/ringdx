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
    use modern_shader_bytes::ArrayInput::{Raw, Structured, Uint};
    for (input, multiple, raster) in [
        (Structured, false, false),
        (Raw, false, false),
        (Structured, true, false),
        (Raw, true, true),
        (Uint, false, false),
        (Uint, true, false),
    ] {
        let before = renderer.statistics().readbacks;
        let mut source = vec![11u32, 12, 21, 22, 31, 32, 41, 42];
        // Keep the same 8-byte spacing across both layouts. The packed
        // R16G16 view must not expose the unused word in each pair.
        let packed = input == Uint && multiple;
        let mapped = multiple && input != Raw;
        if packed {
            for pair in source.chunks_exact_mut(2) {
                pair[0] |= pair[1] << 16;
                pair[1] = 0xdead_beef;
            }
        }
        if raster {
            source.extend([-1f32, -1., -1., 3., 3., -1.].map(f32::to_bits));
        }
        let src_size = source.len() as u32 * 4;
        let dst_size = if raster { 24u32 } else { 96 };
        let mut h = Guest {
            host: super::FeatureLevelGuest {
                width: PointerWidth::Bits64,
                memory: [0; 2048],
                interfaces: vec![],
                window: None,
            },
            src: Rc::new(Data(RefCell::new(
                bytemuck::cast_slice::<u32, u8>(&source).to_vec(),
            ))),
            result: Rc::new(Data(RefCell::new(vec![0; dst_size as usize]))),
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
        let n = if input == Structured {
            1_000_000
        } else {
            u32::MAX
        };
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
        let pso = if raster {
            let (vs, ps) = modern_shader_bytes::graphics_large_srv_arrays();
            h.host.memory[960..960 + vs.len()].copy_from_slice(&vs);
            h.host.memory[1376..1376 + ps.len()].copy_from_slice(&ps);
            // x64 D3D12_GRAPHICS_PIPELINE_STATE_DESC, no vertex stream.
            h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice::<u64, u8>(&[
                root,
                960,
                vs.len() as u64,
                1376,
                ps.len() as u64,
            ]));
            h.host.words(256 + 164, &[15]);
            h.host.words(256 + 448, &[u32::MAX, 3, 1]);
            h.host.words(256 + 476, &[1]);
            h.host.words(256 + 572, &[3, 1, 28]);
            h.host.words(256 + 616, &[1]);
            let pso = create!(PipelineState12, 10, 256);
            h.host.memory[256..960].fill(0);
            pso
        } else {
            let shader = modern_shader_bytes::compute_large_srv_array(input, n);
            h.host.memory[768..768 + shader.len()].copy_from_slice(&shader);
            h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice::<u64, u8>(&[
                root,
                768,
                shader.len() as u64,
            ]));
            create!(PipelineState12, 11, 256)
        };
        let kind = if raster { 0 } else { 2 };
        h.host.words(320, &[kind]);
        let q = create!(CommandQueue12, 8, 320);
        let alloc = create!(CommandAllocator12, 9, u64::from(kind));
        let list = create!(GraphicsCommandList12, 12, 0, u64::from(kind), alloc, pso);
        h.host.words(352, &[0, 1_000_000, 1, 0]);
        let heap = create!(DescriptorHeap12, 14, 352);
        let step = call!(dev, 15, &[0]);
        call!(heap, 9, &[64]);
        let cpu = h.host.pointer(64).map_err(js)?;
        call!(heap, 10, &[64]);
        let gpu = h.host.pointer(64).map_err(js)?;
        h.host.words(384, &[2]);
        h.host.words(
            416,
            &[1, 0, 0, 0, src_size, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0],
        );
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
            h.host
                .words(528, &[u32::MAX, 0x400, if raster { 0xc0 } else { 0x40 }]);
            call!(list, 26, &[1, 512]);
            second
        } else {
            src
        };
        h.host.words(432, &[dst_size]);
        h.host.words(464, &[if raster { 1 } else { 4 }]);
        let output = if raster { 4u32 } else { 8 };
        let dst = create!(Resource12, 27, 384, 0, 416, u64::from(output), 0);
        h.host.words(384, &[3]);
        h.host.words(464, &[0]);
        let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
        h.host.memory[480..488].copy_from_slice(&heap.to_le_bytes());
        call!(list, 28, &[1, 480]);
        if raster {
            h.host.words(640, &[2, 1, 0, 0]);
            let rtvs = create!(DescriptorHeap12, 14, 640);
            call!(rtvs, 9, &[664]);
            let rtv = h.host.pointer(664).map_err(js)?;
            h.host.words(672, &[28, 1, 0, 0, 6, 0]);
            call!(dev, 20, &[dst, 672, rtv]);
            h.host
                .words(704, &[0f32, 0., 6., 1., 0., 1.].map(f32::to_bits));
            h.host.words(728, &[0, 0, 6, 1]);
            call!(list, 30, &[root]);
            call!(list, 32, &[0, gpu]);
            call!(list, 46, &[1, 664, 1, 0]);
            call!(list, 20, &[4]);
            call!(list, 21, &[1, 704]);
            call!(list, 22, &[1, 728]);
            call!(list, 12, &[3, 1, 0, 0]);
        } else {
            call!(list, 29, &[root]);
            call!(list, 31, &[0, gpu]);
            let address = call!(dst, 11, &[]);
            call!(list, 41, &[1, address]);
            call!(list, 14, &[1, 1, 1]);
        }
        h.host.memory[520..528].copy_from_slice(&dst.to_le_bytes());
        h.host.words(528, &[u32::MAX, output, 0x800]);
        call!(list, 26, &[1, 512]);
        call!(list, 15, &[result, 0, dst, 0, u64::from(dst_size)]);
        call!(list, 9, &[]);
        let colors = [(0, 0), (127, 1), (128, 2), (999_998, 0), (999_999, 3)];
        let positions = [(255, 4), (256, 5), (257, 6)];
        for (slot, element) in colors
            .into_iter()
            .chain(positions.into_iter().filter(|_| raster))
        {
            let (buffer, element) = match slot {
                999_998 => (0, 0),
                127 if multiple => (second, 2),
                999_999 if multiple => (second, 1),
                _ => (src, element),
            };
            let (format, stride, count, step_elements) = match input {
                Raw => (39, 0, 2, 2),
                Structured => (0, 8, 1, 1),
                Uint if packed => (36, 0, 1, 2),
                Uint => (17, 0, 1, 1),
            };
            h.host.words(
                560,
                &[
                    format,
                    1,
                    if mapped { 0x1a81 } else { 0x1688 },
                    0,
                    element * step_elements,
                    0,
                    count,
                    stride,
                    u32::from(input == Raw),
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
        if input == Uint || mapped {
            // Mapped views swap R/G and force alpha. A null view still
            // returns zero in every lane, including the forced component.
            for lane in [0, 1, 2, 4, 5] {
                if mapped {
                    expected.swap(lane * 4, lane * 4 + 1);
                }
                expected[lane * 4 + 3] = 1;
            }
        }
        if !raster {
            // BUFINFO returns byte lengths for raw views, element counts
            // otherwise, and zero for the null view selected by thread 3.
            for lane in [0, 1, 2, 4, 5] {
                expected[lane * 4 + 2] = if input == Raw { 8 } else { 1 };
            }
        }
        let pixels = expected.map(|x| x as u8);
        let bytes = if raster {
            pixels.as_slice()
        } else {
            bytemuck::cast_slice(&expected)
        };
        if h.result.0.borrow().as_slice() != bytes || renderer.statistics().readbacks != before + 1
        {
            return Err(js(format!(
                "Large descriptor table input={input:?} multiple={multiple} raster={raster} returned {:?}",
                h.result.0.borrow()
            )));
        }
        call!(result, 9, &[0, 0]);
    }
    Ok(())
}
