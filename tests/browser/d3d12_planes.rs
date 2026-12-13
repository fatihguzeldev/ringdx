// Transfer odd-width rows through the x64 ABI. Every fourth stencil byte
// and the high half of the last D16 word belong to the prefilled padding.
async fn verify_depth_planes(renderer: &mut Renderer) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::abi::{Interface, Process},
        graphics::{PixelFormat, Renderer as _},
    };
    let before = renderer.statistics().readbacks;
    let formats = [
        (44, PixelFormat::Z24S8, 39),
        (55, PixelFormat::Z16, 55),
        (40, PixelFormat::Z32Float, 40),
        (19, PixelFormat::Z32FloatS8, 39),
    ];
    let mut copies = Vec::new();
    let mut expected = Vec::new();
    for (dxgi, pixel, format) in formats {
        if !renderer.modern_texture_support(pixel).depth_stencil {
            continue;
        }
        let base = expected.len();
        let count = if pixel.has_stencil() { 2 } else { 1 };
        expected.resize(base + 1024 * count, 0xae);
        copies.push((dxgi, format, base as u32, count as u32));
        for row in 0..2 {
            let at = base + row * 512;
            if count == 2 {
                expected[at + 1024..at + 1027].copy_from_slice(&[33, 0xf9, 0x43 + row as u8]);
            }
            if pixel == PixelFormat::Z16 {
                expected[at..at + 6]
                    .copy_from_slice(bytemuck::cast_slice(&[0x1234u16, 0xffff, row as u16]));
            } else {
                let values = if pixel == PixelFormat::Z24S8 {
                    [0x123456, 0xffffff, row as u32]
                } else {
                    [0.375f32, 1.0, row as f32 / 2.].map(f32::to_bits)
                };
                expected[at..at + 12].copy_from_slice(bytemuck::cast_slice(&values));
            }
        }
    }
    let size = expected.len() as u32;
    let mut input = vec![0xae; expected.len()];
    input.extend_from_slice(&expected);
    let mut h = mapped_guest::Guest::new(&input, expected.len());
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(53)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let device = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!("depth planes line ", line!())))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(device,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    let queue = create!(CommandQueue12, 8, 128);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12, 12, 0, 0, allocator, 0);
    h.host.words(160, &[2]);
    h.host
        .words(192, &[1, 0, 0, 0, 2 * size, 0, 1, 0x10001, 0, 1, 0, 1]);
    let upload = create!(Resource12, 27, 160, 0, 192, 0xac3, 0);
    call!(upload, 8, &[0, 32, 64]);
    call!(upload, 9, &[0, 0]);
    h.host.words(160, &[3]);
    h.host.words(208, &[size]);
    let result = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    call!(list, 15, &[result, 0, upload, 0, size.into()]);
    h.host.words(160, &[1]);
    for (dxgi, depth, base, count) in copies {
        h.host
            .words(192, &[3, 0, 0, 0, 3, 0, 2, 0x10001, dxgi, 1, 0, 0, 2]);
        let target = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
        h.host.memory[256..264].copy_from_slice(&target.to_le_bytes());
        for (handle, to_image) in [(upload, true), (result, false)] {
            h.host.memory[304..312].copy_from_slice(&handle.to_le_bytes());
            h.host.words(312, &[1]);
            for i in 0..count {
                let plane = if dxgi == 19 { 1 - i } else { i };
                let format = if plane == 0 { depth } else { 60 };
                let offset = base + 1024 * plane + if to_image { size } else { 0 };
                h.host.words(272, &[plane]);
                h.host.words(320, &[offset, 0, format, 3, 2, 1, 512]);
                let (dst, src) = if to_image { (256, 304) } else { (304, 256) };
                call!(list, 16, &[dst, 0, 0, 0, src, 0]);
                if to_image {
                    h.host.memory[360..368].copy_from_slice(&target.to_le_bytes());
                    h.host.words(368, &[plane, 0x400, 0x800]);
                    call!(list, 26, &[1, 352]);
                }
            }
        }
    }
    call!(list, 9, &[]);
    h.host.memory[400..408].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 400]);
    call!(result, 8, &[0, 0, 64]);
    for (i, (&got, want)) in h.bytes().iter().zip(expected).enumerate() {
        if got != want {
            return Err(js(format!(
                "depth plane byte {i} gave {got}, expected {want}"
            )));
        }
    }
    call!(result, 9, &[0, 0]);
    if renderer.statistics().readbacks != before + 1 {
        return Err(js("D3D12 depth footprint copy required extra readback"));
    }
    Ok(())
}
