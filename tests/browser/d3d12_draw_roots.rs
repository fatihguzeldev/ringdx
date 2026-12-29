// Each 2x1 target pixel is covered by one white triangle. The VBV selects
// its location. Both stages multiply by the same indirect b1. A half
// channel must reach the target as a quarter, proving both loads ran.
async fn verify_draw_roots(
    renderer: &mut Renderer,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    for (cbv, storage) in [(false, false), (true, false), (false, true)] {
        let mut h = mapped_guest::Guest::new(&[0; 1024], 1536);
        let mut p = Process::new(Factory::new(vec![AdapterDesc::new(78)]).map_err(js)?);
        p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
        let dev = h.host.pointer(64).map_err(js)?;
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, renderer, $obj, $slot, $args)
                    .await
                    .map_err(stage(concat!("draw roots line ", line!())))?
            };
        }
        macro_rules! create {
            ($iid:ident,$slot:expr,$($args:expr),*) => {{
                h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
                call!(dev,$slot,&[$($args,)*80,64]);
                h.host.pointer(64).map_err(js)?
            }}
        }
        // Root signature 1.0, allow the input layout, b1 visible to both stages.
        let size = if storage {
            108
        } else if cbv {
            88
        } else {
            92
        };
        if storage {
            #[rustfmt::skip]
            h.host.words(128, &[
                u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,size,1,36,u32::from_le_bytes(*b"RTS0"),size-44,
                1,2,24,0,0,1, 3,0,48, 4,5,56, 0,0, 1,0,
            ]);
        } else {
            #[rustfmt::skip]
        h.host.words(128, &[
            u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,size,1,36,u32::from_le_bytes(*b"RTS0"),size-44,
            1,1,24,0,0,1, if cbv {2} else {1},0,36, 1,0,4,
        ]);
        }
        let root = create!(RootSignature12, 16, 0, 128, u64::from(size));
        let (vs, ps) = if storage {
            modern_shader_bytes::indirect_storage_draw()
        } else {
            (
                modern_shader_bytes::constant_vertex_shader(),
                modern_shader_bytes::constant_pixel_shader(),
            )
        };
        let shaders = [
            root,
            h.map_shader(&vs),
            vs.len() as u64,
            h.map_shader(&ps),
            ps.len() as u64,
        ];
        h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice(&shaders));
        h.host.memory[928..937].copy_from_slice(b"POSITION\0");
        h.host.memory[944..950].copy_from_slice(b"COLOR\0");
        h.host.words(960, &[928, 0, 0, 2, 0, 0, 0, 0]);
        h.host.words(992, &[944, 0, 0, 2, 0, 16, 0, 0]);
        h.host.words(256 + 164, &[15]);
        h.host.words(256 + 448, &[u32::MAX, 3, 1]);
        h.host.words(256 + 476, &[1]);
        h.host.words(256 + 552, &[960, 0, 2]);
        h.host.words(256 + 572, &[3, 1, 28]);
        h.host.words(256 + 616, &[1]);
        let pso = create!(PipelineState12, 10, 256);
        h.host.memory[256..912].fill(0);
        let queue = create!(CommandQueue12, 8, 256);
        let alloc = create!(CommandAllocator12, 9, 0);
        let list = create!(GraphicsCommandList12, 12, 0, 0, alloc, pso);

        // VBV(slot 0), root argument(parameter 0), DRAW.
        let stride = if cbv { 40 } else { 48 };
        if storage {
            h.host.words(288, &[stride, 4, 320, 0, 0, 0]);
            h.host
                .words(320, &[3, 0, 0, 0, 7, 0, 0, 0, 8, 1, 0, 0, 0, 0, 0, 0]);
        } else {
            h.host.words(288, &[stride, 3, 320, 0, 0, 0]);
            h.host.words(
                320,
                &[
                    3,
                    0,
                    0,
                    0,
                    if cbv { 6 } else { 5 },
                    0,
                    0,
                    if cbv { 0 } else { 4 },
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        let sig = create!(CommandSignature12, 41, 288, root);
        h.host.words(384, &[2]);
        h.host
            .words(416, &[1, 0, 0, 0, 1024, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
        let upload = create!(Resource12, 27, 384, 0, 416, 0xac3, 0);
        let base = call!(upload, 11, &[]);
        h.host.words(384, &[3]);
        h.host.words(432, &[1536]);
        let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
        h.host.words(384, &[1]);
        let counters = if storage {
            h.host.words(432, &[8]);
            h.host.words(464, &[4]);
            let uav = create!(Resource12, 27, 384, 0, 416, 8, 0);
            h.host.words(464, &[0]);
            Some((uav, call!(uav, 11, &[])))
        } else {
            None
        };
        h.host.words(432, &[112]);
        let args = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
        h.host
            .words(416, &[3, 0, 0, 0, 2, 0, 1, 0x10001, 28, 1, 0, 0, 1, 0]);
        let color = create!(Resource12, 27, 384, 0, 416, 4, 0);
        h.host.words(480, &[2, 1, 0, 0]);
        let heap = create!(DescriptorHeap12, 14, 480);
        call!(heap, 9, &[496]);
        let rtv = h.host.pointer(496).map_err(js)?;
        call!(dev, 20, &[color, 0, rtv]);

        // Separate aligned CBVs and separate vertex views in one upload.
        // Only the GPU can see the count and records through the args copy.
        let mut data = [0u32; 256];
        let mut records = vec![0u32, 1, 2, 0];
        let colors = if cbv {
            [[0f32, 0., 0.5, 1.], [1., 0.5, 0., 1.]]
        } else {
            [[0.5, 0., 0., 1.], [0., 0.5, 0., 1.]]
        };
        for (i, rgba) in colors.iter().enumerate() {
            let x = i as f32 - 1.;
            let triangle = [[x, -1.], [x + 0.5, 1.], [x + 1., -1.]]
                .map(|[x, y]| [x, y, 0., 1., 1., 1., 1., 1.]);
            data[i * 24..][..24].copy_from_slice(bytemuck::cast_slice(&triangle));
            let vertex = base + i as u64 * 96;
            records.extend([vertex as u32, (vertex >> 32) as u32, 96, 32]);
            if cbv || storage {
                let offset = (i + 1) * 64;
                data[offset..][..4].copy_from_slice(&rgba.map(f32::to_bits));
                let cb = base + offset as u64 * 4;
                records.extend([cb as u32, (cb >> 32) as u32]);
                if let Some((_, base)) = counters {
                    let address = base + 4 * i as u64;
                    records.extend([address as u32, (address >> 32) as u32]);
                }
            } else {
                records.extend(rgba.map(f32::to_bits));
            }
            records.extend([3, 1, 0, 0]);
        }
        data[192..][..records.len()].copy_from_slice(&records);
        h.upload(bytemuck::cast_slice(&data));
        call!(upload, 8, &[0, 32, 64]);
        call!(upload, 9, &[0, 0]);
        call!(list, 15, &[args, 0, upload, 768, 112]);
        h.host.memory[520..528].copy_from_slice(&args.to_le_bytes());
        h.host.words(528, &[u32::MAX, 0x400, 0x200]);
        call!(list, 26, &[1, 512]);
        h.host
            .words(560, &[0., 0., 2., 1., 0., 1.].map(f32::to_bits));
        h.host.words(592, &[0, 0, 2, 1]);
        h.host.words(608, &[0, 0, 0, 1f32.to_bits()]);
        call!(list, 30, &[root]);
        call!(list, 20, &[4]);
        call!(list, 21, &[1, 560]);
        call!(list, 22, &[1, 592]);
        call!(list, 46, &[1, 496, 1, 0]);
        h.host.memory[520..528].copy_from_slice(&color.to_le_bytes());
        h.host.memory[640..648].copy_from_slice(&result.to_le_bytes());
        h.host.memory[688..696].copy_from_slice(&color.to_le_bytes());
        for count in 0..=2u32 {
            call!(list, 48, &[rtv, 608, 0, 0]);
            call!(list, 59, &[sig, 2, args, 16, args, u64::from(count * 4)]);
            h.host.words(528, &[u32::MAX, 4, 0x800]);
            call!(list, 26, &[1, 512]);
            h.host.words(648, &[1, 0, count * 512, 0, 28, 2, 1, 1, 256]);
            call!(list, 16, &[640, 0, 0, 0, 688, 0]);
            h.host.words(528, &[u32::MAX, 0x800, 4]);
            call!(list, 26, &[1, 512]);
        }
        if let Some((uav, _)) = counters {
            h.host.memory[520..528].copy_from_slice(&uav.to_le_bytes());
            h.host.words(528, &[u32::MAX, 8, 0x800]);
            call!(list, 26, &[1, 512]);
            call!(list, 15, &[result, 1280, uav, 0, 8]);
        }
        call!(list, 9, &[]);
        h.host.memory[736..744].copy_from_slice(&list.to_le_bytes());
        let before = renderer.statistics().readbacks;
        phase.call1(&JsValue::NULL, &"draw-roots".into())?;
        call!(queue, 10, &[1, 736]);
        phase.call1(&JsValue::NULL, &"draw-read".into())?;
        call!(result, 8, &[0, 0, 64]);
        phase.call1(&JsValue::NULL, &JsValue::NULL)?;
        if renderer.statistics().readbacks != before + 1 {
            return Err(js("unexpected indirect draw readback"));
        }
        if storage && h.bytes()[1280..1288] != bytemuck::bytes_of(&[2u32, 1])[..] {
            return Err(js(format!(
                "draw root UAV counters {:?}",
                &h.bytes()[1280..1288]
            )));
        }
        for count in 0..=2 {
            for (i, rgba) in colors.iter().enumerate() {
                let expected = if i < count {
                    rgba.map(|v| (255. * v * v).round() as u8)
                } else {
                    [0, 0, 0, 255]
                };
                let bytes = h.bytes();
                let pixel = &bytes[count * 512 + i * 4..][..4];
                if pixel != expected {
                    return Err(js(format!(
                        "draw roots cbv={cbv} storage={storage} count={count} pixel {i}: {pixel:?} expected {expected:?}"
                    )));
                }
            }
        }
        call!(result, 9, &[0, 0]);
    }
    Ok(())
}
