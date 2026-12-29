// The x64 guest compares depth/stencil coverage and conservative
// edge coverage with identical geometry on both sides of each test.
async fn verify_raster_queries(
    renderer: &mut Renderer,
    dev: &d3d12::Device,
    timing: Option<&js_sys::Function>,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{Interface, Process};
    let conservative = dev.raster_capabilities().conservative_rasterization_tier >= 1;
    let counted = ringdx::graphics::Renderer::supports_counted_occlusion(renderer);
    let before = renderer.statistics().readbacks;
    let vertices = [
        [-1f32, -1., 0.5, 1.],
        [-1., 3., 0.5, 1.],
        [3., -1., 0.5, 1.],
        // Entirely inside the pixel, well away from its center.
        [-0.6875, -0.1875, 0.25, 1.],
        [-0.625, -0.0625, 0.25, 1.],
        [-0.5625, -0.1875, 0.25, 1.],
        // Cross the viewport's left edge without reaching its center.
        [-1.25, -0.25, 0.5, 1.],
        [-1.25, 0.25, 0.5, 1.],
        [-0.75, 0., 0.5, 1.],
        // Entirely outside the clip volume.
        [-2., -1., 0.5, 1.],
        [-2., 1., 0.5, 1.],
        [-1.5, 0., 0.5, 1.],
    ];
    let mut h = mapped_guest::Guest::new(bytemuck::cast_slice(&vertices), 48);
    let mut process = Process::new(Factory::new(vec![AdapterDesc::new(56)]).map_err(js)?);
    process
        .bind_d3d12_device(&mut h, renderer, 0, 64)
        .map_err(js)?;
    let device = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            process
                .invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "raster queries ",
                    stringify!($obj),
                    " slot ",
                    stringify!($slot),
                    " line ",
                    line!()
                )))?
        };
    }
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(device,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    // Root signature 1.0 with an input layout and one pixel-visible SRV, t4.
    h.host.words(
        128,
        &[
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            108,
            1,
            36,
            u32::from_le_bytes(*b"RTS0"),
            64,
            1,
            1,
            24,
            0,
            0,
            1,
            0,
            5,
            36,
            1,
            44,
            0,
            1,
            4,
            0,
            0,
        ],
    );
    let root = create!(RootSignature12, 16, 0, 128, 108);
    let vs = modern_shader_bytes::position_only_vertex_shader();
    h.host.memory[1024..1024 + vs.len()].copy_from_slice(&vs);
    h.host.memory[928..937].copy_from_slice(b"POSITION\0");
    h.host.words(944, &[928, 0, 0, 2, 0, 0, 0, 0]);

    let mut pipelines = [0u64; 3];
    let pixel = modern_shader_bytes::color_target_pixel_shader([1., 0., 0., 1.]);
    let ps = h.map_shader(&pixel);
    for (i, pipeline) in pipelines.iter_mut().enumerate() {
        if i == 2 && !conservative {
            continue;
        }
        h.host.memory[256..912].fill(0);
        h.host.memory[256..296].copy_from_slice(bytemuck::cast_slice(&[
            root,
            1024,
            vs.len() as u64,
            ps,
            pixel.len() as u64,
        ]));
        h.host.words(256 + 164, &[15]);
        h.host.words(256 + 448, &[u32::MAX, 3, 1]);
        h.host.words(256 + 476, &[1]);
        h.host.words(256 + 552, &[944, 0, 1]);
        h.host.words(256 + 572, &[3, 1, 28]);
        h.host.words(256 + 616, &[1]);
        if i == 0 {
            // Stencil EQUAL on both faces, no depth writes or stencil changes.
            h.host.words(256 + 508, &[1, 0xff, 1, 1, 1, 3, 1, 1, 1, 3]);
            h.host.words(256 + 612, &[45, 4]);
        } else if i == 2 {
            h.host.words(256 + 492, &[1]);
        }
        if let Some(timing) = timing {
            super::modern_phase(timing, "12 ABI PSO first")?;
        }
        *pipeline = create!(PipelineState12, 10, 256);
        if let Some(timing) = timing {
            super::modern_phase(timing, "12 ABI PSO equivalent x100")?;
            for _ in 0..100 {
                let other = create!(PipelineState12, 10, 256);
                if other == *pipeline {
                    return Err(js("PSO cache merged distinct COM objects"));
                }
                call!(other, 2, &[]);
            }
            super::modern_phase(timing, "")?;
        }
    }
    h.host.memory[256..912].fill(0);
    let queue = create!(CommandQueue12, 8, 256);
    let allocator = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12, 12, 0, 0, allocator, pipelines[0]);
    h.host.words(320, &[0, 6, 0]);
    let queries = create!(QueryHeap12, 39, 320);
    h.host.words(384, &[2]);
    h.host
        .words(416, &[1, 0, 0, 0, 192, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]);
    let vb = create!(Resource12, 27, 384, 0, 416, 0xac3, 0);
    call!(vb, 8, &[0, 32, 64]);
    call!(vb, 9, &[0, 0]);
    let address = call!(vb, 11, &[]);
    h.host.memory[688..696].copy_from_slice(&address.to_le_bytes());
    h.host.words(696, &[192, 16]);
    h.host.words(384, &[3]);
    h.host.words(432, &[48]);
    let result = create!(Resource12, 27, 384, 0, 416, 0x400, 0);
    h.host.words(384, &[1]);
    h.host
        .words(416, &[3, 0, 0, 0, 1, 0, 1, 0x10001, 44, 4, 0, 0, 2, 0]);
    let depth = create!(Resource12, 27, 384, 0, 416, 0x10, 0);
    h.host.words(448, &[28, 4, 0, 0, 1]);
    let msaa = create!(Resource12, 27, 384, 0, 416, 4, 0);
    h.host.words(452, &[1]);
    let color = create!(Resource12, 27, 384, 0, 416, 4, 0);
    h.host.words(320, &[3, 1, 0, 0]);
    let dsvs = create!(DescriptorHeap12, 14, 320);
    call!(dsvs, 9, &[608]);
    let dsv = h.host.pointer(608).map_err(js)?;
    h.host.words(576, &[45, 5, 0, 0, 0, 0]);
    call!(device, 21, &[depth, 576, dsv]);
    h.host.words(320, &[2, 2, 0, 0]);
    let rtvs = create!(DescriptorHeap12, 14, 320);
    call!(rtvs, 9, &[616]);
    let rtv = h.host.pointer(616).map_err(js)?;
    let single = rtv + call!(device, 15, &[2]);
    h.host.memory[624..632].copy_from_slice(&single.to_le_bytes());
    call!(device, 20, &[msaa, 0, rtv]);
    call!(device, 20, &[color, 0, single]);
    h.host
        .words(640, &[0f32, 0., 1., 1., 0., 1.].map(f32::to_bits));
    h.host.words(664, &[0, 0, 1, 1]);
    call!(list, 30, &[root]);
    call!(list, 20, &[4]);
    call!(list, 21, &[1, 640]);
    call!(list, 22, &[1, 664]);
    call!(list, 44, &[0, 1, 688]);
    call!(list, 46, &[1, 616, 1, 608]);
    call!(list, 47, &[dsv, 3, u64::from(1f32.to_bits()), 7, 0, 0]);
    let kind = u64::from(!counted);
    for (index, reference) in [(0, 7), (1, 8)] {
        call!(list, 24, &[reference]);
        call!(list, 52, &[queries, kind, index]);
        call!(list, 12, &[3, 1, 0, 0]);
        // A stencil clear must split the pass without retiring the query.
        call!(list, 47, &[dsv, 2, u64::from(1f32.to_bits()), 7, 0, 0]);
        call!(list, 12, &[3, 1, 0, 0]);
        call!(list, 53, &[queries, kind, index]);
    }
    let mut expected = vec![if counted { 8u64 } else { 1 }, 0];
    if conservative {
        call!(list, 46, &[1, 624, 1, 0]);
        for (index, pipeline, first) in [(2, 1, 3), (3, 2, 3), (4, 2, 6), (5, 2, 9)] {
            call!(list, 25, &[pipelines[pipeline]]);
            call!(list, 52, &[queries, kind, index]);
            call!(list, 12, &[3, 1, first, 0]);
            call!(list, 53, &[queries, kind, index]);
        }
        expected.extend([0, 1, 1, 0]);
    } else {
        report_d3d12("SKIP D3D12 conservative raster: Tier 1 unavailable");
    }
    call!(
        list,
        54,
        &[queries, kind, 0, expected.len() as u64, result, 0]
    );
    call!(list, 9, &[]);
    h.host.memory[736..744].copy_from_slice(&list.to_le_bytes());
    call!(queue, 10, &[1, 736]);
    call!(result, 8, &[0, 0, 64]);
    let words: Vec<_> = h
        .bytes()
        .chunks_exact(8)
        .take(expected.len())
        .map(|word| u64::from_le_bytes(word.try_into().unwrap()))
        .collect();
    call!(result, 9, &[0, 0]);
    if words != expected || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 stencil and conservative occlusion {words:?}, expected {expected:?}"
        )));
    }
    Ok(())
}
