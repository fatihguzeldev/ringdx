// Exercise the guest slots through GPU-owned records, not typed table helpers.
async fn verify_indirect_roots(
    renderer: &mut Renderer,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    for pair in [false, true] {
        verify_root_dispatch(renderer, phase, pair).await?;
    }
    Ok(())
}

async fn verify_root_dispatch(
    renderer: &mut Renderer,
    phase: &js_sys::Function,
    pair: bool,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    let mut h = mapped_guest::Guest::new(&[0; 96], 16);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(77)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let dev = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("indirect root line ", line!())))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(dev,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    let code = if pair {
        #[rustfmt::skip]
        h.host.words(128,&[
            u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,128,1,36,u32::from_le_bytes(*b"RTS0"),84,
            1,3,24,0,84,0, 3,0,60, 4,0,68, 4,0,76, 0,0, 0,0, 1,0,
        ]);
        modern_shader_bytes::indirect_storage_pair()
    } else {
        #[rustfmt::skip]
        h.host.words(128,&[
        u32::from_le_bytes(*b"DXBC"),0,0,0,0,1,112,1,36,u32::from_le_bytes(*b"RTS0"),68,
        1,2,24,0,68,0, 1,0,48, 4,0,60, 0,0,4, 0,0,
    ]);
        modern_shader_bytes::store_root_word()
    };
    let root = create!(RootSignature12, 16, 0, 128, if pair { 128 } else { 112 });
    let addr = h.map_shader(&code);
    h.host.memory[256..280].copy_from_slice(bytemuck::cast_slice(&[root, addr, code.len() as u64]));
    let pipeline = create!(PipelineState12, 11, 256);
    let queue = create!(CommandQueue12, 8, 320);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12, 12, 0, 0, allocator, pipeline);
    if pair {
        h.host.words(352, &[40, 4, 384, 0, 0, 0]);
        h.host
            .words(384, &[7, 0, 0, 0, 8, 1, 0, 0, 8, 2, 0, 0, 2, 0, 0, 0]);
    } else {
        h.host.words(352, &[32, 3, 384, 0, 0, 0]);
        h.host.words(384, &[5, 0, 0, 1, 8, 1, 0, 0, 2, 0, 0, 0]);
    }
    let sig = create!(CommandSignature12, 41, 352, root);
    h.host.words(448, &[1]);
    h.host
        .words(480, &[1, 0, 0, 0, 16, 0, 1, 0x10001, 0, 1, 0, 1, 4, 0]);
    let output = create!(Resource12, 27, 448, 0, 480, 8, 0);
    let address = call!(output, 11, &[]);
    h.host.words(528, &[0]);
    h.host.words(448, &[3]);
    let result = create!(Resource12, 27, 448, 0, 480, 0x400, 0);
    h.host.words(496, &[96]);
    h.host.words(448, &[1]);
    let args = create!(Resource12, 27, 448, 0, 480, 0x400, 0);
    h.host.words(448, &[2]);
    let upload = create!(Resource12, 27, 448, 0, 480, 0xac3, 0);
    let mut words = [0u32; 24];
    if pair {
        let source = call!(upload, 11, &[]);
        for (record, (a, b)) in [(0, 0), (8, 12)].into_iter().enumerate() {
            let start = record * 10;
            for (i, addr) in [source + 88 + 4 * record as u64, address + a, address + b]
                .into_iter()
                .enumerate()
            {
                words[start + i * 2..][..2].copy_from_slice(&[addr as u32, (addr >> 32) as u32]);
            }
            words[start + 6..][..3].fill(1);
        }
        words[20..].copy_from_slice(&[7, 0, 123, 456]);
    } else {
        for (index, (offset, value)) in [(8, 123), (0, 456), (4, 789)].into_iter().enumerate() {
            let a = address + offset;
            words[index * 8..][..8].copy_from_slice(&[
                value,
                a as u32,
                (a >> 32) as u32,
                1,
                1,
                1,
                0,
                7,
            ]);
        }
    }
    h.upload(bytemuck::cast_slice(&words));
    call!(upload, 8, &[0, 32, 64]);
    call!(upload, 9, &[0, 0]);
    call!(list, 15, &[args, 0, upload, 0, 96]);
    h.host.memory[568..576].copy_from_slice(&args.to_le_bytes());
    h.host.words(576, &[u32::MAX, 0x400, 0x200]);
    call!(list, 26, &[1, 560]);
    call!(list, 29, &[root]);
    if pair {
        call!(list, 59, &[sig, 2, args, 0, args, 80]);
        call!(list, 59, &[sig, 2, args, 0, args, 84]);
    } else {
        call!(list, 59, &[sig, 2, args, 0, args, 28]);
        call!(list, 59, &[sig, 1, args, 64, args, 92]);
        call!(list, 59, &[sig, 1, args, 0, args, 24]);
        // A zero count must reset the modified constant even with no shader invocations.
        call!(list, 41, &[1, address + 12]);
        call!(list, 14, &[1, 1, 1]);
    }
    h.host.memory[568..576].copy_from_slice(&output.to_le_bytes());
    h.host.words(576, &[u32::MAX, 8, 0x800]);
    call!(list, 26, &[1, 560]);
    call!(list, 15, &[result, 0, output, 0, 16]);
    call!(list, 9, &[]);
    h.host.memory[624..632].copy_from_slice(&list.to_le_bytes());
    phase.call1(&JsValue::NULL, &"roots".into())?;
    call!(queue, 10, &[1, 624]);
    phase.call1(&JsValue::NULL, &"root-read".into())?;
    call!(result, 8, &[0, 0, 64]);
    phase.call1(&JsValue::NULL, &JsValue::NULL)?;
    let expected = if pair {
        [130u32, 0, 456, 7]
    } else {
        [456, 789, 123, 0]
    };
    if &*h.bytes() != bytemuck::bytes_of(&expected) {
        return Err(js(format!(
            "indirect roots {:?} expected {expected:?}",
            h.bytes()
        )));
    }
    call!(result, 9, &[0, 0]);
    Ok(())
}
