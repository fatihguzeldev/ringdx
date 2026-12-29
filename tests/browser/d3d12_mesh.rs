// Lane zero selects three vertices. Lanes one and two each request only one.
// The second mesh group generates indices [0, 1, 2] relative to its own
// output base and moves its triangle one NDC unit to the right.
// Release recording temporaries before the queue enters the software rasterizer.
// In unoptimized Wasm, every inlined guest call contributes to the async frame.
async fn record_mesh_dispatch(
    renderer: &mut Renderer,
) -> Result<
    (
        ringdx::direct3d11::abi::Process,
        mapped_guest::Guest,
        u64,
        u64,
    ),
    JsValue,
> {
    use ringdx::direct3d11::abi::{Interface, Process};
    const ARRAY: &[u8] = include_bytes!("../support/dxil/array.ms.dxil");
    const TYPED: &[u8] = include_bytes!("../support/dxil/typed.ms.dxil");
    const BUFFERS: &[u8] = include_bytes!("../support/dxil/buffers.ms.dxil");
    const MESH: &[u8] = include_bytes!("../support/dxil/first_lane.ms.dxil");
    const CULL: &[u8] = include_bytes!("../support/dxil/cull_only.ms.dxil");
    const LAYERS: &[u8] = include_bytes!("../support/dxil/layers.ms.dxil");
    const LINE: &[u8] = include_bytes!("../support/dxil/line.ms.dxil");
    const FULL: &[u8] = include_bytes!("../support/dxil/full_group.ms.dxil");
    const PRIMITIVE: &[u8] = include_bytes!("../support/dxil/primitive.ms.dxil");
    const SAMPLED: &[u8] = include_bytes!("../support/dxil/sampled.ms.dxil");
    const WRITER: &[u8] = include_bytes!("../support/dxil/mesh_write.ps.dxil");
    const PIXEL: &[u8] = include_bytes!("../support/dxil/tint.ps.dxil");
    const AMPLIFY: &[u8] = include_bytes!("../support/dxil/payload.as.dxil");
    const CHILD: &[u8] = include_bytes!("../support/dxil/payload.ms.dxil");
    const PARENT_BUFFERS: &[u8] = include_bytes!("../support/dxil/buffers.as.dxil");
    const BOUNDED: &[u8] = include_bytes!("../support/dxil/payload_select.as.dxil");
    const FANOUT_CHILD: &[u8] = include_bytes!("../support/dxil/fanout.ms.dxil");
    const FANOUT: &[u8] = include_bytes!("../support/dxil/fanout.as.dxil");
    const RESULT_BYTES: u32 = 20480 + 256;
    // Count one of two records. With [1,2,1] both groups see x=0.
    // The second dispatch draws on the right only when issued separately.
    let mut arguments = vec![1u32, 1, 2, 1, 2, 1, 1, 0];
    arguments.extend([0.5f32.to_bits(); 4]);
    arguments.extend([65535, 65535, 0, 2, 1, 1, 2, 1, 1]);
    // Three mixed records, including an empty first grid.
    arguments.resize(21 + 3 * 8, 0);
    let argument_bytes = arguments.len() as u32 * 4;
    let mut h = mapped_guest::Guest::new(bytemuck::cast_slice(&arguments), RESULT_BYTES as usize);
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(68)]).map_err(js)?);
    p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
    let base = h.host.pointer(64).map_err(js)?;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(&mut h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "mesh ",
                    stringify!($obj),
                    " slot ",
                    stringify!($slot),
                    " line ",
                    line!()
                )))?
        };
    }
    h.host.memory[80..96].copy_from_slice(&Interface::Device12_2.iid());
    call!(base, 0, &[80, 64]);
    let dev = h.host.pointer(64).map_err(js)?;
    macro_rules! create {
        ($iid:ident,$slot:expr,$($args:expr),*) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!(dev,$slot,&[$($args,)*80,64]);
            h.host.pointer(64).map_err(js)?
        }}
    }
    // Both producers name b5 space2 and t0 space3. Their visibility must
    // select independent values, including after changing the pipeline.
    #[rustfmt::skip]
    let signature=[
        u32::from_le_bytes(*b"DXBC"), 0,0,0,0, 1,328,1,36,
        u32::from_le_bytes(*b"RTS0"), 284, 1,8,24,1,232,0,
        1,7,120, 3,7,132, 4,7,140,
        1,6,148, 3,6,160, 4,5,168, 0,7,176, 4,6,224,
        5,2,4, 0,3, 0,0,
        5,2,4, 0,3, 0,0,
        // Mesh t3 and u5 in space2 share a table. Static sampler s0.
        2,184, 0,1,3,2,0, 1,1,5,2,1,
        0,1, // Amplification u0 space1 records parent executions.
        0,3,3,3,0,1,1,0,0,0,0,0,7,
    ];
    h.host.words(128, &signature);
    let root = create!(RootSignature12, 16, 0, 128, 328);
    let ms = h.map_shader(MESH);
    let ps = h.map_shader(PIXEL);
    h.host.memory[96..176].copy_from_slice(bytemuck::cast_slice(&[
        152u64,
        112,
        0,
        root,
        25,
        ms,
        MESH.len() as u64,
        2,
        ps,
        PIXEL.len() as u64,
    ]));
    h.host.words(176, &[10, 3, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    h.host.words(224, &[15, 28, 0, 0, 0, 0, 0, 0, 0, 1]);
    let pso = create!(PipelineState12, 47, 96);
    let writer = h.map_shader(WRITER);
    h.host.memory[160..176].copy_from_slice(bytemuck::cast_slice(&[writer, WRITER.len() as u64]));
    let writer = create!(PipelineState12, 47, 96);
    h.host.memory[160..176].copy_from_slice(bytemuck::cast_slice(&[ps, PIXEL.len() as u64]));
    let mut variants = [0; 9];
    for (slot, (shader, topology)) in variants.iter_mut().zip([
        (LINE, 2),
        (FULL, 3),
        (PRIMITIVE, 3),
        (CULL, 3),
        (LAYERS, 3),
        (BUFFERS, 3),
        (SAMPLED, 3),
        (TYPED, 3),
        (ARRAY, 3),
    ]) {
        let address = h.map_shader(shader);
        h.host.memory[136..152]
            .copy_from_slice(bytemuck::cast_slice(&[address, shader.len() as u64]));
        h.host.words(180, &[topology]);
        *slot = create!(PipelineState12, 47, 96);
    }
    let [
        line,
        full,
        primitive,
        cull,
        layers,
        buffers,
        sampled,
        typed,
        array_reader,
    ] = variants;
    let child = h.map_shader(CHILD);
    let amplify = h.map_shader(AMPLIFY);
    h.host.memory[96..104].copy_from_slice(&176u64.to_le_bytes());
    h.host.memory[136..152].copy_from_slice(bytemuck::cast_slice(&[child, CHILD.len() as u64]));
    h.host.memory[264..288].copy_from_slice(bytemuck::cast_slice(&[
        24,
        amplify,
        AMPLIFY.len() as u64,
    ]));
    let amplified = create!(PipelineState12, 47, 96);
    let parent_buffers = h.map_shader(PARENT_BUFFERS);
    h.host.memory[272..288].copy_from_slice(bytemuck::cast_slice(&[
        parent_buffers,
        PARENT_BUFFERS.len() as u64,
    ]));
    let parent_buffers = create!(PipelineState12, 47, 96);
    let fanout_child = h.map_shader(FANOUT_CHILD);
    h.host.memory[136..152].copy_from_slice(bytemuck::cast_slice(&[
        fanout_child,
        FANOUT_CHILD.len() as u64,
    ]));
    let fanout = h.map_shader(FANOUT);
    h.host.memory[272..288].copy_from_slice(bytemuck::cast_slice(&[fanout, FANOUT.len() as u64]));
    let fanout = create!(PipelineState12, 47, 96);
    h.host.memory[136..152].copy_from_slice(bytemuck::cast_slice(&[child, CHILD.len() as u64]));
    let bounded = h.map_shader(BOUNDED);
    h.host.memory[272..288].copy_from_slice(bytemuck::cast_slice(&[bounded, BOUNDED.len() as u64]));
    let bounded = create!(PipelineState12, 47, 96);
    h.host.memory[96..].fill(0);
    let queue = create!(CommandQueue12, 8, 128);
    h.host.words(128, &[0, 2, 0]);
    let visibility = create!(QueryHeap12, 39, 128);
    call!(dev, 13, &[37, 128, 24]);
    if h.host.memory[128..152] != bytemuck::cast_slice::<u32, u8>(&[1, 0, 0, 0, 0, 0])[..] {
        return Err(js("Mesh pipeline statistics support flags"));
    }
    h.host.words(128, &[7, 2, 0]);
    let extended = create!(QueryHeap12, 39, 128);
    h.host.words(128, &[2, 1, 0]);
    let legacy = create!(QueryHeap12, 39, 128);
    let alloc = create!(CommandAllocator12, 9, 0);
    let list = create!(GraphicsCommandList12_6, 12, 0, 0, alloc, pso);
    h.host.words(128, &[2, 1, 0, 0]);
    let heap = create!(DescriptorHeap12, 14, 128);
    call!(heap, 9, &[144]);
    let rtv = h.host.pointer(144).map_err(js)?;
    h.host.words(160, &[1]);
    h.host
        .words(192, &[3, 0, 0, 0, 8, 0, 8, 0x10001, 28, 1, 0, 0, 1, 0]);
    let source = create!(Resource12, 27, 160, 0, 192, 4, 0);
    call!(dev, 20, &[source, 0, rtv]);
    h.host.words(704, &[1., 0., 1., 1.].map(f32::to_bits));
    call!(list, 48, &[rtv, 704, 0, 0]);
    h.host.memory[328..336].copy_from_slice(&source.to_le_bytes());
    h.host.words(336, &[u32::MAX, 4, 0x40]);
    call!(list, 26, &[1, 320]);
    h.host.words(704, &[0, 6, 1, 0]);
    let images = create!(DescriptorHeap12, 14, 704);
    call!(images, 9, &[64]);
    let cpu = h.host.pointer(64).map_err(js)?;
    call!(images, 10, &[64]);
    let gpu = h.host.pointer(64).map_err(js)?;
    call!(dev, 18, &[source, 0, cpu]);
    h.host.memory[704..712].copy_from_slice(&images.to_le_bytes());
    call!(list, 28, &[1, 704]);
    let color = create!(Resource12, 27, 160, 0, 192, 4, 0);
    call!(dev, 20, &[color, 0, rtv]);
    h.host.words(240, &[4]);
    let target = create!(Resource12, 27, 160, 0, 192, 8, 0);
    let step = call!(dev, 15, &[0]);
    call!(dev, 19, &[target, 0, 0, cpu + step]);
    h.host.words(160, &[3]);
    h.host.words(
        192,
        &[1, 0, 0, 0, RESULT_BYTES, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0],
    );
    let result = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    h.host.words(160, &[2]);
    h.host.words(208, &[argument_bytes]);
    let upload = create!(Resource12, 27, 160, 0, 192, 0xac3, 0);
    h.host.words(160, &[1]);
    let args = create!(Resource12, 27, 160, 0, 192, 0x400, 0);
    h.host.words(240, &[4]);
    let counters = create!(Resource12, 27, 160, 0, 192, 8, 0);
    let written = create!(Resource12, 27, 160, 0, 192, 8, 0);
    let visits = create!(Resource12, 27, 160, 0, 192, 8, 0);
    // Reuse the mesh t3/u5 table layout with typed views at nonzero offsets.
    let results = create!(Resource12, 27, 160, 0, 192, 8, 0);
    h.host.words(704, &[41, 1, 0x1688, 0, 8, 0, 3, 0, 0]);
    call!(dev, 18, &[upload, 704, cpu + 2 * step]);
    h.host.words(704, &[42, 1, 1, 0, 3, 0, 0, 0, 0, 0]);
    call!(dev, 19, &[results, 0, 704, cpu + 3 * step]);
    let visits_address = call!(visits, 11, &[]);
    let args_address = call!(args, 11, &[]);
    let written_address = call!(written, 11, &[]);
    let upload_address = call!(upload, 11, &[]);
    let counter_address = call!(counters, 11, &[]);
    h.host.words(640, &[12, 1, 672, 0, 0, 0]);
    h.host.words(672, &[10, 0, 0, 0]);
    let signature = create!(CommandSignature12, 41, 640, 0);
    h.host.words(640, &[32, 4, 672, 0, 0, 0]);
    h.host
        .words(672, &[5, 0, 0, 1, 7, 1, 0, 0, 8, 2, 0, 0, 10, 0, 0, 0]);
    let mixed = create!(CommandSignature12, 41, 640, root);
    for (i, (intensity, count)) in [(1.0f32, 0), (0.5, 1), (0.75, 1)].into_iter().enumerate() {
        let srv = upload_address + 32;
        let uav = counter_address + 16 * (i as u64 + 1);
        arguments[21 + i * 8..][..8].copy_from_slice(&[
            intensity.to_bits(),
            srv as u32,
            (srv >> 32) as u32,
            uav as u32,
            (uav >> 32) as u32,
            count,
            1,
            1,
        ]);
    }
    h.upload(bytemuck::cast_slice(&arguments));
    call!(upload, 8, &[0, 32, 64]);
    call!(upload, 9, &[0, 0]);
    call!(list, 15, &[args, 0, upload, 0, u64::from(argument_bytes)]);
    h.host.memory[328..336].copy_from_slice(&args.to_le_bytes());
    h.host.words(336, &[u32::MAX, 0x400, 0x240]);
    call!(list, 26, &[1, 320]);
    h.host
        .words(256, &[0., 0., 8., 8., 0., 1.].map(f32::to_bits));
    h.host.words(288, &[0, 0, 8, 8]);
    h.host.words(304, &[0, 0, 0, 1f32.to_bits()]);
    call!(list, 30, &[root]);
    call!(list, 46, &[1, 144, 1, 0]);
    call!(list, 21, &[1, 256]);
    call!(list, 22, &[1, 288]);
    h.host.memory[328..336].copy_from_slice(&color.to_le_bytes());
    h.host.memory[352..360].copy_from_slice(&result.to_le_bytes());
    h.host.memory[400..408].copy_from_slice(&color.to_le_bytes());
    for (offset, groups, rows) in [
        (0, 0, 1),
        (512, 1, 1),
        (1024, 2, 1),
        (3584, 1, 1),
        (4096, 2, 1),
        (7168, 2, 1),
        (7680, 2, 1),
        (8192, 1, 1),
        (8704, 2, 1),
        (10240, 1, 1),
        (10752, 1, 1),
        (6656, 1, 1),
        (11264, 1, 1),
        (1536, 2, 8),
        (4608, 2, 8),
        (12288, 2, 8),
        (14336, 2, 8),
        (16384, 2, 8),
        (18432, 1, 1),
    ] {
        let pipeline = match offset {
            4096 => Some(writer),
            11264 => Some(sampled),
            18432 => Some(typed),
            7168 => Some(primitive),
            7680 => Some(full),
            8192 => Some(line),
            8704 => Some(cull),
            10240 | 10752 => Some(buffers),
            1536 | 12288 => Some(amplified),
            14336 | 16384 => Some(fanout),
            4608 => Some(parent_buffers),
            _ => None,
        };
        if let Some(pipeline) = pipeline {
            call!(list, 25, &[pipeline]);
        }
        h.host.words(448, &[0, 0, 0, 8, rows, 1]);
        call!(list, 48, &[rtv, 304, 0, 0]);
        if offset == 1536 {
            call!(list, 52, &[legacy, 3, 0]);
            call!(list, 52, &[extended, 10, 0]);
            call!(list, 52, &[visibility, 1, 0]);
            call!(list, 52, &[visibility, 0, 1]);
        }
        match offset {
            11264 | 18432 => {
                let table = if offset == 11264 { gpu } else { gpu + 2 * step };
                call!(list, 32, &[6, table]);
                call!(list, 79, &[1, 1, 1])
            }
            6656 => {
                // GPU count = 2 admits the empty first record and one live
                // record. Replay with a zero count must leave the image intact.
                call!(list, 59, &[mixed, 3, args, 84, args, 8]);
                call!(list, 59, &[mixed, 3, args, 84, args, 28])
            }
            10240 | 10752 => {
                if offset == 10240 {
                    call!(list, 40, &[1, upload_address + 32]);
                    call!(list, 42, &[2, counter_address]);
                }
                let intensity = if offset == 10240 { 0.25f32 } else { 0.75 };
                call!(list, 34, &[0, intensity.to_bits() as u64, 0]);
                call!(list, 79, &[1, 1, 1])
            }
            3584 => {
                call!(list, 52, &[extended, 10, 0]);
                call!(list, 59, &[signature, 2, args, 4, args, 0]);
                call!(list, 53, &[extended, 10, 0]);
                call!(list, 54, &[extended, 10, 0, 1, result, 360])
            }
            4096 => {
                call!(list, 42, &[5, written_address]);
                call!(list, 59, &[signature, 1, args, 16, 0, 0])
            }
            // The same two parents, this time from the original upload.
            12288 => call!(list, 59, &[signature, 1, upload, 16, upload, 0]),
            16384 => {
                // args[2] admits the empty record and one of the two live
                // grids. Dropping the empty ordinal would double the visits.
                call!(list, 42, &[7, visits_address + 8]);
                // Device-owned grids and a shader-defined child count must
                // pass validation before the copy above has executed.
                call!(list, 52, &[extended, 10, 0]);
                call!(list, 59, &[signature, 3, args, 48, args, 8]);
                call!(list, 53, &[extended, 10, 0]);
                call!(list, 54, &[extended, 10, 0, 1, result, 768])
            }
            14336 => {
                // The GPU buffer supplies child counts [1, 2]. Parent writes
                // make either a skipped or a repeated invocation observable.
                call!(list, 40, &[4, args_address + 4]);
                call!(list, 42, &[7, visits_address]);
                call!(list, 79, &[2, 1, 1])
            }
            4608 => {
                // Add one to the two uploaded words [1, 2].
                call!(list, 34, &[3, 1, 0]);
                call!(list, 40, &[4, upload_address + 4]);
                call!(list, 59, &[signature, 1, args, 16, args, 0])
            }
            _ => call!(list, 79, &[groups, 1, 1]),
        };
        if offset == 1536 {
            call!(list, 53, &[legacy, 3, 0]);
            call!(list, 53, &[extended, 10, 0]);
            // A second empty slot must not inherit the preceding query.
            call!(list, 52, &[extended, 10, 1]);
            call!(list, 53, &[extended, 10, 1]);
            call!(list, 54, &[extended, 10, 0, 2, result, 48]);
            call!(list, 54, &[legacy, 3, 0, 1, result, 272]);
            call!(list, 53, &[visibility, 0, 1]);
            call!(list, 53, &[visibility, 1, 0]);
            call!(list, 54, &[visibility, 1, 0, 1, result, 32]);
            call!(list, 54, &[visibility, 0, 1, 1, result, 40]);
        }
        h.host.words(336, &[u32::MAX, 4, 0x800]);
        call!(list, 26, &[1, 320]);
        h.host.words(360, &[1, 0, offset, 0, 28, 8, rows, 1, 256]);
        call!(list, 16, &[352, 0, 0, 0, 400, 448]);
        h.host.words(336, &[u32::MAX, 0x800, 4]);
        call!(list, 26, &[1, 320]);
    }
    // The three mesh threads write one texel each, independently of the PS.
    h.host.memory[328..336].copy_from_slice(&target.to_le_bytes());
    h.host.words(336, &[u32::MAX, 8, 0x800]);
    call!(list, 26, &[1, 320]);
    h.host.memory[400..408].copy_from_slice(&target.to_le_bytes());
    h.host.words(360, &[1, 0, 11776, 0, 28, 3, 1, 1, 256]);
    h.host.words(448, &[0, 0, 0, 3, 1, 1]);
    call!(list, 16, &[352, 0, 0, 0, 400, 448]);
    h.host.memory[328..336].copy_from_slice(&counters.to_le_bytes());
    h.host.words(336, &[u32::MAX, 8, 0x800]);
    call!(list, 26, &[1, 320]);
    call!(list, 15, &[result, 688, counters, 0, 12]);
    call!(list, 15, &[result, 912, counters, 16, 48]);
    h.host.memory[328..336].copy_from_slice(&written.to_le_bytes());
    call!(list, 26, &[1, 320]);
    call!(list, 15, &[result, 704, written, 0, 32]);
    h.host.memory[328..336].copy_from_slice(&visits.to_le_bytes());
    call!(list, 26, &[1, 320]);
    call!(list, 15, &[result, 736, visits, 0, 16]);
    h.host.memory[328..336].copy_from_slice(&results.to_le_bytes());
    call!(list, 26, &[1, 320]);
    call!(list, 15, &[result, 752, results, 0, 16]);
    call!(list, 25, &[bounded]);
    // Cross the scan's 64-parent block boundary. Parent zero emits one
    // child, then 21 cycles of (2, 3, 4) and one final pair.
    call!(list, 52, &[extended, 10, 0]);
    call!(list, 79, &[65, 1, 1]);
    call!(list, 53, &[extended, 10, 0]);
    call!(list, 54, &[extended, 10, 0, 1, result, 560]);
    // Route primitive zero through viewport one into slice zero. Primitive
    // one uses viewport zero and writes only the left half of slice one.
    h.host.words(160, &[1]);
    h.host
        .words(192, &[3, 0, 0, 0, 8, 0, 8, 0x10002, 28, 1, 0, 0, 1, 0]);
    let array = create!(Resource12, 27, 160, 0, 192, 4, 0);
    h.host.words(192, &[28, 5, 0, 0, 2, 0]);
    call!(dev, 20, &[array, 192, rtv]);
    call!(list, 25, &[layers]);
    call!(list, 46, &[1, 144, 1, 0]);
    h.host.words(
        192,
        &[0., 0., 4., 8., 0., 1., 4., 0., 4., 8., 0., 1.].map(f32::to_bits),
    );
    h.host.words(256, &[0, 0, 8, 8, 0, 0, 8, 8]);
    call!(list, 21, &[2, 192]);
    call!(list, 22, &[2, 256]);
    call!(list, 48, &[rtv, 304, 0, 0]);
    call!(list, 79, &[2, 1, 1]);
    h.host.memory[328..336].copy_from_slice(&array.to_le_bytes());
    h.host.words(336, &[u32::MAX, 4, 0x800]);
    call!(list, 26, &[1, 320]);
    h.host.memory[400..408].copy_from_slice(&array.to_le_bytes());
    h.host.words(448, &[0, 0, 0, 8, 1, 1]);
    for slice in 0..2 {
        h.host.words(416, &[slice]);
        h.host
            .words(360, &[1, 0, 9216 + slice * 512, 0, 28, 8, 1, 1, 256]);
        call!(list, 16, &[352, 0, 0, 0, 400, 448]);
    }
    // The mesh shader samples the last layer on the left and loads the
    // first layer on the right. Each supplies one channel to the full row.
    h.host.words(336, &[u32::MAX, 0x800, 0x40]);
    call!(list, 26, &[1, 320]);
    h.host.words(704, &[28, 5, 0x1688, 0, 0, 1, 0, 2, 0, 0]);
    call!(dev, 18, &[array, 704, cpu + 4 * step]);
    call!(dev, 20, &[color, 0, rtv]);
    call!(list, 25, &[array_reader]);
    call!(list, 32, &[6, gpu + 4 * step]);
    call!(list, 46, &[1, 144, 1, 0]);
    h.host
        .words(192, &[0., 0., 8., 8., 0., 1.].map(f32::to_bits));
    call!(list, 21, &[1, 192]);
    call!(list, 22, &[1, 256]);
    call!(list, 48, &[rtv, 304, 0, 0]);
    call!(list, 79, &[1, 1, 1]);
    h.host.memory[328..336].copy_from_slice(&color.to_le_bytes());
    h.host.words(336, &[u32::MAX, 4, 0x800]);
    call!(list, 26, &[1, 320]);
    h.host.memory[400..408].copy_from_slice(&color.to_le_bytes());
    h.host.words(416, &[0]);
    h.host.words(360, &[1, 0, 18944, 0, 28, 8, 1, 1, 256]);
    call!(list, 16, &[352, 0, 0, 0, 400, 448]);
    record_library_mesh(renderer, &mut p, &mut h, dev, list, rtv, upload_address).await?;
    call!(list, 9, &[]);
    h.host.memory[488..496].copy_from_slice(&list.to_le_bytes());
    Ok((p, h, queue, result))
}

async fn verify_mesh_dispatch(renderer: &mut Renderer) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let (mut p, mut h, queue, result) = record_mesh_dispatch(renderer).await?;
    p.invoke(&mut h, renderer, queue, 10, &[1, 488])
        .await
        .map_err(stage("mesh queue execution"))?;
    if renderer.statistics().readbacks != before {
        return Err(js("DispatchMesh required internal readback"));
    }
    p.invoke(&mut h, renderer, result, 8, &[0, 0, 64])
        .await
        .map_err(stage("mesh readback"))?;
    if h.bytes()[704..736] != bytemuck::cast_slice::<u32, u8>(&[1f32.to_bits(); 8])[..] {
        return Err(js(format!("mesh pixel UAV row {:?}", &h.bytes()[704..736])));
    }
    if h.bytes()[912..960]
        != bytemuck::cast_slice::<u32, u8>(&[0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0])[..]
    {
        return Err(js(format!(
            "indirect mesh UAV words {:?}",
            &h.bytes()[912..960]
        )));
    }
    if h.bytes()[688..700] != bytemuck::cast_slice::<u32, u8>(&[0, 1, 2])[..] {
        return Err(js(format!("mesh UAV words {:?}", &h.bytes()[688..700])));
    }
    if h.bytes()[752..768] != bytemuck::cast_slice::<u32, u8>(&[0, 17, 18, 19])[..] {
        return Err(js(format!(
            "typed mesh UAV words {:?}",
            &h.bytes()[752..768]
        )));
    }
    if h.bytes()[11776..11788] != [[0, 255, 255, 255]; 3].as_flattened()[..] {
        return Err(js(format!(
            "mesh texture UAV {:?}",
            &h.bytes()[11776..11788]
        )));
    }
    let black = [0u8, 0, 0, 255];
    for (offset, left, right) in [
        (10240, [32, 32, 255, 255], black),
        (10752, [96, 32, 255, 255], black),
        (6656, [64, 32, 255, 255], black),
        (11264, [128, 0, 255, 255], black),
        (18432, [64, 0, 255, 255], [64, 0, 255, 255]),
        (18944, [64, 8, 128, 255], [64, 8, 128, 255]),
        (9216, black, [32, 32, 255, 255]),
        (9728, [128, 0, 0, 255], black),
    ] {
        let row = &h.bytes()[offset..offset + 32];
        if row[..16] != [left; 4].as_flattened()[..] || row[16..] != [right; 4].as_flattened()[..] {
            return Err(js(format!("mesh slice at {offset} has {row:?}")));
        }
    }
    let word = |i: usize| u64::from_le_bytes(h.bytes()[i..i + 8].try_into().unwrap());
    if [word(736), word(744)] != [0x0000_0001_0000_0001; 2] {
        return Err(js(format!("parent visits {:?}", &h.bytes()[736..752])));
    }
    if word(32) != 1 || word(40) == 0 {
        return Err(js(format!(
            "mesh visibility {} samples {}",
            word(32),
            word(40)
        )));
    }
    let resident: [u64; 14] = std::array::from_fn(|i| word(768 + i * 8));
    if resident[5] != 3
        || resident[6] == 0
        || resident[7] == 0
        || resident[8..] != [0, 0, 0, 2, 9, 3]
    {
        return Err(js(format!("Resident mesh counters {resident:?}")));
    }
    let scanned: [u64; 3] = std::array::from_fn(|i| word(560 + (11 + i) * 8));
    if scanned != [65, 3 * 192, 192] {
        return Err(js(format!("Amplification scan counters {scanned:?}")));
    }
    let indirect: [u64; 14] = std::array::from_fn(|i| word(360 + i * 8));
    if indirect[8..] != [0, 0, 0, 0, 6, 2] {
        return Err(js(format!("Counted indirect mesh query {indirect:?}")));
    }
    let stats: [u64; 14] = std::array::from_fn(|i| word(48 + i * 8));
    if stats[..5] != [0; 5]
        || stats[5] != 3
        || stats[6] == 0
        || stats[7] == 0
        || stats[8..] != [0, 0, 0, 2, 9, 3]
        || h.bytes()[48..136] != h.bytes()[272..360]
        || h.bytes()[160..272].iter().any(|&byte| byte != 0)
    {
        return Err(js(format!(
            "Mesh query counters {stats:?}, legacy {:?}",
            &h.bytes()[272..360]
        )));
    }
    for groups in 0..=2 {
        let at = groups * 512;
        let expected: Vec<_> = (0..8)
            .flat_map(|x| {
                if x < groups * 4 {
                    [32u8, 32, 255, 255]
                } else {
                    [0, 0, 0, 255]
                }
            })
            .collect();
        if h.bytes()[at..at + 32] != expected {
            return Err(js(format!(
                "DispatchMesh({groups},1,1) first row {:?}",
                &h.bytes()[at..at + 32]
            )));
        }
    }
    // Both triangles reference the same vertices, but only the first
    // triangle survives. Its per-primitive color must reach every corner.
    if h.bytes()[7168..7200] != h.bytes()[1024..1056] {
        return Err(js(format!(
            "mesh primitive color or culling {:?}",
            &h.bytes()[7168..7200]
        )));
    }
    for (offset, expected) in [(19456, [64, 128, 255, 255]), (19968, [255, 128, 64, 255])] {
        if h.bytes()[offset..offset + 32] != [expected; 8].as_flattened()[..] {
            return Err(js(format!(
                "Library mesh at {offset}: {:?}",
                &h.bytes()[offset..offset + 32]
            )));
        }
    }
    let a = [191, 0, 255, 255];
    let b = [255, 0, 255, 255];
    let c = [255, 128, 255, 255];
    let empty = [0, 0, 0, 255];
    if h.bytes()[20480..20512] != [a, a, b, b, c, c, empty, empty].as_flattened()[..] {
        return Err(js(format!(
            "Library amplification: {:?}",
            &h.bytes()[20480..20512]
        )));
    }
    // Only primitive 255 survives, using the final three output vertices.
    // The line spans NDC -2..2 and clips to the same eight pixels.
    // Cull-only drops the first triangle and reuses the original vertices.
    for offset in [7680, 8192, 8704] {
        if h.bytes()[offset..offset + 32] != h.bytes()[1024..1056] {
            return Err(js(format!(
                "mesh output at {offset} {:?}",
                &h.bytes()[offset..offset + 32]
            )));
        }
    }
    for (offset, direct) in [(3584, 512), (4096, 1024)] {
        if h.bytes()[offset..offset + 32] != h.bytes()[direct..direct + 32] {
            return Err(js(format!(
                "Indirect mesh draw at {offset} produced {:?}",
                &h.bytes()[offset..offset + 32]
            )));
        }
    }
    // Parent 0 emits a single child. Parent 1 emits two. The top
    // row separates all three children. In the bottom row parent 1
    // must overwrite parent 0 at x=2,3. Sibling order at x=4,5 is free.
    let first = [64u8, 0, 255, 255];
    let second = [96, 0, 255, 255];
    let third = [96, 32, 255, 255];
    let black = [0, 0, 0, 255];
    let expected = [first, first, second, second, third, third, black, black];
    for top in [1536, 4608, 12288, 14336, 16384] {
        let bottom = top + 7 * 256;
        if h.bytes()[top..top + 32] != expected.as_flattened()[..]
            || h.bytes()[bottom..bottom + 16] != expected.as_flattened()[..16]
            || !h.bytes()[bottom + 16..bottom + 24]
                .chunks_exact(4)
                .all(|pixel| pixel == second || pixel == third)
            || h.bytes()[bottom + 24..bottom + 32] != expected.as_flattened()[16..24]
        {
            return Err(js(format!(
                "Amplification shader at {top} top {:?}, bottom {:?}",
                &h.bytes()[top..top + 32],
                &h.bytes()[bottom..bottom + 32]
            )));
        }
    }
    p.invoke(&mut h, renderer, result, 9, &[0, 0])
        .await
        .map_err(stage("mesh unmap"))?;
    Ok(())
}

// Exercise the same library and root with three programs. The first two select
// different mesh bodies from identical bytes. The last uses a parent and t5.
async fn record_library_mesh(
    renderer: &mut Renderer,
    p: &mut ringdx::direct3d11::abi::Process,
    h: &mut mapped_guest::Guest,
    dev: u64,
    list: u64,
    rtv: u64,
    address: u64,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::Interface;
    macro_rules! call {
        ($obj:expr,$slot:expr,$args:expr) => {
            p.invoke(h, renderer, $obj, $slot, $args)
                .await
                .map_err(stage(concat!(
                    "library mesh slot ",
                    stringify!($slot),
                    " line ",
                    line!()
                )))?
        };
    }
    macro_rules! query {
        ($obj:expr,$iid:ident) => {{
            h.host.memory[80..96].copy_from_slice(&Interface::$iid.iid());
            call!($obj, 0, &[80, 64]);
            h.host.pointer(64).map_err(js)?
        }};
    }
    let dev = query!(dev, Device12_5);
    let list = query!(list, GraphicsCommandList12_10);
    h.host.words(
        848,
        &[
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            88,
            1,
            36,
            u32::from_le_bytes(*b"RTS0"),
            44,
            1,
            1,
            24,
            0,
            0,
            0,
            3,
            0,
            36,
            5,
            2,
        ],
    );
    h.host.memory[80..96].copy_from_slice(&Interface::RootSignature12.iid());
    call!(dev, 16, &[0, 848, 88, 80, 64]);
    let root = h.host.pointer(64).map_err(js)?;
    let library = include_bytes!("../support/dxil/mesh.lib.dxil");
    let code = h.map_shader(library);
    let [
        simple,
        alternate,
        build,
        launch,
        color,
        first,
        second,
        third,
    ] = [
        "simple",
        "alternate",
        "build",
        "launch",
        "color",
        "a",
        "b",
        "c",
    ]
    .map(|s| {
        let name = s.encode_utf16().chain([0]).collect::<Vec<_>>();
        h.map_shader(bytemuck::cast_slice(&name))
    });
    let mut ptrs = |offset: usize, values: &[u64]| {
        h.host.memory[offset..][..values.len() * 8].copy_from_slice(bytemuck::cast_slice(values));
    };
    ptrs(848, &[root, code, library.len() as u64, 0, 0]);
    ptrs(
        896,
        &[
            1, 848, 5, 856, 22, 1024, 17, 1064, 29, 1152, 29, 1192, 29, 1232,
        ],
    );
    ptrs(1112, &[928, 944]);
    for (i, (program, entry, count)) in [
        (first, simple, 2),
        (second, alternate, 2),
        (third, build, 3),
    ]
    .into_iter()
    .enumerate()
    {
        let refs = 1280 + i * 24;
        ptrs(refs, &[entry, color, launch]);
        ptrs(1152 + i * 40, &[program, count, refs as u64, 2, 1112]);
    }
    h.host.words(1024, &[28, 0, 0, 0, 0, 0, 0, 0, 1]);
    h.host.words(1064, &[3, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    h.host.words(1360, &[4, 7, 896, 0]);
    h.host.memory[80..96].copy_from_slice(&Interface::StateObject12.iid());
    call!(dev, 62, &[1360, 80, 64]);
    let state = h.host.pointer(64).map_err(js)?;
    let properties = query!(state, StateObjectProperties12_2);
    h.host.memory[848..1376].fill(0xcd);
    call!(list, 30, &[root]);
    call!(list, 40, &[0, address]);
    for (program, offset) in [(first, 19456), (second, 19968), (third, 20480)] {
        h.host.words(848, &[1, 0]);
        call!(properties, 7, &[856, program]);
        call!(list, 84, &[848]);
        h.host.words(336, &[u32::MAX, 0x800, 4]);
        call!(list, 26, &[1, 320]);
        call!(list, 48, &[rtv, 304, 0, 0]);
        call!(list, 79, &[2, 1, 1]);
        h.host.words(336, &[u32::MAX, 4, 0x800]);
        call!(list, 26, &[1, 320]);
        h.host.words(360, &[1, 0, offset, 0, 28, 8, 1, 1, 256]);
        call!(list, 16, &[352, 0, 0, 0, 400, 448]);
    }
    call!(properties, 2, &[]);
    call!(state, 2, &[]);
    Ok(())
}
