// An On12 texture keeps its typeless descriptor. The color clear encodes
// linear values through an sRGB RTV, then a UINT UAV replaces one texel.
async fn verify_typeless_checkout(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    let before = renderer.statistics().readbacks;
    let vertices = [[-1f32, -1., 0., 1.], [-1., 3., 0., 1.], [3., -1., 0., 1.]];
    let mut h = mapped_guest::Guest::new(bytemuck::cast_slice(&vertices), 2048);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(1113)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let dev = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "typeless checkout ",
                    stringify!($obj),
                    " line ",
                    line!()
                )))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(dev,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }};
    }
    let queue = create!(CommandQueue12, 8, 128);
    p.bind_d3d11_on12_device(&mut h, renderer, dev, &[queue], 1, 64)
        .map_err(js)?;
    let wrapper = h.host.pointer(64).map_err(js)?;
    h.host.memory[80..96].copy_from_slice(&Interface::On12_2.iid());
    call!(wrapper, 0, &[80, 64]);
    let bridge = h.host.pointer(64).map_err(js)?;
    h.host.words(128, &[2, 1, 1, 1, 27, 1, 0, 0, 0xa8, 0, 0]);
    call!(wrapper, 5, &[128, 0, 64]);
    let original = h.host.pointer(64).map_err(js)?;
    h.host.memory[80..96].copy_from_slice(&Interface::Resource12.iid());
    call!(bridge, 7, &[original, queue, 80, 64]);
    let texture = h.host.pointer(64).map_err(js)?;
    let alloc = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12_1, 12, 0, 0, alloc, 0);
    h.host.words(160, &[3, 0, 0, 0, 0]);
    h.host
        .words(192, &[1, 0, 0, 0, 2048, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let readback = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    macro_rules! heap {
        ($kind:expr,$visible:expr) => {{
            h.host.words(128, &[$kind, 1, $visible, 0]);
            let heap = create!(DescriptorHeap12, 14, 128);
            call!(heap, 9, &[64]);
            (heap, h.host.pointer(64).map_err(js)?)
        }};
    }
    let (_, rtv) = heap!(2, 0);
    let (_, cpu) = heap!(0, 0);
    let (heap, visible) = heap!(0, 1);
    call!(heap, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    h.host.memory[272..280].copy_from_slice(&heap.to_le_bytes());
    call!(list, 28, &[1, 272]);
    h.host.words(288, &[29, 4, 0, 0, 0, 0, 0, 0, 0]);
    call!(dev, 20, &[texture, 288, rtv]);
    h.host.words(288, &[30]);
    call!(dev, 19, &[texture, 0, 288, cpu]);
    call!(dev, 19, &[texture, 0, 288, visible]);
    h.host.memory[344..352].copy_from_slice(&texture.to_le_bytes());
    macro_rules! transition {
        ($from:expr,$to:expr) => {{
            h.host.words(352, &[u32::MAX, $from, $to]);
            call!(list, 26, &[1, 336]);
        }};
    }
    transition!(0, 4);
    h.host
        .words(384, &[0.2158605f32, 0.05126946, 1., 0.].map(f32::to_bits));
    call!(list, 48, &[rtv, 384, 0, 0]);
    transition!(4, 8);
    h.host.words(384, &[17, 133, 245, 63, 1, 0, 2, 1]);
    call!(list, 49, &[gpu, cpu, texture, 384, 1, 400]);
    transition!(8, 0x800);
    // Copy into a directly-created typeless D3D12 resource, retaining the
    // mixed RTV/UAV bytes, then use its own footprint for readback.
    h.host.words(160, &[1, 0, 0, 0, 0]);
    h.host
        .words(192, &[3, 0, 0, 0, 2, 0, 1, 0x10001, 27, 1, 0, 0, 1, 0]);
    h.host.words(576, &[29, 0, 0, 0, 0]);
    let copied = create!(Resource12, 27, 160, 0, 192, 0x400, 576);
    call!(list, 17, &[copied, texture]);
    transition!(0x800, 0);
    h.host.memory[344..352].copy_from_slice(&copied.to_le_bytes());
    transition!(0x400, 0x800);
    h.host.memory[432..440].copy_from_slice(&readback.to_le_bytes());
    h.host.words(440, &[1, 0]);
    call!(dev, 38, &[192, 0, 1, 0, 448, 0, 0, 0]);
    h.host.memory[480..488].copy_from_slice(&copied.to_le_bytes());
    call!(list, 16, &[432, 0, 0, 0, 480, 0]);
    // CopyResource to a UINT texture, then copy just its right texel
    // back across the family and read through an sRGB footprint.
    h.host.words(224, &[30, 1, 0, 0, 0]);
    let integers = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    call!(list, 17, &[integers, copied]);
    h.host.memory[344..352].copy_from_slice(&integers.to_le_bytes());
    transition!(0x400, 0x800);
    h.host.memory[344..352].copy_from_slice(&copied.to_le_bytes());
    transition!(0x800, 0x400);
    h.host.memory[608..616].copy_from_slice(&integers.to_le_bytes());
    h.host.words(384, &[1, 0, 0, 2, 1, 1]);
    call!(list, 16, &[480, 0, 0, 0, 608, 384]);
    transition!(0x400, 0x800);
    h.host.words(448, &[1024, 0, 29]);
    call!(list, 16, &[432, 0, 0, 0, 480, 0]);
    // A full resolve and a one-texel overwrite both select an explicit
    // sRGB member of the typeless family, even across a later RTV rebind.
    transition!(0x800, 0x1000);
    h.host.words(224, &[27, 4, 0, 0, 1]);
    let msaa = create!(Resource12, 27, 160, 0, 192, 4, 576);
    h.host.words(288, &[29, 6, 0, 0, 0, 0]);
    call!(dev, 20, &[msaa, 288, rtv]);
    h.host
        .words(384, &[0.2158605f32, 0.05126946, 1., 0.].map(f32::to_bits));
    call!(list, 48, &[rtv, 384, 0, 0]);
    h.host.memory[344..352].copy_from_slice(&msaa.to_le_bytes());
    transition!(4, 0x2000);
    call!(list, 19, &[copied, 0, msaa, 0, 29]);
    transition!(0x2000, 4);
    h.host.words(384, &[0f32, 1., 0., 1.].map(f32::to_bits));
    call!(list, 48, &[rtv, 384, 0, 0]);
    transition!(4, 0x2000);
    h.host.words(384, &[0, 0, 1, 1]);
    call!(list, 64, &[copied, 0, 1, 0, msaa, 0, 384, 29, 3]);
    h.host.memory[344..352].copy_from_slice(&copied.to_le_bytes());
    transition!(0x1000, 0x800);
    h.host.words(448, &[512]);
    call!(list, 16, &[432, 0, 0, 0, 480, 0]);
    // Resolve the same two black and two white samples through both views.
    // The sRGB result encodes 0.5 in linear light, the UNORM result stores it.
    #[rustfmt::skip]
    let signature = [
        u32::from_le_bytes(*b"DXBC"), 0,0,0,0, 1,68,1,36,
        u32::from_le_bytes(*b"RTS0"), 24, 1,0,0,0,0,1,
    ];
    h.host.words(128, &signature);
    let root = create!(RootSignature12, 16, 0, 128, 68);
    let vs = modern_shader_bytes::position_only_vertex_shader();
    let ps = modern_shader_bytes::color_target_pixel_shader([1.; 4]);
    let programs = [
        root,
        h.map_shader(&vs),
        vs.len() as u64,
        h.map_shader(&ps),
        ps.len() as u64,
    ];
    h.host.memory[768..808].copy_from_slice(bytemuck::cast_slice(&programs));
    h.host.memory[688..697].copy_from_slice(b"POSITION\0");
    h.host.words(704, &[688, 0, 0, 2, 0, 0, 0, 0]);
    h.host.words(768 + 164, &[15]);
    h.host.words(768 + 448, &[0b0101, 3, 1]);
    h.host.words(768 + 476, &[1]);
    h.host.words(768 + 552, &[704, 0, 1]);
    h.host.words(768 + 572, &[3, 1, 29]);
    h.host.words(768 + 616, &[4]);
    let pipeline = create!(PipelineState12, 10, 768);
    h.host.words(160, &[2, 0, 0, 0, 0]);
    h.host
        .words(192, &[1, 0, 0, 0, 48, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let vb = create!(Resource12, 27, 160, 0, 192, 0xac3, 0);
    // Empty read range keeps the guest's prefilled upload lease intact.
    call!(vb, 8, &[0, 32, 64]);
    call!(vb, 9, &[0, 0]);
    let address = call!(vb, 11, &[]);
    h.host.memory[640..648].copy_from_slice(&address.to_le_bytes());
    h.host.words(648, &[48, 16]);
    h.host.memory[656..664].copy_from_slice(&rtv.to_le_bytes());
    h.host
        .words(256, &[0., 0., 2., 1., 0., 1.].map(f32::to_bits));
    h.host.words(288, &[0, 0, 2, 1]);
    transition!(0x800, 0x1000);
    h.host.memory[344..352].copy_from_slice(&msaa.to_le_bytes());
    transition!(0x2000, 4);
    h.host.words(384, &[0, 0, 0, 1f32.to_bits()]);
    call!(list, 48, &[rtv, 384, 0, 0]);
    call!(list, 25, &[pipeline]);
    call!(list, 30, &[root]);
    call!(list, 20, &[4]);
    call!(list, 21, &[1, 256]);
    call!(list, 22, &[1, 288]);
    call!(list, 44, &[0, 1, 640]);
    call!(list, 46, &[1, 656, 1, 0]);
    call!(list, 12, &[3, 1, 0, 0]);
    transition!(4, 0x2000);
    call!(list, 19, &[copied, 0, msaa, 0, 29]);
    h.host.words(384, &[0, 0, 1, 1]);
    call!(list, 64, &[copied, 0, 1, 0, msaa, 0, 384, 28, 3]);
    h.host.memory[344..352].copy_from_slice(&copied.to_le_bytes());
    transition!(0x1000, 0x800);
    h.host.words(448, &[1536]);
    call!(list, 16, &[432, 0, 0, 0, 480, 0]);
    call!(list, 9, &[]);
    h.host.memory[544..552].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 544]);
    if renderer.statistics().readbacks != before {
        return Err(js("Typeless checkout required an internal readback"));
    }
    call!(readback, 8, &[0, 0, 64]);
    if h.bytes()[..8] != [128, 64, 255, 0, 17, 133, 245, 63] {
        return Err(js(format!(
            "Typeless RTV and UAV bytes {:?}",
            &h.bytes()[..8]
        )));
    }
    if h.bytes()[512..520] != [128, 64, 255, 0, 0, 255, 0, 255] {
        return Err(js(format!(
            "Typeless MSAA resolve bytes {:?}",
            &h.bytes()[512..520]
        )));
    }
    if h.bytes()[1024..1032] != [17, 133, 245, 63, 17, 133, 245, 63] {
        return Err(js(format!(
            "Compatible texture copy bytes {:?}",
            &h.bytes()[1024..1032]
        )));
    }
    check_sample_pixel(&h.bytes(), 1536, [188, 188, 188, 255])?;
    check_sample_pixel(&h.bytes(), 1540, [128, 128, 128, 255])?;
    call!(readback, 9, &[0, 0]);
    call!(bridge, 8, &[original, 0, 0, 0]);
    Ok(())
}
