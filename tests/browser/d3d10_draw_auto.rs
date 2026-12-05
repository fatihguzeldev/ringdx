#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d10_draw_auto(
        &mut self,
        activity: &js_sys::Function,
    ) -> Result<u32, JsValue> {
        use ringdx::graphics::PointerWidth;

        let mut verified = 0;
        for (index, revision1) in [false, true].into_iter().enumerate() {
            let mut supported = None;
            for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
                let actual = verify_d3d10_draw_auto_guest(&mut self.renderer, activity, width, revision1).await?;
                if supported.replace(actual).is_some_and(|previous| previous != actual) {
                    return Err(js(format!("D3D10 DrawAuto device eligibility changed with guest pointer width (10.1={revision1})")));
                }
            }
            if supported == Some(true) {
                verified |= 1 << index;
            }
        }
        Ok(verified)
    }
}

async fn verify_d3d10_draw_auto_guest(
    renderer: &mut Renderer,
    activity: &js_sys::Function,
    width: ringdx::graphics::PointerWidth,
    revision1: bool,
) -> Result<bool, JsValue> {
    use ringdx::{
        direct3d11::{
            Error,
            abi::{Export, Frame, Process, ReturnValue},
        },
        dxgi::{AdapterDesc, Factory},
        graphics::PointerWidth,
    };

    const CAPTURED: u32 = 8193;
    const PRODUCED: u32 = CAPTURED * 2;
    const STRIDE: u32 = 32;
    const RASTER_OUTPUT_CAPACITY: u32 = 128;
    const DESC: usize = 256;
    const DEVICE_OUT: u32 = 24;
    const OUT: u64 = 64;
    const SOURCE: usize = 1024;
    const POSITION_NAME: usize = 384;
    const COLOR_NAME: usize = 396;
    const DECL: usize = 416;
    const VERTEX_BINDING: usize = 496;
    const WORDS: usize = 512;

    let mut host = FeatureLevelGuest {
        width,
        memory: [0; 2048],
        interfaces: Vec::new(),
        window: None,
    };
    let mut process = Process::new(Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?);
    let (export, args) = if revision1 {
        (
            Export::D3D10CreateDevice1,
            &[0, 0, 0, 0, 0xa100, 32, DEVICE_OUT][..],
        )
    } else {
        (Export::D3D10CreateDevice, &[0, 0, 0, 0, 29, DEVICE_OUT][..])
    };
    let frame = host.export_frame(args);
    let status = process
        .invoke_export(&mut host, renderer, export, frame)
        .await
        .map_err(js)?;
    if status.value == ReturnValue::HResult(Error::UNSUPPORTED.0) {
        let published = host.pointer(u64::from(DEVICE_OUT)).map_err(js)? != 0
            || !host.interfaces.is_empty();
        process.retire(&mut host);
        if published {
            return Err(js(format!(
                "unsupported D3D10 DrawAuto device published a guest handle ({width:?}, 10.1={revision1})"
            )));
        }
        return Ok(false);
    }
    if status.value != ReturnValue::HResult(0) {
        return Err(js(format!(
            "D3D10 DrawAuto device creation ({width:?}, 10.1={revision1}): {status:?}"
        )));
    }
    let device = host.pointer(u64::from(DEVICE_OUT)).map_err(js)?;
    let pointer = host.pointer_bytes();
    let store_pointer = |host: &mut FeatureLevelGuest, offset: usize, value: u64| {
        host.memory[offset..offset + pointer].copy_from_slice(&value.to_le_bytes()[..pointer]);
    };
    let sample = || -> Result<[f64; 4], JsValue> {
        let counts = js_sys::Array::from(&activity.call0(&JsValue::UNDEFINED)?);
        let mut values = [0.; 4];
        for (index, value) in values.iter_mut().enumerate() {
            *value = counts
                .get(index as u32)
                .as_f64()
                .ok_or_else(|| js("DrawAuto instrumentation returned a nonnumeric counter"))?;
        }
        Ok(values)
    };
    let build = async {
        macro_rules! call {
            ($object:expr, $slot:expr, [$($arg:expr),* $(,)?]) => {
                process.invoke(&mut host, renderer, $object, $slot, &[$($arg),*]).await
                    .map_err(|error| js(format!("D3D10 DrawAuto slot {} line {} ({width:?}, 10.1={revision1}): {error:?}", $slot, line!())))?
            };
        }
        macro_rules! shader {
            ($bytecode:expr, $slot:expr $(, $output:expr)?) => {{
                let code = shader_model_4($bytecode, revision1);
                host.memory[SOURCE..SOURCE + code.len()].copy_from_slice(&code);
                call!(device, $slot, [SOURCE as u64, code.len() as u64, $($output, 2, u64::from(STRIDE),)? OUT]);
                host.pointer(OUT).map_err(js)?
            }};
        }

        let [producer_code, capture_code] = modern_shader_bytes::draw_auto_stream_shaders(PRODUCED - 1);
        let producer = shader!(producer_code, 79);
        host.memory[POSITION_NAME..POSITION_NAME + 12].copy_from_slice(b"SV_Position\0");
        host.memory[COLOR_NAME..COLOR_NAME + 6].copy_from_slice(b"COLOR\0");
        for (index, name) in [POSITION_NAME, COLOR_NAME].into_iter().enumerate() {
            let record = DECL + index * (pointer + 8);
            store_pointer(&mut host, record, name as u64);
            host.words(record + pointer, &[0, 4 << 8]);
        }
        let capture = shader!(capture_code, 81, DECL as u64);
        let consumer_code = shader_model_4(modern_shader_bytes::geometry_vertex_shader(), revision1);
        let consumer = shader!(consumer_code.clone(), 79);

        host.memory[POSITION_NAME..POSITION_NAME + 9].copy_from_slice(b"POSITION\0");
        for (index, name) in [POSITION_NAME, COLOR_NAME].into_iter().enumerate() {
            let record = DECL + index * (pointer + 24);
            store_pointer(&mut host, record, name as u64);
            host.words(record + pointer, &[0, 2, 0, index as u32 * 16, 0, 0]);
        }
        call!(device, 78, [DECL as u64, 2, SOURCE as u64, consumer_code.len() as u64, OUT]);
        let layout = host.pointer(OUT).map_err(js)?;
        let geometry = shader!(modern_shader_bytes::geometry_point_to_quad_shader(RASTER_OUTPUT_CAPACITY), 80);
        let pixel = shader!(modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.]), 82);

        host.words(DESC, &[(CAPTURED + 2) * STRIDE, 0, 0x11, 0, 0]); // VERTEX_BUFFER | STREAM_OUTPUT
        call!(device, 71, [DESC as u64, 0, OUT]);
        let feedback = host.pointer(OUT).map_err(js)?;
        host.words(DESC, &[3 * STRIDE, 3, 0, 0x20000, 0]);
        call!(device, 71, [DESC as u64, 0, OUT]);
        let captured = host.pointer(OUT).map_err(js)?;
        host.words(DESC, &[16, 8, 1, 1, 28, 1, 0, 0, 0x20, 0, 0]);
        call!(device, 73, [DESC as u64, 0, OUT]);
        let render_target = host.pointer(OUT).map_err(js)?;
        call!(device, 76, [render_target, 0, OUT]);
        let target_view = host.pointer(OUT).map_err(js)?;
        host.words(DESC, &[16, 8, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0]);
        call!(device, 73, [DESC as u64, 0, OUT]);
        let pixels = host.pointer(OUT).map_err(js)?;
        host.words(DESC, &[3, 1, 0, 0, 0, 0, 1, 0, 0, 0]); // SOLID, CULL_NONE
        call!(device, 85, [DESC as u64, OUT]);
        let raster = host.pointer(OUT).map_err(js)?;
        host.words(DESC, &[6, 0]); // D3D10_QUERY_SO_STATISTICS
        call!(device, 87, [DESC as u64, OUT]);
        let stream_stats = host.pointer(OUT).map_err(js)?;
        host.words(DESC, &[4, 0]); // D3D10_QUERY_PIPELINE_STATISTICS
        call!(device, 87, [DESC as u64, OUT]);
        let pipeline_stats = host.pointer(OUT).map_err(js)?;

        call!(device, 18, [1]); // POINTLIST
        call!(device, 7, [producer]);
        call!(device, 17, [capture]);
        store_pointer(&mut host, VERTEX_BINDING, feedback);
        host.words(WORDS, &[0]);
        call!(device, 27, [1, VERTEX_BINDING as u64, WORDS as u64]);
        let before = sample()?;
        let before_reads = renderer.statistics().readbacks;
        call!(stream_stats, 7, []);
        call!(device, 9, [u64::from(PRODUCED), 0]);
        call!(device, 27, [0, 0, 0]);

        call!(device, 7, [consumer]);
        call!(device, 17, [geometry]);
        call!(device, 5, [pixel]);
        call!(device, 11, [layout]);
        host.words(WORDS, &[STRIDE, 0]);
        call!(device, 12, [0, 1, VERTEX_BINDING as u64, WORDS as u64, (WORDS + 4) as u64]);
        call!(device, 29, [raster]);
        host.words(DESC, &[0, 0, 16, 8, 0, 1f32.to_bits()]);
        call!(device, 30, [1, DESC as u64]);
        store_pointer(&mut host, VERTEX_BINDING, target_view);
        call!(device, 24, [1, VERTEX_BINDING as u64, 0]);
        host.words(WORDS, &[0, 0, 1f32.to_bits(), 1f32.to_bits()]);
        call!(device, 35, [target_view, WORDS as u64]);
        call!(pipeline_stats, 7, []); // Pipeline statistics exercise the resident scratch path.
        let frame = match width {
            PointerWidth::Bits32 => {
                host.words(132, &[device as u32]);
                Frame::X86 { stack_pointer: 128 }
            }
            PointerWidth::Bits64 => Frame::X64 { stack_pointer: 128, integer: [device, 0, 0, 0], xmm_low_word: [0; 4] },
        };
        let drew = process.invoke_frame(&mut host, renderer, 28, frame).await.map_err(js)?; // DrawAuto
        if drew.value != ReturnValue::Void || drew.x86_stack_argument_bytes != (if pointer == 4 { 4 } else { 0 }) {
            return Err(js(format!("D3D10 DrawAuto guest frame completion: {drew:?}")));
        }
        call!(device, 33, [pixels, render_target]);
        for (index, source) in [0, CAPTURED / 2, CAPTURED - 1].into_iter().enumerate() {
            host.words(DESC, &[source * STRIDE, 0, 0, (source + 1) * STRIDE, 1, 1]);
            call!(device, 32, [captured, 0, index as u64 * u64::from(STRIDE), 0, 0, feedback, 0, DESC as u64]);
        }
        call!(device, 70, []); // Flush queues work without waiting for GPU completion.
        let after_flush = sample()?;
        if after_flush[..2] != before[..2] || renderer.statistics().readbacks != before_reads {
            return Err(js(format!(
                "D3D10 DrawAuto performed an internal GPU readback or completion wait ({width:?}, 10.1={revision1})"
            )));
        }
        // The harness requests one completion notification after guest submission.
        renderer.wait().await.map_err(js)?;
        let after = sample()?;
        if after[..2] != [before[0], before[1] + 1.]
            || renderer.statistics().readbacks != before_reads
        {
            return Err(js(format!(
                "D3D10 DrawAuto performed GPU observation beyond the harness completion check ({width:?}, 10.1={revision1})"
            )));
        }
        let [_, _, packets, scratch_bytes] = after;
        // Each declared GS slot holds eight output components and one metadata word.
        let one_workspace_per_primitive = f64::from(CAPTURED * RASTER_OUTPUT_CAPACITY * 9 * 4);
        if packets <= before[2] || !(0.0..one_workspace_per_primitive).contains(&scratch_bytes) || scratch_bytes == 0. {
            return Err(js(format!("D3D10 DrawAuto did not use bounded resident geometry scratch: {packets} packets, {scratch_bytes} bytes")));
        }

        // The consumer only rasterizes. End both queries after checking the GPU-only interval.
        call!(stream_stats, 8, []);
        call!(pipeline_stats, 8, []);
        for (query, bytes, expected) in [
            (stream_stats, 16, [u64::from(CAPTURED), u64::from(CAPTURED)].as_slice()),
            (pipeline_stats, 64, [u64::from(CAPTURED), u64::from(CAPTURED), u64::from(CAPTURED), u64::from(CAPTURED), u64::from(CAPTURED) * 2].as_slice()),
        ] {
            let mut ready = false;
            for _ in 0..16 {
                if call!(query, 9, [WORDS as u64, bytes, 0]) == 0 {
                    ready = true;
                    break;
                }
                renderer.wait().await.map_err(js)?;
            }
            let result = &host.memory[WORDS..WORDS + std::mem::size_of_val(expected)];
            if !ready || result != bytemuck::cast_slice(expected) {
                return Err(js(format!("D3D10 DrawAuto query expected {expected:?}, read {result:02x?}")));
            }
        }
        call!(captured, 10, [1, 0, OUT]);
        let sample_start = host.pointer(OUT).map_err(js)? as usize;
        for (index, x) in [-0.625f32, 4., 0.625].into_iter().enumerate() {
            let start = sample_start + index * STRIDE as usize;
            let actual = &host.memory[start..start + STRIDE as usize];
            let expected = [x, 0., 0.5, 1., 1., 0., 0., 1.];
            if actual != bytemuck::bytes_of(&expected) {
                return Err(js(format!("D3D10 DrawAuto capture record {index}: {actual:02x?}")));
            }
        }
        call!(captured, 11, []);
        call!(pixels, 10, [0, 1, 0, OUT]);
        let first_pixel = host.pointer(OUT).map_err(js)? as usize;
        let pitch = u32::from_le_bytes(host.memory[OUT as usize + pointer..OUT as usize + pointer + 4].try_into().unwrap()) as usize;
        for (x, expected) in [(3, [0, 255, 0, 255]), (8, [0, 0, 255, 255]), (12, [0, 255, 0, 255])] {
            let first = first_pixel + 4 * pitch + 4 * x;
            let actual = &host.memory[first..first + 4];
            if actual != expected {
                return Err(js(format!("D3D10 DrawAuto pixel ({x}, 4): {actual:?}, expected {expected:?}")));
            }
        }
        call!(pixels, 11, [0]);
        Ok(true)
    }.await;
    process.retire(&mut host);
    build
}
