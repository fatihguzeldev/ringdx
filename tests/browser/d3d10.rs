#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d10_guest(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
    ) -> Result<(), JsValue> {
        self.verify_d3d10_guest_revisions(canvas, &[false, true])
            .await
    }

    pub async fn verify_d3d10_guest_profile(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        revision1: bool,
    ) -> Result<(), JsValue> {
        self.verify_d3d10_guest_revisions(canvas, &[revision1])
            .await
    }

    pub async fn measure_d3d10_guest(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        revision1: bool,
        targets: u32,
        batches: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        if batches == 0 || !(targets == 1 || revision1 && targets == 4) {
            return Err(js("invalid D3D10 draw workload"));
        }
        self.measure_d3d10_workload(
            canvas,
            revision1,
            D3d10WorkloadKind::Blend(targets),
            batches,
            clock,
        )
        .await
    }

    pub async fn measure_d3d10_1_texture_workloads(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        batches: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        if batches == 0 {
            return Err(js("invalid D3D10.1 texture workload"));
        }
        self.measure_d3d10_workload(canvas, true, D3d10WorkloadKind::Textures, batches, clock)
            .await
    }
}

impl Probe {
    async fn verify_d3d10_guest_revisions(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        revisions: &[bool],
    ) -> Result<(), JsValue> {
        use ringdx::graphics::PointerWidth;
        let window = 1710;
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = async {
            for &revision1 in revisions {
                for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
                    // Keep the guest fixture's state out of each enclosing Wasm
                    // future. Unoptimized builds otherwise exhaust the stack
                    // inside the multisample software rasterizer.
                    Box::pin(verify_d3d10_draw(
                        &mut self.renderer,
                        window,
                        width,
                        revision1,
                        None,
                    ))
                    .await
                    .map_err(|error| {
                        js(format!(
                            "D3D10.{} {width:?}: {error:?}",
                            u8::from(revision1)
                        ))
                    })?;
                }
            }
            Ok(())
        }
        .await;
        let retired = self.renderer.unregister_present_window(window).map_err(js);
        result.and(retired)
    }

    async fn measure_d3d10_workload(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        revision1: bool,
        kind: D3d10WorkloadKind,
        batches: u32,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        let mut workload = D3d10DrawWorkload {
            kind,
            batches,
            clock,
            samples: Vec::new(),
        };
        let window = 1710;
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = Box::pin(verify_d3d10_draw(
            &mut self.renderer,
            window,
            ringdx::graphics::PointerWidth::Bits64,
            revision1,
            Some(&mut workload),
        ))
        .await;
        let retired = self.renderer.unregister_present_window(window).map_err(js);
        result.and(retired)?;
        Ok(workload.samples)
    }
}

#[derive(Clone, Copy)]
enum D3d10WorkloadKind {
    Blend(u32),
    Textures,
}

struct D3d10DrawWorkload<'a> {
    kind: D3d10WorkloadKind,
    batches: u32,
    clock: &'a js_sys::Function,
    samples: Vec<f64>,
}

impl D3d10DrawWorkload<'_> {
    const DRAWS: u32 = 10_000;

    fn now(&self, active: bool) -> Result<f64, JsValue> {
        self.clock
            .call1(&JsValue::UNDEFINED, &JsValue::from_bool(active))?
            .as_f64()
            .ok_or_else(|| js("invalid D3D10 workload clock"))
    }
}

fn shader_model_4(mut bytes: Vec<u8>, revision1: bool) -> Vec<u8> {
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let chunk = (0..word(28))
        .map(|index| word(32 + 4 * index as usize) as usize)
        .find(|&offset| matches!(&bytes[offset..offset + 4], b"SHDR" | b"SHEX"))
        .unwrap();
    let version = (word(chunk + 8) & !0xff) | 0x40 | u32::from(revision1);
    bytes[chunk + 8..chunk + 12].copy_from_slice(&version.to_le_bytes());
    bytes
}

async fn verify_d3d10_draw(
    renderer: &mut Renderer,
    window: u64,
    width: ringdx::graphics::PointerWidth,
    revision1: bool,
    workload: Option<&mut D3d10DrawWorkload<'_>>,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::abi::{Export, Interface, Process, ReturnValue, SwapChainMethod},
        dxgi::{AdapterDesc, Factory},
        graphics::PointerWidth,
    };
    let mut host = FeatureLevelGuest {
        width,
        memory: [0; 2048],
        interfaces: Vec::new(),
        window: Some((window, [4, 4])),
    };
    let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
    let mut process = Process::new(factory);
    let device_interface = if revision1 {
        Interface::D3d10Device1
    } else {
        Interface::D3d10Device
    };
    let sdk = if revision1 { 32 } else { 29 };
    let level = if revision1 { 0xa100 } else { 0xa000 };
    let plain_export = if revision1 {
        Export::D3D10CreateDevice1
    } else {
        Export::D3D10CreateDevice
    };
    let chain_export = if revision1 {
        Export::D3D10CreateDeviceAndSwapChain1
    } else {
        Export::D3D10CreateDeviceAndSwapChain
    };
    let mut words = vec![0, 0, 0, 0];
    if revision1 {
        words.push(level);
    }
    words.extend([sdk, 24]);
    let frame = host.export_frame(&words);
    let result = process
        .invoke_export(&mut host, renderer, plain_export, frame)
        .await
        .map_err(js)?;
    if result.value != ReturnValue::HResult(0)
        || width == PointerWidth::Bits32
            && result.x86_stack_argument_bytes != (words.len() * 4) as u32
    {
        return Err(js(format!(
            "D3D10 standalone creation {width:?} {level:#x}: {result:?}"
        )));
    }
    let standalone = host.pointer(24).map_err(js)?;
    if host.reference(standalone).map_err(js)?.interface() != device_interface {
        return Err(js("D3D10 standalone device interface"));
    }
    macro_rules! call {
        ($object:expr, $slot:expr, [$($arg:expr),* $(,)?]) => {
            process.invoke(&mut host, renderer, $object, $slot, &[$($arg),*]).await
                .map_err(|error| js(format!("{}:{} D3D10 slot {} failed: {error:?}", file!(), line!(), $slot)))?
        };
    }
    call!(standalone, 2, []);
    if revision1 && workload.is_none() {
        let shader = modern_shader_bytes::lod_pixel_shader(0x41, 3);
        host.memory[960..960 + shader.len()].copy_from_slice(&shader);
        for requested in [0x9100, 0x9200, 0x9300, 0xa000] {
            host.memory[24..32].fill(0xcd);
            let frame = host.export_frame(&[0, 0, 0, 0, requested, 32, 24]);
            let result = process
                .invoke_export(&mut host, renderer, plain_export, frame)
                .await
                .map_err(js)?;
            // The 9.x shader and conditional NPOT paths are not qualified.
            // A recognized request must fail atomically, never silently upgrade.
            if requested < 0xa000 {
                if result.value != ReturnValue::HResult(ringdx::direct3d11::Error::UNSUPPORTED.0)
                    || host.memory[24..32] != [0xcd; 8]
                {
                    return Err(js(
                        "failed D3D10.1 9.x request changed output or substituted a level",
                    ));
                }
                continue;
            }
            if result.value != ReturnValue::HResult(0) {
                return Err(js(format!("D3D10.1 {requested:#x} create: {result:?}")));
            }
            let selected = host.pointer(24).map_err(js)?;
            if call!(selected, 100, []) != u64::from(requested) {
                return Err(js("D3D10.1 silently changed the requested level"));
            }
            host.memory[48..56].fill(0xcc);
            if process
                .invoke(
                    &mut host,
                    renderer,
                    selected,
                    82,
                    &[960, shader.len() as u64, 48],
                )
                .await
                != Err(ringdx::direct3d11::Error::UNSUPPORTED)
                || host.memory[48..56] != [0xcc; 8]
            {
                return Err(js(format!(
                    "D3D10.1 {requested:#x} accepted SM4.1 LOD or changed output"
                )));
            }
            for (samples, expected) in [(1, 1), (32, 0)] {
                call!(selected, 91, [28, samples, 48]);
                if host.memory[48..52] != u32::to_le_bytes(expected) {
                    return Err(js(format!("D3D10.1 {requested:#x}, {samples} samples")));
                }
            }
            call!(selected, 2, []);
        }
    }

    let desc = 256;
    host.words(desc, &[4, 4, 60, 1, 28, 0, 0, 1, 0, 0x30, 1]);
    let pointer = host.pointer_bytes();
    let handle = desc + if pointer == 4 { 44 } else { 48 };
    host.memory[handle..handle + pointer].copy_from_slice(&window.to_le_bytes()[..pointer]);
    host.words(handle + pointer, &[1, 0, 0]);
    words.pop();
    words.extend([desc as u32, 24, 40]);
    let frame = host.export_frame(&words);
    let result = process
        .invoke_export(&mut host, renderer, chain_export, frame)
        .await
        .map_err(js)?;
    if result.value != ReturnValue::HResult(0) {
        return Err(js(format!(
            "D3D10 combined creation {width:?} {level:#x}: {result:?}"
        )));
    }
    let chain = host.pointer(24).map_err(js)?;
    let device = host.pointer(40).map_err(js)?;
    host.memory[64..80].copy_from_slice(&Interface::D3d10Device.iid());
    call!(chain, SwapChainMethod::GetDevice as u32, [64, 48]);
    if host.pointer(48).map_err(js)? != device
        || (revision1 && call!(device, 100, []) != u64::from(level))
    {
        return Err(js("D3D10 DXGI device identity or level"));
    }
    host.memory[64..80].copy_from_slice(&Interface::Device.iid());
    if process
        .invoke(&mut host, renderer, device, 0, &[64, 48])
        .await
        .is_ok()
        || host.pointer(48).map_err(js)? != 0
    {
        return Err(js("D3D10 exposes a D3D11 device"));
    }
    host.memory[64..80].copy_from_slice(&Interface::D3d10Texture2D.iid());
    call!(chain, SwapChainMethod::GetBuffer as u32, [0, 64, 80]);
    let target = host.pointer(80).map_err(js)?;
    call!(device, 75, [target, 0, 80]);
    let srv = host.pointer(80).map_err(js)?;
    call!(device, 4, [0, 1, 80]);
    if call!(srv, 1, []) != 2 || call!(srv, 2, []) != 1 {
        return Err(js("D3D10 SRV binding retained a guest reference"));
    }
    call!(device, 40, [0, 1, 48]);
    if host.pointer(48).map_err(js)? != srv || call!(srv, 2, []) != 1 {
        return Err(js("D3D10 SRV getter did not acquire its reference"));
    }
    call!(device, 76, [target, 0, 88]);
    call!(device, 24, [1, 88, 0]);
    call!(device, 40, [0, 1, 48]);
    if host.pointer(48).map_err(js)? != 0 {
        return Err(js("D3D10 output did not unbind alias view"));
    }

    let vertex = shader_model_4(
        modern_shader_bytes::position_only_vertex_shader(),
        revision1,
    );
    let pixel_bytes = if matches!(
        workload.as_ref().map(|workload| workload.kind),
        Some(D3d10WorkloadKind::Blend(_))
    ) {
        modern_shader_bytes::wide_render_targets_pixel_shader()
    } else {
        modern_shader_bytes::color_target_pixel_shader([0.25, 0.5, 0.75, 1.])
    };
    let pixel = shader_model_4(pixel_bytes, revision1);
    let vertex_start = 960;
    let pixel_start = vertex_start + vertex.len();
    host.memory[vertex_start..pixel_start].copy_from_slice(&vertex);
    host.memory[pixel_start..pixel_start + pixel.len()].copy_from_slice(&pixel);
    call!(device, 79, [vertex_start as u64, vertex.len() as u64, 80]);
    let vertex_shader = host.pointer(80).map_err(js)?;
    call!(device, 82, [pixel_start as u64, pixel.len() as u64, 80]);
    let pixel_shader = host.pointer(80).map_err(js)?;
    call!(device, 7, [vertex_shader]);
    call!(device, 5, [pixel_shader]);
    host.memory[352..361].copy_from_slice(b"POSITION\0");
    host.memory[368..368 + pointer].copy_from_slice(&352u64.to_le_bytes()[..pointer]);
    host.words(368 + pointer, &[0, 2, 0, 0, 0, 0]);
    call!(
        device,
        78,
        [368, 1, vertex_start as u64, vertex.len() as u64, 80]
    );
    let layout = host.pointer(80).map_err(js)?;
    call!(device, 11, [layout]);

    host.words(desc, &[48, 0, 1, 0, 0]);
    host.memory[432..432 + pointer].copy_from_slice(&448u64.to_le_bytes()[..pointer]);
    let positions = [-1.0f32, -1., 0., 1., -1., 3., 0., 1., 3., -1., 0., 1.];
    host.words(448, &positions.map(f32::to_bits));
    call!(device, 71, [desc as u64, 432, 80]);
    host.words(416, &[16, 0]);
    call!(device, 12, [0, 1, 80, 416, 420]);
    call!(device, 18, [4]);
    host.words(desc, &[3, 1, 0, 0, 0, 0, 1, 0, 0, 0]);
    call!(device, 85, [desc as u64, 80]);
    let raster = host.pointer(80).map_err(js)?;
    call!(device, 29, [raster]);
    host.words(desc, &[0, 0, 4, 4, 0, 1f32.to_bits()]);
    call!(device, 30, [1, desc as u64]);

    if let Some(workload) = workload {
        const DRAWS: u32 = D3d10DrawWorkload::DRAWS;
        const SAMPLE_MASK: u64 = u32::MAX as u64;
        let D3d10WorkloadKind::Blend(target_count) = workload.kind else {
            host.words(desc, &[4, 4, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0]);
            call!(device, 73, [desc as u64, 0, 80]);
            let staging = host.pointer(80).map_err(js)?;
            let view = host.pointer(88).map_err(js)?;
            D3d10TextureChecks {
                renderer,
                process: &mut process,
                host: &mut host,
                device,
                output: target,
                output_view: view,
                staging,
            }
            .verify(Some(workload))
            .await?;
            process.retire(&mut host);
            return Ok(());
        };
        let targets = 640;
        let target0 = host.pointer(88).map_err(js)?;
        host.memory[targets..targets + pointer].copy_from_slice(&target0.to_le_bytes()[..pointer]);
        let mut attachments = vec![target];
        for slot in 1..target_count {
            host.words(desc, &[4, 4, 1, 1, 28, 1, 0, 0, 0x20, 0, 0]);
            call!(device, 73, [desc as u64, 0, 80]);
            let texture = host.pointer(80).map_err(js)?;
            attachments.push(texture);
            call!(
                device,
                76,
                [texture, 0, (targets + slot as usize * pointer) as u64]
            );
        }
        call!(device, 24, [u64::from(target_count), targets as u64, 0]);
        host.words(desc, &[0; 4]);
        for slot in 0..target_count {
            let view = host
                .pointer((targets + slot as usize * pointer) as u64)
                .map_err(js)?;
            call!(device, 35, [view, desc as u64]);
        }
        let [stable, alternate] = if revision1 {
            let mut states = [0; 2];
            let masks = [[0xf; 8], [0x7, 0xe, 0xd, 0xb, 0xf, 0xf, 0xf, 0xf]];
            for (handle, masks) in states.iter_mut().zip(masks) {
                let mut state = [0; 66];
                state[1] = 1;
                for (row, mask) in state[2..].chunks_exact_mut(8).zip(masks) {
                    row.copy_from_slice(&[0, 2, 1, 1, 2, 1, 1, mask]);
                }
                host.words(desc, &state);
                call!(device, 99, [desc as u64, 80]);
                *handle = host.pointer(80).map_err(js)?;
            }
            states
        } else {
            host.words(desc, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 1, 2, 1, 1]);
            host.memory[desc + 60..desc + 68].fill(0x7);
            call!(device, 83, [desc as u64, 80]);
            [0, host.pointer(80).map_err(js)?]
        };
        for blend in [alternate, stable] {
            call!(device, 25, [blend, 0, SAMPLE_MASK]);
            call!(device, 15, [3, 1, 0, 0]);
        }
        renderer.wait().await.map_err(js)?;
        for batch in 0..workload.batches {
            let even = batch % 2 == 0;
            for changing in [!even, even] {
                let before = renderer.statistics();
                let started = workload.now(true)?;
                for draw in 0..DRAWS {
                    if changing {
                        let blend = if draw % 2 == 0 { alternate } else { stable };
                        call!(device, 25, [blend, 0, SAMPLE_MASK]);
                    }
                    call!(device, 15, [3, 1, 0, 0]);
                }
                let recorded = workload.now(true)?;
                call!(device, 70, []);
                let submitted = workload.now(true)?;
                renderer.wait().await.map_err(js)?;
                let completed = workload.now(false)?;
                let after = renderer.statistics();
                let draws = after.draws - before.draws;
                if after.readbacks != before.readbacks || draws != u64::from(DRAWS) {
                    return Err(js(format!(
                        "D3D10 workload drew {draws} times or used a hidden readback"
                    )));
                }
                workload.samples.extend([
                    f64::from(u8::from(changing)),
                    recorded - started,
                    submitted - recorded,
                    completed - submitted,
                    (after.batches - before.batches) as f64,
                    (after.render_passes - before.render_passes) as f64,
                    after.cached_pipelines as f64 - before.cached_pipelines as f64,
                    (after.geometry_bytes_uploaded - before.geometry_bytes_uploaded) as f64,
                ]);
            }
        }
        host.words(desc, &[4, 4, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0]);
        call!(device, 73, [desc as u64, 0, 80]);
        let staging = host.pointer(80).map_err(js)?;
        let pixels = [
            [32, 128, 0, 255],
            [64, 128, 0, 255],
            [96, 128, 0, 0],
            [128, 128, 0, 255],
        ];
        for (attachment, pixel) in attachments.into_iter().zip(pixels) {
            call!(device, 33, [staging, attachment]);
            call!(staging, 10, [0, 1, 0, 512]);
            check_d3d10_pixels(&host, "MRT workload", pixel)?;
            call!(staging, 11, [0]);
        }
        process.retire(&mut host);
        return Ok(());
    }

    host.words(desc, &[1, 0]);
    call!(device, 87, [desc as u64, 80]);
    let query = host.pointer(80).map_err(js)?;
    // One 4x4 primitive, varying only viewport, sample mask and depth.
    // Reuse both query handles to catch stale results across generations.
    host.words(desc, &[5, 0]);
    call!(device, 88, [desc as u64, 80]);
    let coverage = host.pointer(80).map_err(js)?;
    for (format, bind, view_method, output) in [(28, 0x20, 76, 104), (55, 0x40, 77, 112)] {
        host.words(desc, &[4, 4, 1, 1, format, 4, 0, 0, bind, 0, 0]);
        call!(device, 73, [desc as u64, 0, 80]);
        let texture = host.pointer(80).map_err(js)?;
        call!(device, view_method, [texture, 0, output]);
    }
    let dsv = host.pointer(112).map_err(js)?;
    call!(device, 24, [1, 104, dsv]);
    for (extent, mask, depth, expected) in [
        (4, 0, 1f32, 0),
        (1, 1, 1., 1),
        (4, 15, 1., 64),
        (4, 15, 0., 0),
    ] {
        host.words(desc, &[0, 0, extent, extent, 0, 1f32.to_bits()]);
        call!(device, 30, [1, desc as u64]);
        call!(device, 25, [0, 0, mask]);
        call!(device, 36, [dsv, 1, u64::from(depth.to_bits()), 0]);
        call!(query, 7, []);
        call!(coverage, 7, []);
        host.memory[512..524].fill(0xcc);
        for (handle, addr, bytes) in [(query, 512, 8), (coverage, 520, 4)] {
            let result = process
                .invoke(&mut host, renderer, handle, 9, &[addr, bytes, 1])
                .await;
            if result != Err(ringdx::direct3d11::Error::INVALID_CALL)
                || host.memory[512..524] != [0xcc; 12]
            {
                return Err(js("D3D10 DONOTFLUSH exposed an active query generation"));
            }
        }
        call!(device, 15, [3, 1, 0, 0]);
        call!(coverage, 8, []);
        call!(query, 8, []);
        for (handle, bytes, want) in [
            (query, 8, expected),
            (coverage, 4, u64::from(expected != 0)),
        ] {
            let mut got = None;
            for _ in 0..16 {
                host.memory[512..520].fill(0);
                if call!(handle, 9, [512, bytes, 0]) == 0 {
                    got = Some(u64::from_le_bytes(
                        host.memory[512..520].try_into().unwrap(),
                    ));
                    break;
                }
                renderer.wait().await.map_err(js)?;
            }
            if got != Some(want) {
                return Err(js(format!(
                    "D3D10 {bytes}-byte query {extent}x{extent}, mask={mask}, depth={depth}: {got:?}, want {want}"
                )));
            }
        }
    }
    call!(device, 25, [0, 0, u64::from(u32::MAX)]);
    call!(device, 24, [1, 88, 0]);
    let before = renderer.statistics().readbacks;
    call!(query, 7, []);
    call!(device, 15, [3, 1, 0, 0]);
    call!(query, 8, []);
    host.words(desc, &[4, 4, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0]);
    call!(device, 73, [desc as u64, 0, 80]);
    let staging = host.pointer(80).map_err(js)?;
    call!(device, 33, [staging, target]);
    if renderer.statistics().readbacks != before {
        return Err(js("D3D10 draw and copy caused a hidden readback"));
    }
    let mut counted = false;
    for _ in 0..16 {
        if call!(query, 9, [512, 8, 0]) == 0 {
            counted = u64::from_le_bytes(host.memory[512..520].try_into().unwrap()) == 16;
            break;
        }
        renderer.wait().await.map_err(js)?;
    }
    if !counted {
        return Err(js("D3D10 occlusion count differs"));
    }
    let sentinel = [0xaa; 8];
    host.memory[512..520].copy_from_slice(&sentinel);
    if call!(query, 9, [512, 0, 1]) != 0 || host.memory[512..520] != sentinel {
        return Err(js("D3D10 readiness-only query touched guest bytes"));
    }
    let texture_map = [0, 1, 0x100000, 512];
    check_d3d10_busy_map(&mut process, &mut host, renderer, staging, &texture_map).await?;
    finish_d3d10_map(&mut process, &mut host, renderer, staging, &texture_map).await?;
    check_d3d10_pixels(&host, "staging map", [64, 128, 191, 255])?;
    call!(staging, 11, [0]);

    host.words(desc, &[5, 0]);
    call!(device, 88, [desc as u64, 80]);
    let predicate = host.pointer(80).map_err(js)?;
    call!(predicate, 7, []);
    call!(predicate, 8, []);
    host.words(desc, &[4, 3, 0, 0x20000, 0]);
    call!(device, 71, [desc as u64, 0, 80]);
    let staging_buffer = host.pointer(80).map_err(js)?;
    let buffer_map = [1, 0x100000, 512];
    for value in [0x1234_5678, 0x9abc_def0] {
        host.words(desc, &[4, 0, 1, 0, 0]);
        host.words(448, &[value]);
        call!(device, 71, [desc as u64, 432, 80]);
        let source = host.pointer(80).map_err(js)?;
        // The predicate keeps the copy on the GPU even though its source was CPU-initialized.
        call!(device, 21, [predicate, 1]);
        call!(device, 33, [staging_buffer, source]);
        call!(device, 21, [0, 0]);
        check_d3d10_busy_map(
            &mut process,
            &mut host,
            renderer,
            staging_buffer,
            &buffer_map,
        )
        .await?;
    }
    finish_d3d10_map(
        &mut process,
        &mut host,
        renderer,
        staging_buffer,
        &buffer_map,
    )
    .await?;
    let bytes = host.pointer(512).map_err(js)? as usize;
    if host.memory[bytes..bytes + 4] != 0x9abc_def0u32.to_le_bytes() {
        return Err(js(
            "D3D10 DO_NOT_WAIT map published a superseded buffer revision",
        ));
    }
    call!(staging_buffer, 11, []);

    let dual_source = shader_model_4(modern_shader_bytes::dual_source_pixel_shader(), revision1);
    host.memory[vertex_start..vertex_start + dual_source.len()].copy_from_slice(&dual_source);
    call!(
        device,
        82,
        [vertex_start as u64, dual_source.len() as u64, 80]
    );
    let pixel_shader = host.pointer(80).map_err(js)?;
    call!(device, 5, [pixel_shader]);

    if revision1 {
        let mut state = [0u32; 66];
        state[1] = 1;
        state[2..10].copy_from_slice(&[1, 2, 1, 1, 2, 1, 1, 0xf]);
        state[10..18].copy_from_slice(&[1, 16, 1, 1, 18, 1, 1, 0xf]);
        host.words(desc, &state);
        let before = host.pointer(80).map_err(js)?;
        let invalid = process
            .invoke(&mut host, renderer, device, 99, &[desc as u64, 80])
            .await;
        if invalid != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
            || host.pointer(80).map_err(js)? != before
        {
            return Err(js(
                "D3D10.1 accepted dual-source blending at render target one",
            ));
        }
        state.copy_within(10..18, 2);
        state[10..18].fill(0);
        host.words(desc, &state);
        call!(device, 99, [desc as u64, 80]);
    } else {
        host.words(desc, &[0, 1, 0, 0, 0, 0, 0, 0, 0, 16, 1, 1, 18, 1, 1]);
        host.memory[desc + 60..desc + 68].fill(0xf);
        call!(device, 83, [desc as u64, 80]);
    }
    let blend = host.pointer(80).map_err(js)?;
    call!(device, 25, [blend, 0, u64::from(u32::MAX)]);

    for ordered in [false, true] {
        let before = renderer.statistics().readbacks;
        if ordered {
            call!(query, 7, []);
        }
        call!(device, 15, [3, 1, 0, 0]);
        if ordered {
            call!(query, 8, []);
        }
        call!(device, 33, [staging, target]);
        if renderer.statistics().readbacks != before {
            return Err(js("D3D10 dual-source blend caused a hidden readback"));
        }
        call!(staging, 10, [0, 1, 0, 512]);
        check_d3d10_pixels(&host, "dual-source blend", [64, 64, 96, 128])?;
        call!(staging, 11, [0]);
    }
    if revision1 {
        let rtv0 = host.pointer(88).map_err(js)?;
        host.words(desc, &[4, 4, 1, 1, 28, 1, 0, 0, 0x20, 0, 0]);
        call!(device, 73, [desc as u64, 0, 80]);
        let target1 = host.pointer(80).map_err(js)?;
        let targets = 640;
        let rtv0_bytes = rtv0.to_le_bytes();
        host.memory[targets..targets + pointer].copy_from_slice(&rtv0_bytes[..pointer]);
        call!(device, 76, [target1, 0, (targets + pointer) as u64]);
        call!(device, 24, [2, targets as u64, 0]);
        let mut state = [0u32; 66];
        state[1] = 1;
        state[2..10].copy_from_slice(&[1, 2, 1, 1, 2, 1, 1, 0xf]);
        state[10..18].copy_from_slice(&[1, 5, 1, 1, 2, 1, 1, 0xf]);
        host.words(desc, &state);
        call!(device, 99, [desc as u64, 80]);
        let independent = host.pointer(80).map_err(js)?;
        call!(independent, 8, [768]);
        if host.memory[768..1032] != host.memory[desc..desc + 264] {
            return Err(js("D3D10.1 did not retain all independent blend rows"));
        }
        call!(device, 25, [independent, 0, u64::from(u32::MAX)]);
        call!(device, 15, [3, 1, 0, 0]);
        for (attachment, expected) in [(target, [255, 128, 128, 255]), (target1, [32, 64, 96, 128])]
        {
            call!(device, 33, [staging, attachment]);
            call!(staging, 10, [0, 1, 0, 512]);
            check_d3d10_pixels(&host, "independent blend", expected)?;
            call!(staging, 11, [0]);
        }
        call!(device, 24, [1, targets as u64, 0]);
        call!(device, 25, [0, 0, u64::from(u32::MAX)]);

        // Additive draws must round on every write. Rounding once at
        // resolve would give 2,2 instead of 0,4 after the fourth draw.
        let thresholds = modern_shader_bytes::sm41_rounding_shader();
        host.memory[vertex_start..vertex_start + thresholds.len()].copy_from_slice(&thresholds);
        call!(
            device,
            82,
            [vertex_start as u64, thresholds.len() as u64, 80]
        );
        let shader = host.pointer(80).map_err(js)?;
        call!(device, 5, [shader]);
        state[2..10].copy_from_slice(&[1, 2, 2, 1, 2, 2, 1, 15]);
        host.words(desc, &state);
        call!(device, 99, [desc as u64, 80]);
        let additive = host.pointer(80).map_err(js)?;
        call!(device, 25, [additive, 0, u64::from(u32::MAX)]);
        host.words(desc, &[0; 4]);
        call!(device, 35, [rtv0, desc as u64]);
        for n in 1..=4 {
            call!(device, 15, [3, 1, 0, 0]);
            call!(device, 33, [staging, target]);
            call!(staging, 10, [0, 1, 0, 512]);
            check_d3d10_pixels(
                &host,
                "rounded additive blend and subnormal multiply",
                [0, n, 0, 255],
            )?;
            call!(staging, 11, [0]);
        }
        call!(device, 25, [0, 0, u64::from(u32::MAX)]);
        call!(device, 5, [pixel_shader]);
        host.words(desc, &[2, 2, 1, 12, 28, 1, 0, 0, 8, 0, 4]);
        call!(device, 73, [desc as u64, 0, 80]);
        let cube = host.pointer(80).map_err(js)?;
        let srv_before = host.pointer(80).map_err(js)?;
        let view_bytes = [28, 10, 0, 1, 6, 1];
        for (first, count) in [(5, 1), (6, u32::MAX), (12, 1)] {
            host.words(desc, &[28, 10, 0, 1, first, count]);
            if process
                .invoke(&mut host, renderer, device, 98, &[cube, desc as u64, 80])
                .await
                != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
                || host.pointer(80).map_err(js)? != srv_before
            {
                return Err(js("D3D10.1 accepted an invalid cube face interval"));
            }
        }
        host.words(desc, &view_bytes);
        if process
            .invoke(&mut host, renderer, device, 75, &[cube, desc as u64, 80])
            .await
            != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
        {
            return Err(js(
                "D3D10 accepted a 10.1 view selector through the base method",
            ));
        }
        call!(device, 98, [cube, desc as u64, 80]);
        let cube_view = host.pointer(80).map_err(js)?;
        if host.reference(cube_view).map_err(js)?.interface() != Interface::D3d10ShaderResourceView1
        {
            return Err(js("D3D10.1 cube view identity"));
        }
        for slot in [8, 9] {
            call!(cube_view, slot, [768]);
            if host.memory[768..792] != host.memory[desc..desc + 24] {
                return Err(js("D3D10.1 cube descriptor projection"));
            }
        }
        call!(device, 4, [4, 1, 80]);
        host.words(desc, &[0, 3, 3, 3, 0, 1, 8, 0, 0, 0, 0, 0, 1f32.to_bits()]);
        call!(device, 86, [desc as u64, 80]);
        call!(device, 6, [2, 1, 80]);
        for (face, direction, expected) in [
            (6, [1., 0., 0.], [17, 37, 117, 255]),
            (11, [0., 0., -1.], [83, 153, 223, 255]),
        ] {
            for pixel in host.memory[704..720].chunks_exact_mut(4) {
                pixel.copy_from_slice(&expected);
            }
            call!(device, 34, [cube, face, 0, 704, 8, 16]);
            let shader = modern_shader_bytes::cube_array_face_pixel_shader(direction);
            host.memory[vertex_start..vertex_start + shader.len()].copy_from_slice(&shader);
            call!(device, 82, [vertex_start as u64, shader.len() as u64, 80]);
            let pixel = host.pointer(80).map_err(js)?;
            call!(device, 5, [pixel]);
            call!(device, 15, [3, 1, 0, 0]);
            call!(device, 33, [staging, target]);
            call!(staging, 10, [0, 1, 0, 512]);
            check_d3d10_pixels(&host, &format!("cube array face {face}"), expected)?;
            call!(staging, 11, [0]);
        }
        D3d10TextureChecks {
            renderer,
            process: &mut process,
            host: &mut host,
            device,
            output: target,
            output_view: rtv0,
            staging,
        }
        .verify(None)
        .await?;
    }
    call!(chain, SwapChainMethod::Present as u32, [0, 0]);
    if !revision1 {
        // Keep only the live RTV, then check the old image through an independent copy.
        let rtv = host.pointer(88).map_err(js)?;
        call!(device, 69, []);
        call!(device, 33, [staging, target]);
        call!(srv, 2, []);
        call!(target, 2, []);
        let resize = SwapChainMethod::ResizeBuffers as u32;
        let args = [1, 8, 8, 28, 0];
        if process
            .invoke(&mut host, renderer, chain, resize, &args)
            .await
            != Err(ringdx::direct3d11::Error::INVALID_CALL)
        {
            return Err(js("D3D10 ResizeBuffers did not reject the live RTV"));
        }
        call!(rtv, 2, []);
        call!(chain, resize, [1, 8, 8, 28, 0]);
        call!(staging, 10, [0, 1, 0, 512]);
        check_d3d10_pixels(&host, "retired backbuffer", [64, 64, 96, 128])?;
        call!(staging, 11, [0]);
    }
    process.retire(&mut host);
    Ok(())
}

struct D3d10TextureChecks<'a> {
    renderer: &'a mut Renderer,
    process: &'a mut ringdx::direct3d11::abi::Process,
    host: &'a mut FeatureLevelGuest,
    device: u64,
    output: u64,
    output_view: u64,
    staging: u64,
}

impl D3d10TextureChecks<'_> {
    const DESC: usize = 256;
    const HANDLE: u64 = 80;
    const VALUES: usize = 704;
    const SHADER: usize = 960;
    const RGBA8: u32 = 28;

    async fn call(&mut self, receiver: u64, slot: u32, args: &[u64]) -> Result<u64, JsValue> {
        self.process
            .invoke(self.host, self.renderer, receiver, slot, args)
            .await
            .map_err(|error| {
                js(format!(
                    "D3D10.1 texture check slot {slot}, {args:?}: {error:?}"
                ))
            })
    }

    async fn device(&mut self, slot: u32, args: &[u64]) -> Result<(), JsValue> {
        self.call(self.device, slot, args).await.map(drop)
    }

    async fn create(&mut self, slot: u32, args: &[u64]) -> Result<u64, JsValue> {
        self.device(slot, args).await?;
        self.host.pointer(Self::HANDLE).map_err(js)
    }

    async fn bind(&mut self, slot: u32, index: u64, object: u64) -> Result<(), JsValue> {
        let width = self.host.pointer_bytes();
        let start = Self::HANDLE as usize;
        self.host.memory[start..start + width].copy_from_slice(&object.to_le_bytes()[..width]);
        self.device(slot, &[index, 1, Self::HANDLE]).await
    }

    async fn pixel(&mut self, code: Vec<u8>) -> Result<u64, JsValue> {
        let code = shader_model_4(code, true);
        self.host.memory[Self::SHADER..Self::SHADER + code.len()].copy_from_slice(&code);
        self.create(82, &[Self::SHADER as u64, code.len() as u64, Self::HANDLE])
            .await
    }

    async fn color_target(&mut self, view: u64) -> Result<(), JsValue> {
        let width = self.host.pointer_bytes();
        let start = Self::HANDLE as usize;
        self.host.memory[start..start + width].copy_from_slice(&view.to_le_bytes()[..width]);
        self.device(24, &[1, Self::HANDLE, 0]).await
    }

    async fn observe(
        &mut self,
        source: u64,
        samples: u32,
        expected: [u8; 4],
        reads_before: u64,
    ) -> Result<(), JsValue> {
        if samples > 1 {
            self.device(38, &[self.output, 0, source, 0, u64::from(Self::RGBA8)])
                .await?;
        }
        self.device(33, &[self.staging, self.output]).await?;
        if self.renderer.statistics().readbacks != reads_before {
            return Err(js(
                "D3D10.1 texture draw or resolve caused a hidden readback",
            ));
        }
        self.call(self.staging, 10, &[0, 1, 0, 512]).await?;
        let checked = check_d3d10_pixels_with_tolerance(
            self.host,
            "texture check",
            expected,
            u8::from(samples > 1),
        );
        self.call(self.staging, 11, &[0]).await?;
        checked
    }

    async fn verify(
        &mut self,
        mut workload: Option<&mut D3d10DrawWorkload<'_>>,
    ) -> Result<(), JsValue> {
        self.verify_shadows(workload.as_deref_mut()).await?;
        self.verify_multisampling(workload).await?;
        self.color_target(self.output_view).await
    }

    async fn verify_shadows(
        &mut self,
        mut workload: Option<&mut D3d10DrawWorkload<'_>>,
    ) -> Result<(), JsValue> {
        const R16_UNORM: u32 = 56;
        self.host
            .words(Self::DESC, &[2, 2, 1, 18, R16_UNORM, 1, 0, 0, 8, 0, 4]);
        let array = self
            .create(73, &[Self::DESC as u64, 0, Self::HANDLE])
            .await?;
        for (face, depths) in [
            (0, [0x4000_u16; 4]),
            (6, [0xc000; 4]),
            (8, [0x4000, 0xc000, 0xc000, 0x4000]),
            (12, [0x4000; 4]),
            (17, [0xc000; 4]),
        ] {
            self.host.memory[Self::VALUES..Self::VALUES + 8]
                .copy_from_slice(bytemuck::bytes_of(&depths));
            self.device(34, &[array, face, 0, Self::VALUES as u64, 4, 8])
                .await?;
        }
        self.host.words(Self::DESC, &[R16_UNORM, 10, 0, 1, 6, 2]);
        let view = self
            .create(98, &[array, Self::DESC as u64, Self::HANDLE])
            .await?;
        self.bind(4, 4, view).await?;
        self.color_target(self.output_view).await?;
        self.device(25, &[0, 0, u64::from(u32::MAX)]).await?;

        let mut samplers = [0; 2];
        for (sampler, filter) in samplers.iter_mut().zip([0x80, 0x94]) {
            self.host.words(
                Self::DESC,
                &[filter, 3, 3, 3, 0, 1, 4, 0, 0, 0, 0, 0, 1f32.to_bits()],
            );
            *sampler = self.create(86, &[Self::DESC as u64, Self::HANDLE]).await?;
        }
        let controls = [
            ([0., 1., 0., 0.], false, samplers[1], 128),
            ([1., 0., 0., 0.], true, samplers[0], 255),
            ([1., 0., 0., 1.], true, samplers[0], 0),
            ([0., 0., -1., 1.], true, samplers[0], 255),
        ];
        for (case, (coordinates, level_zero, sampler, expected)) in controls.into_iter().enumerate()
        {
            self.bind(6, 2, sampler).await?;
            let shader = self
                .pixel(modern_shader_bytes::comparison_pixel_shader(
                    10,
                    coordinates,
                    0.5,
                    level_zero,
                ))
                .await?;
            self.device(5, &[shader]).await?;
            let reads = self.renderer.statistics().readbacks;
            if case == 0
                && let Some(workload) = workload.as_deref_mut()
            {
                let width = self.host.pointer_bytes();
                let start = Self::HANDLE as usize;
                self.host.memory[start..start + width]
                    .copy_from_slice(&view.to_le_bytes()[..width]);
                self.measure_draws(workload, 0, 4, &[4, 1, Self::HANDLE])
                    .await?;
            } else {
                self.device(15, &[3, 1, 0, 0]).await?;
            }
            self.observe(self.output, 1, [expected; 4], reads)
                .await
                .map_err(|error| js(format!("D3D10.1 cube shadow {coordinates:?}: {error:?}")))?;
        }
        self.bind(4, 4, 0).await?;
        self.bind(6, 2, 0).await
    }

    async fn verify_multisampling(
        &mut self,
        mut workload: Option<&mut D3d10DrawWorkload<'_>>,
    ) -> Result<(), JsValue> {
        let mut reported = Vec::new();
        for count in 1..=32 {
            let start = Self::HANDLE as usize;
            self.host.memory[start..start + 4].fill(0xa5);
            self.device(91, &[u64::from(Self::RGBA8), count, Self::HANDLE])
                .await?;
            let quality =
                u32::from_le_bytes(self.host.memory[start..start + 4].try_into().unwrap());
            if quality == 0xa5a5_a5a5 || (matches!(count, 1 | 4) && quality == 0) {
                return Err(js(format!(
                    "D3D10.1 RGBA8 sample count {count} reports {quality} quality levels"
                )));
            }
            if quality != 0 {
                reported.push(count as u32);
            }
        }

        const PIPELINE_MASK: u32 = 0x67;
        const SHADER_MASK: u32 = 0xa5;
        let coverage = self
            .pixel(modern_shader_bytes::coverage_output_pixel_shader(
                SHADER_MASK,
            ))
            .await?;
        let sample_frequency = self
            .pixel(modern_shader_bytes::system_value_pixel_shader(
                "SV_SampleIndex",
                10,
                0,
            ))
            .await?;
        for count in reported {
            let (source, view) = if count == 1 {
                (self.output, self.output_view)
            } else {
                self.host.words(
                    Self::DESC,
                    &[4, 4, 1, 1, Self::RGBA8, count, 0, 0, 0x20, 0, 0],
                );
                let source = self
                    .create(73, &[Self::DESC as u64, 0, Self::HANDLE])
                    .await?;
                let view = self.create(76, &[source, 0, Self::HANDLE]).await?;
                (source, view)
            };
            self.color_target(view).await?;
            let active = ((PIPELINE_MASK & SHADER_MASK) & (u32::MAX >> (32 - count))).count_ones();
            let average = |samples| ((samples * 255 + count / 2) / count) as u8;
            // Covered samples are transparent green. Remaining samples retain opaque blue.
            let uncovered = average(count - active);
            for (shader, mask, expected) in [
                (
                    coverage,
                    PIPELINE_MASK,
                    [0, average(active), uncovered, uncovered],
                ),
                (
                    sample_frequency,
                    u32::MAX,
                    [average(count - 1), average(1), 0, 255],
                ),
            ] {
                self.host
                    .words(Self::VALUES, &[0, 0, 1f32.to_bits(), 1f32.to_bits()]);
                self.device(35, &[view, Self::VALUES as u64]).await?;
                self.device(25, &[0, 0, u64::from(mask)]).await?;
                self.device(5, &[shader]).await?;
                let reads = self.renderer.statistics().readbacks;
                if shader == coverage
                    && let Some(workload) = workload.as_deref_mut()
                {
                    self.measure_draws(workload, count, 25, &[0, 0, u64::from(mask)])
                        .await?;
                } else {
                    self.device(15, &[3, 1, 0, 0]).await?;
                }
                self.observe(source, count, expected, reads)
                    .await
                    .map_err(|error| {
                        js(format!(
                            "D3D10.1 {count}x sample test, mask {mask:#x}: {error:?}"
                        ))
                    })?;
            }
        }
        Ok(())
    }

    async fn measure_draws(
        &mut self,
        workload: &mut D3d10DrawWorkload<'_>,
        tag: u32,
        binding: u32,
        arguments: &[u64],
    ) -> Result<(), JsValue> {
        self.renderer.wait().await.map_err(js)?;
        for _ in 0..workload.batches {
            let before = self.renderer.statistics();
            let started = workload.now(true)?;
            for _ in 0..D3d10DrawWorkload::DRAWS {
                self.device(binding, arguments).await?;
                self.device(15, &[3, 1, 0, 0]).await?;
            }
            let recorded = workload.now(true)?;
            self.device(70, &[]).await?;
            let submitted = workload.now(true)?;
            self.renderer.wait().await.map_err(js)?;
            let completed = workload.now(false)?;
            let after = self.renderer.statistics();
            if after.readbacks != before.readbacks
                || after.draws - before.draws != u64::from(D3d10DrawWorkload::DRAWS)
            {
                return Err(js(format!(
                    "D3D10.1 texture workload {tag} changed the draw count or read back GPU data"
                )));
            }
            workload.samples.extend([
                f64::from(tag),
                recorded - started,
                submitted - recorded,
                completed - submitted,
                (after.batches - before.batches) as f64,
                (after.render_passes - before.render_passes) as f64,
                after.cached_pipelines as f64 - before.cached_pipelines as f64,
                (after.geometry_bytes_uploaded - before.geometry_bytes_uploaded) as f64,
            ]);
        }
        Ok(())
    }
}

async fn check_d3d10_busy_map(
    process: &mut ringdx::direct3d11::abi::Process,
    host: &mut FeatureLevelGuest,
    renderer: &mut Renderer,
    resource: u64,
    arguments: &[u64],
) -> Result<(), JsValue> {
    let output = *arguments.last().unwrap() as usize;
    host.memory[output..output + 16].fill(0xab);
    let busy = process
        .invoke(host, renderer, resource, 10, arguments)
        .await;
    if busy != Err(ringdx::direct3d11::Error::WAS_STILL_DRAWING)
        || host.memory[output..output + 16] != [0xab; 16]
    {
        return Err(js(format!(
            "D3D10 busy map touched its output or returned {busy:?}"
        )));
    }
    Ok(())
}

async fn finish_d3d10_map(
    process: &mut ringdx::direct3d11::abi::Process,
    host: &mut FeatureLevelGuest,
    renderer: &mut Renderer,
    resource: u64,
    arguments: &[u64],
) -> Result<(), JsValue> {
    for _ in 0..16 {
        renderer.wait().await.map_err(js)?;
        match process
            .invoke(host, renderer, resource, 10, arguments)
            .await
        {
            Ok(0) => return Ok(()),
            Err(ringdx::direct3d11::Error::WAS_STILL_DRAWING) => {}
            result => return Err(js(format!("D3D10 DO_NOT_WAIT map failed: {result:?}"))),
        }
    }
    Err(js("D3D10 DO_NOT_WAIT map never completed"))
}

fn check_d3d10_pixels(
    host: &FeatureLevelGuest,
    case: &str,
    expected: [u8; 4],
) -> Result<(), JsValue> {
    check_d3d10_pixels_with_tolerance(host, case, expected, 0)
}

fn check_d3d10_pixels_with_tolerance(
    host: &FeatureLevelGuest,
    case: &str,
    expected: [u8; 4],
    tolerance: u8,
) -> Result<(), JsValue> {
    let pointer = host.pointer_bytes();
    let pixels = host.pointer(512).map_err(js)? as usize;
    let pitch = u32::from_le_bytes(
        host.memory[512 + pointer..516 + pointer]
            .try_into()
            .unwrap(),
    ) as usize;
    for y in 0..4 {
        for x in 0..4 {
            let start = pixels + y * pitch + x * 4;
            if host.memory[start..start + 4]
                .iter()
                .zip(expected)
                .any(|(actual, expected)| actual.abs_diff(expected) > tolerance)
            {
                return Err(js(format!(
                    "D3D10 {case} pixel {x},{y}: got {:?}, expected {expected:?} within {tolerance}",
                    &host.memory[start..start + 4]
                )));
            }
        }
    }
    Ok(())
}
