#[wasm_bindgen]
impl Probe {
    pub fn verify_d3d11_reject_unqualified_device(&self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{Error, creation::{DeviceOutputs, DeviceRequest, create_device}},
            dxgi::{AdapterDesc, Factory},
        };
        let factory = Factory::new(vec![AdapterDesc::new(283)]).map_err(js)?;
        let request = DeviceRequest { feature_levels: Some(&[0xb000]), ..DeviceRequest::default() };
        let outputs = DeviceOutputs { device: true, immediate_context: true };
        if !matches!(create_device(&factory, &self.renderer, request, outputs), Err(Error::UNSUPPORTED)) {
            return Err(js("FL11_0 was selected below the mandatory UAV and occlusion budgets"));
        }
        let request = DeviceRequest { feature_levels: Some(&[0xb100]), ..request };
        if !matches!(create_device(&factory, &self.renderer, request, outputs), Err(Error::UNSUPPORTED)) {
            return Err(js("FL11_1 was selected below the mandatory UAV and occlusion budgets"));
        }
        Ok(())
    }

    pub fn verify_d3d11_level_10_creation(&self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{Device, Error, FeatureLevel, creation::{DeviceOutputs, DeviceRequest, create_device}},
            dxgi::{AdapterDesc, Factory},
        };

        let factory = Factory::new(vec![AdapterDesc::new(285)]).map_err(js)?;
        let outputs = DeviceOutputs { device: true, immediate_context: true };
        let request = |levels| DeviceRequest { feature_levels: Some(levels), ..DeviceRequest::default() };
        if !matches!(
            create_device(&factory, &self.renderer, request(&[0xb000]), outputs),
            Err(Error::UNSUPPORTED)
        ) {
            return Err(js("FL11_0 was selected below its mandatory compute and UAV budgets"));
        }
        let unrestricted = Device::new(factory.enum_adapter(0).map_err(js)?, &self.renderer);
        if !matches!(unrestricted.create_occlusion_query(), Err(Error::UNSUPPORTED))
            || !matches!(unrestricted.create_pipeline_statistics_query(), Err(Error::UNSUPPORTED))
        {
            return Err(js("Device::new used the counted-query budget for profiles without UAVs"));
        }
        for (levels, expected) in [
            (&[0xb000, 0xa100][..], FeatureLevel::Level10_1),
            (&[0xa000][..], FeatureLevel::Level10_0),
        ] {
            let created = create_device(&factory, &self.renderer, request(levels), outputs)
                .map_err(|error| js(format!("feature levels {levels:x?} returned {error:?}")))?;
            let (Some(device), Some(context)) = (created.device, created.immediate_context) else {
                return Err(js(format!("feature levels {levels:x?} did not publish a device and context")));
            };
            if created.feature_level != expected
                || device.feature_level() != Some(expected)
                || !context.device().same_object(&device)
            {
                return Err(js(format!(
                    "feature levels {levels:x?} selected {:?}, expected {expected:?}",
                    created.feature_level
                )));
            }
            device.create_occlusion_query().map_err(js)?;
            device.create_pipeline_statistics_query().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_d3d11_level_11_creation(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                self, BufferBind, BufferDesc, BufferUsage, CpuAccess, FeatureLevel,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage,
                abi::{ContextMethod, DeviceMethod, Export, Interface, Process, ReturnValue},
                creation::{DeviceOutputs, DeviceRequest, DRIVER_HARDWARE, SDK_VERSION},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, PointerWidth, modern::{VertexFormat, Viewport}, programmable::Assembly},
            shaders::ShaderStage,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(284)]).map_err(js)?;
        let levels = [0xb000, 0xa100];
        let request = DeviceRequest { feature_levels: Some(&levels), ..Default::default() };
        let outputs = DeviceOutputs { device: true, immediate_context: true };
        for request in [DeviceRequest::default(), DeviceRequest { feature_levels: Some(&[0xb000, 0xa100]), ..Default::default() }] {
            let created = direct3d11::creation::create_device(&factory, renderer, request, DeviceOutputs::default()).map_err(js)?;
            if created.feature_level != FeatureLevel::Level11_0 || created.device.is_some() || created.immediate_context.is_some() {
                return Err(js("FL11_0 dry-run creation selected a different profile or published an object"));
            }
        }
        let created = direct3d11::creation::create_device(&factory, renderer, request, outputs).map_err(js)?;
        let device = created.device.unwrap();
        let ctx = created.immediate_context.unwrap();
        if created.feature_level != FeatureLevel::Level11_0 || device.feature_level() != Some(FeatureLevel::Level11_0) || !ctx.device().same_object(&device) {
            return Err(js("FL11_0 device or immediate context identity differs"));
        }

        for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
            let mut host = FeatureLevelGuest { width, memory: [0; 2048], interfaces: Vec::new(), window: None };
            let mut process = Process::new(factory.clone());
            host.memory[8..16].copy_from_slice(bytemuck::bytes_of(&levels));
            let args: [u32; 10] = [0, DRIVER_HARDWARE, 0, 0, 8, 2, SDK_VERSION, 24, 40, 48];
            let dry = [0, DRIVER_HARDWARE, 0, 0, 8, 2, SDK_VERSION, 0, 88, 0];
            let dry_swap = [0, DRIVER_HARDWARE, 0, 0, 8, 2, SDK_VERSION, u32::MAX, 0, 0, 88, 0];
            for (export, words) in [(Export::D3D11CreateDevice, dry.as_slice()), (Export::D3D11CreateDeviceAndSwapChain, dry_swap.as_slice())] {
                let frame = host.export_frame(words);
                let completion = process.invoke_export(&mut host, renderer, export, frame).await.map_err(js)?;
                if completion.value != ReturnValue::HResult(1) || host.memory[88..92] != 0xb000u32.to_le_bytes() || !host.interfaces.is_empty() {
                    return Err(js(format!("FL11_0 query-only guest {export:?} returned {completion:?}")));
                }
            }
            let frame = host.export_frame(&args);
            let completion = process.invoke_export(&mut host, renderer, Export::D3D11CreateDevice, frame).await.map_err(js)?;
            if completion.value != ReturnValue::HResult(0) || completion.x86_stack_argument_bytes != if width == PointerWidth::Bits32 { 40 } else { 0 } {
                return Err(js(format!("FL11_0 guest creation returned {completion:?}")));
            }
            let device = host.pointer(24).map_err(js)?;
            let context = host.pointer(48).map_err(js)?;
            let level = process.invoke(&mut host, renderer, device, DeviceMethod::GetFeatureLevel as u32, &[]).await.map_err(js)?;
            process.invoke(&mut host, renderer, device, DeviceMethod::GetImmediateContext as u32, &[64]).await.map_err(js)?;
            process.invoke(&mut host, renderer, context, ContextMethod::GetDevice as u32, &[72]).await.map_err(js)?;
            if level != 0xb000 || host.memory[40..44] != 0xb000u32.to_le_bytes()
                || host.pointer(64).map_err(js)? != context || host.pointer(72).map_err(js)? != device
                || host.reference(device).map_err(js)?.interface() != Interface::Device
                || host.reference(context).map_err(js)?.interface() != Interface::DeviceContext
            {
                return Err(js(format!("FL11_0 guest creation or identity differs for {width:?}")));
            }
            verify_guest_opaque_tessellation(&mut process, &mut host, renderer, device, context).await?;
        }

        let vertex = device.create_vertex_shader(&modern_shader_bytes::vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([0.25, 0.5, 1., 1.])).map_err(js)?;
        let position = InputElement { semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4, slot: 0, offset: 0, per_instance: false };
        let color = InputElement { semantic: "COLOR", offset: 16, ..position };
        let layout = device.create_input_layout(&[position, color], &vertex).map_err(js)?;
        let v = |x, y| [x, y, 0.5f32, 1., 0., 0., 0., 0.];
        let triangle = [v(-1., -1.), v(3., -1.), v(-1., 3.)];
        let buffer = device.create_buffer(BufferDesc { byte_width: size_of_val(&triangle) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable }, Some(bytemuck::bytes_of(&triangle))).map_err(js)?;
        let desc = Texture2DDesc { width: 1, height: 1, mip_levels: 1, format: PixelFormat::Abgr8888, bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 1., height: 1., near: 0., far: 1. })).map_err(js)?;
        ctx.set_render_target(Some(&target)).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.set_render_target(None).map_err(js)?;
        ctx.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
        let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap()[..4] != [64, 128, 255, 255] {
            return Err(js(format!("FL11_0 shader output {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;

        let mut pixels = vec![0; 16_384 * 4];
        pixels[16_383 * 4..].copy_from_slice(&[11, 22, 33, 255]);
        let wide = device.create_texture_2d(Texture2DDesc { width: 16_384, bind: TextureBind::SHADER_RESOURCE, ..desc }, Some(&[TextureData { bytes: &pixels, row_pitch: 16_384 * 4 }])).map_err(js)?;
        let view = device.create_shader_resource_view(&wide, 0, 1).map_err(js)?;
        let load = device.create_pixel_shader(&modern_shader_bytes::load_pixel_shader(3, [16_383, 0, 0, 0])).map_err(js)?;
        ctx.set_pixel_shader(Some(&load)).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&view)).map_err(js)?;
        ctx.set_render_target(Some(&target)).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.set_render_target(None).map_err(js)?;
        ctx.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
        let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        // The DXBC fixture loads t4.zyxw.
        if map.bytes().unwrap()[..4] != [33, 22, 11, 255] {
            return Err(js(format!("FL11_0 boundary-sized texture returned {:?}", map.bytes())));
        }
        map.unmap().map_err(js)
    }

    pub async fn verify_d3d11_level_11_1_creation(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{ContextMethod, DeviceMethod, Export, Interface, Process, ReturnValue},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
                queries::FEATURE_D3D11_OPTIONS,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        const LEVEL: u32 = 0xb100;
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(286)]).map_err(js)?;
        for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
            let mut host = FeatureLevelGuest {
                width,
                memory: [0; 2048],
                interfaces: Vec::new(),
                window: None,
            };
            let mut process = Process::new(factory.clone());
            host.words(8, &[LEVEL]);
            let dry = [0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 0, 40, 0];
            let dry_swap = [0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 0, 0, 0, 40, 0];
            for (export, words) in [
                (Export::D3D11CreateDevice, dry.as_slice()),
                (Export::D3D11CreateDeviceAndSwapChain, dry_swap.as_slice()),
            ] {
                let frame = host.export_frame(words);
                let result = process
                    .invoke_export(&mut host, renderer, export, frame)
                    .await
                    .map_err(js)?;
                if result.value != ReturnValue::HResult(1)
                    || host.memory[40..44] != LEVEL.to_le_bytes()
                    || !host.interfaces.is_empty()
                {
                    return Err(js(format!("FL11_1 query-only guest {width:?} {export:?}: {result:?}")));
                }
            }
            let args = [0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 24, 40, 48];
            let frame = host.export_frame(&args);
            let result = process
                .invoke_export(&mut host, renderer, Export::D3D11CreateDevice, frame)
                .await
                .map_err(js)?;
            if result.value != ReturnValue::HResult(0)
                || result.x86_stack_argument_bytes != if width == PointerWidth::Bits32 { 40 } else { 0 }
            {
                return Err(js(format!("FL11_1 explicit guest creation {width:?}: {result:?}")));
            }
            let device = host.pointer(24).map_err(js)?;
            let context = host.pointer(48).map_err(js)?;
            let level = process
                .invoke(&mut host, renderer, device, DeviceMethod::GetFeatureLevel as u32, &[])
                .await
                .map_err(js)?;
            process
                .invoke(&mut host, renderer, context, ContextMethod::GetDevice as u32, &[72])
                .await
                .map_err(js)?;
            if level != u64::from(LEVEL) || host.memory[40..44] != LEVEL.to_le_bytes()
                || host.pointer(72).map_err(js)? != device
                || host.reference(device).map_err(js)?.interface() != Interface::Device
                || host.reference(context).map_err(js)?.interface() != Interface::DeviceContext
            {
                return Err(js(format!("FL11_1 guest device or context identity differs for {width:?}")));
            }
            process
                .invoke(
                    &mut host, renderer, device, DeviceMethod::CheckFeatureSupport as u32,
                    &[u64::from(FEATURE_D3D11_OPTIONS), 256, 56],
                )
                .await
                .map_err(js)?;
            for (index, bytes) in host.memory[256..312].chunks_exact(4).enumerate() {
                let reported = u32::from_le_bytes(bytes.try_into().unwrap());
                let optional = index == 11 || index == 12;
                if reported > 1 || (!optional && reported != 1) {
                    return Err(js(format!("FL11_1 guest {width:?} D3D11 option {index}: {reported}")));
                }
            }
        }
        Ok(())
    }
}

fn qualified_level_11_1_device(
    factory: &ringdx::dxgi::Factory,
    renderer: &Renderer,
) -> Result<ringdx::direct3d11::Device, JsValue> {
    use ringdx::direct3d11::creation::{DeviceOutputs, DeviceRequest, create_device};
    create_device(
        factory,
        renderer,
        DeviceRequest {
            feature_levels: Some(&[0xb100]),
            ..Default::default()
        },
        DeviceOutputs {
            device: true,
            immediate_context: false,
        },
    )
    .map_err(js)?
    .device
    .ok_or_else(|| js("No device returned for explicit FL11_1"))
}

async fn verify_guest_opaque_tessellation(
    process: &mut ringdx::direct3d11::abi::Process,
    host: &mut FeatureLevelGuest,
    renderer: &mut Renderer,
    device: u64,
    context: u64,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::abi::{ContextMethod, DeviceMethod, Interface, ReturnValue};

    macro_rules! invoke {
        ($object:expr, $method:path, [$($arg:expr),* $(,)?]) => {
            process.invoke(host, renderer, $object, $method as u32, &[$($arg),*]).await
                .map_err(|error| js((stringify!($method), error)))?
        }
    }

    const DESC: usize = 256;
    const OUT: u64 = 320;
    const VIEW: u64 = 328;
    const ARGUMENTS: u64 = 336;
    const UAV: u64 = 344;
    const ZERO: u64 = 352;
    const CONTEXT1: u64 = 368;
    const COPY_SOURCE: u64 = 376;
    const DATA: u64 = 384;
    const SOURCE: usize = 512;
    let (hull, domain) = modern_shader_bytes::varying_triangle_tessellation_shaders();
    let commands_out = 360;
    host.memory[DESC..DESC + 16].copy_from_slice(&Interface::DeviceContext1.iid());
    process.invoke(host, renderer, context, 0, &[DESC as u64, CONTEXT1]).await.map_err(js)?;
    let context1 = host.pointer(CONTEXT1).map_err(js)?;
    invoke!(device, DeviceMethod::CreateDeferredContext, [0, OUT]);
    let deferred = host.pointer(OUT).map_err(js)?;
    for (creation, bind, bytecode) in [
        (DeviceMethod::CreateVertexShader, ContextMethod::VSSetShader,
            modern_shader_bytes::terminal_vertex_id_patch_input(0)),
        (DeviceMethod::CreateHullShader, ContextMethod::HSSetShader, hull),
        (DeviceMethod::CreateDomainShader, ContextMethod::DSSetShader, domain),
        (DeviceMethod::CreatePixelShader, ContextMethod::PSSetShader,
            modern_shader_bytes::flat_pixel_shader()),
    ] {
        host.memory[SOURCE..SOURCE + bytecode.len()].copy_from_slice(&bytecode);
        invoke!(device, creation, [SOURCE as u64, bytecode.len() as u64, 0, OUT]);
        let shader = host.pointer(OUT).map_err(js)?;
        invoke!(deferred, bind, [shader, 0, 0]);
    }
    host.words(DESC, &[8, 8, 1, 1, 28, 1, 0, 0, 0x20, 0, 0]);
    invoke!(device, DeviceMethod::CreateTexture2D, [DESC as u64, 0, OUT]);
    let target = host.pointer(OUT).map_err(js)?;
    invoke!(device, DeviceMethod::CreateRenderTargetView, [target, 0, VIEW]);
    invoke!(deferred, ContextMethod::OMSetRenderTargets, [1, VIEW, 0]);
    host.words(DESC, &[0, 0, 8.0f32.to_bits(), 8.0f32.to_bits(), 0, 1.0f32.to_bits()]);
    invoke!(deferred, ContextMethod::RSSetViewports, [1, DESC as u64]);
    host.words(DESC, &[3, 1, 0, 0, 0, 0, 1, 0, 0, 0]);
    invoke!(device, DeviceMethod::CreateRasterizerState, [DESC as u64, OUT]);
    let raster = host.pointer(OUT).map_err(js)?;
    invoke!(deferred, ContextMethod::RSSetState, [raster]);
    invoke!(deferred, ContextMethod::IASetPrimitiveTopology, [35]);

    host.words(DESC, &[20, 0, 0x80, 0, 0x50, 4]);
    host.words(SOURCE, &[u32::MAX, 3, 1, 17, 9]);
    host.words(DATA as usize, &[SOURCE as u32, 0, 0, 0]);
    invoke!(device, DeviceMethod::CreateBuffer, [DESC as u64, DATA, COPY_SOURCE]);
    let copy_source = host.pointer(COPY_SOURCE).map_err(js)?;
    host.words(DESC, &[20, 0, 0, 0, 0x10, 0]);
    invoke!(device, DeviceMethod::CreateBuffer, [DESC as u64, DATA, ARGUMENTS]);
    let arguments = host.pointer(ARGUMENTS).map_err(js)?;
    host.words(DESC, &[0, 1, 1, 1, 0]);
    invoke!(device, DeviceMethod::CreateUnorderedAccessView, [copy_source, DESC as u64, UAV]);
    let draw = host.method_frame(deferred, &[arguments, 4]);
    let draw = process.invoke_frame(host, renderer, ContextMethod::DrawInstancedIndirect as u32, draw)
        .await.map_err(js)?;
    if draw.value != ReturnValue::Void || draw.x86_stack_argument_bytes != if host.pointer_bytes() == 4 { 12 } else { 0 } {
        return Err(js(("Recording guest DrawInstancedIndirect delivered", draw)));
    }
    invoke!(deferred, ContextMethod::FinishCommandList, [0, commands_out]);
    let commands = host.pointer(commands_out).map_err(js)?;
    host.words(DESC, &[4, 0]);
    invoke!(device, DeviceMethod::CreateQuery, [DESC as u64, OUT]);
    let statistics = host.pointer(OUT).map_err(js)?;
    host.words(DESC, &[5, 0]);
    invoke!(device, DeviceMethod::CreatePredicate, [DESC as u64, OUT]);
    let predicate = host.pointer(OUT).map_err(js)?;

    let reads = renderer.statistics().readbacks;
    invoke!(context, ContextMethod::Begin, [predicate]);
    invoke!(context, ContextMethod::ExecuteCommandList, [commands, 1]);
    invoke!(context, ContextMethod::End, [predicate]);
    for (delta, predication, expected_patches) in [(3, 0, 2), (u32::MAX, 0, 1), (7, 1, 1)] {
        let code = modern_shader_bytes::compute_add_structured_word(delta);
        host.memory[SOURCE..SOURCE + code.len()].copy_from_slice(&code);
        invoke!(device, DeviceMethod::CreateComputeShader, [SOURCE as u64, code.len() as u64, 0, OUT]);
        let producer = host.pointer(OUT).map_err(js)?;
        invoke!(context, ContextMethod::CSSetShader, [producer, 0, 0]);
        invoke!(context, ContextMethod::CSSetUnorderedAccessViews, [0, 1, UAV, 0]);
        invoke!(context, ContextMethod::Dispatch, [1, 1, 1]);
        invoke!(context, ContextMethod::CSSetUnorderedAccessViews, [0, 1, ZERO, 0]);
        host.words(DESC, &[4, 0, 0, 8, 1, 1]);
        invoke!(context, ContextMethod::SetPredication, [predicate, predication]);
        process.invoke(host, renderer, context1, 115, &[arguments, 0, 4, 0, 0, copy_source, 0, DESC as u64, 1])
            .await.map_err(js)?;
        invoke!(context, ContextMethod::SetPredication, [0, 0]);
        invoke!(context, ContextMethod::Begin, [statistics]);
        let execute = host.method_frame(context, &[commands, 1]);
        let execute = process.invoke_frame(host, renderer, ContextMethod::ExecuteCommandList as u32, execute)
            .await.map_err(js)?;
        if execute.value != ReturnValue::Void {
            return Err(js(("Replaying guest command list delivered", execute)));
        }
        invoke!(context, ContextMethod::End, [statistics]);
        renderer.wait().await.map_err(js)?;
        if invoke!(context, ContextMethod::GetData, [statistics, 0, 0, 1]) != 0
            || renderer.statistics().readbacks != reads
        {
            return Err(js("Guest tessellation replay read GPU data before observation"));
        }
        let mut status = invoke!(context, ContextMethod::GetData, [statistics, DATA, 88, 1]);
        for _ in 0..32 {
            if status != 1 {
                break;
            }
            renderer.wait().await.map_err(js)?;
            status = invoke!(context, ContextMethod::GetData, [statistics, DATA, 88, 1]);
        }
        if status != 0 {
            return Err(js(("Guest tessellation GetData returned", status)));
        }
        let counter = |index: usize| u64::from_le_bytes(
            host.memory[DATA as usize + index * 8..][..8].try_into().unwrap(),
        );
        if counter(0) != expected_patches * 3 || counter(8) != expected_patches
            || counter(7) == 0 || counter(9) == 0
        {
            return Err(js(format!("Guest tessellation counters at {expected_patches} patches: {:?}",
                std::array::from_fn::<_, 11, _>(counter))));
        }
    }
    Ok(())
}

struct FeatureLevelGuest {
    width: ringdx::graphics::PointerWidth,
    memory: [u8; 2048],
    interfaces: Vec<ringdx::direct3d11::abi::InterfaceRef>,
    window: Option<(u64, [u32; 2])>,
}

impl FeatureLevelGuest {
    fn words(&mut self, offset: usize, words: &[u32]) {
        let bytes = bytemuck::cast_slice(words);
        self.memory[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn export_frame(&mut self, words: &[u32]) -> ringdx::direct3d11::abi::Frame {
        use ringdx::{direct3d11::abi::Frame, graphics::PointerWidth};
        match self.width {
            PointerWidth::Bits32 => {
                self.words(132, words);
                Frame::X86 { stack_pointer: 128 }
            }
            PointerWidth::Bits64 => {
                for (index, value) in words[4..].iter().enumerate() {
                    let start = 168 + index * 8;
                    self.memory[start..start + 8].copy_from_slice(&u64::from(*value).to_le_bytes());
                }
                Frame::X64 {
                    stack_pointer: 128,
                    integer: [words[0], words[1], words[2], words[3]].map(u64::from),
                    xmm_low_word: [0; 4],
                }
            }
        }
    }

    fn method_frame(&mut self, receiver: u64, args: &[u64]) -> ringdx::direct3d11::abi::Frame {
        use ringdx::{direct3d11::abi::Frame, graphics::PointerWidth};
        match self.width {
            PointerWidth::Bits32 => {
                self.words(132, &[receiver as u32, args[0] as u32, args[1] as u32]);
                Frame::X86 { stack_pointer: 128 }
            }
            PointerWidth::Bits64 => Frame::X64 {
                stack_pointer: 128,
                integer: [receiver, args[0], args[1], 0],
                xmm_low_word: [0; 4],
            },
        }
    }

    fn span(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<std::ops::Range<usize>> {
        let start = usize::try_from(address).map_err(|_| ringdx::direct3d11::Error::INVALID_ARGUMENT)?;
        start.checked_add(len).filter(|&end| end <= self.memory.len()).map(|end| start..end)
            .ok_or(ringdx::direct3d11::Error::INVALID_ARGUMENT)
    }

    fn pointer_bytes(&self) -> usize {
        match self.width {
            ringdx::graphics::PointerWidth::Bits32 => 4,
            ringdx::graphics::PointerWidth::Bits64 => 8,
        }
    }

    fn pointer(&self, address: u64) -> ringdx::direct3d11::Result<u64> {
        let size = self.pointer_bytes();
        let mut bytes = [0; 8];
        bytes[..size].copy_from_slice(&self.memory[self.span(address, size)?]);
        Ok(u64::from_le_bytes(bytes))
    }

    fn reference(&self, address: u64) -> ringdx::direct3d11::Result<ringdx::direct3d11::abi::InterfaceRef> {
        self.interfaces.get(address.wrapping_sub(1) as usize).copied().ok_or(ringdx::direct3d11::Error::INVALID_ARGUMENT)
    }
}

impl ringdx::direct3d11::abi::Host for FeatureLevelGuest {
    fn allocate_mapping(
        &mut self,
        bytes: &[u8],
        writable: bool,
    ) -> ringdx::direct3d11::Result<u64> {
        if writable {
            return Err(ringdx::direct3d11::Error::INVALID_CALL);
        }
        let address = 1536;
        let span = self.span(address, bytes.len())?;
        self.memory[span].copy_from_slice(bytes);
        Ok(address)
    }

    fn pointer_width(&self) -> ringdx::graphics::PointerWidth { self.width }
    fn validate_read(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> { self.span(address, len).map(drop) }
    fn validate_write(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> { self.span(address, len).map(drop) }
    fn read(&self, address: u64, bytes: &mut [u8]) -> ringdx::direct3d11::Result<()> {
        bytes.copy_from_slice(&self.memory[self.span(address, bytes.len())?]);
        Ok(())
    }
    fn interface(&self, address: u64) -> ringdx::direct3d11::Result<ringdx::direct3d11::abi::InterfaceRef> { self.reference(address) }
    fn dxgi_gdi_available(&self) -> bool {
        self.window.is_some_and(|(handle,_)| handle == D2D_WINDOW)
    }
    fn dwrite_gdi(&mut self) -> Option<&mut dyn ringdx::directwrite::GdiHost> {
        if self.dxgi_gdi_available() { Some(self) } else { None }
    }
    fn open_dxgi_dc(&mut self, pixels: &[u8], size: [u32;2], pitch: u32, format: PixelFormat, discard: bool)
        -> ringdx::direct3d11::Result<Box<dyn ringdx::direct3d11::abi::DxgiDc>> {
        if !self.dxgi_gdi_available() || pitch != size[0]*4 || format!=PixelFormat::Argb8888
            || size != if discard {[2,2]} else {[4,4]} || pixels.len() != (pitch*size[1]) as usize {
            return Err(ringdx::direct3d11::Error::INVALID_CALL);
        }
        self.memory[1024..1024+pixels.len()].copy_from_slice(pixels);
        Ok(Box::new(DcWrite{copy:!discard}))
    }
    fn window_extent(&self, handle: u64) -> ringdx::direct3d11::Result<[u32; 2]> {
        self.window.filter(|(window, _)| *window == handle)
            .map(|(_, extent)| extent).ok_or(ringdx::direct3d11::Error::INVALID_CALL)
    }
    fn dxgi_monitor(&self, target: ringdx::dxgi::MonitorTarget) -> ringdx::direct3d11::Result<ringdx::dxgi::MonitorDesc> {
        use ringdx::dxgi::{MonitorDesc, MonitorTarget};
        let Some((window, extent)) = self.window else {
            return Err(ringdx::dxgi::Error::NOT_FOUND.into());
        };
        let listed = match target {
            MonitorTarget::AdapterIndex { adapter_luid: 7, index: 0 } => true,
            MonitorTarget::Handle { adapter_luid: 7, handle: 11 } => true,
            MonitorTarget::Window(handle) => handle == window,
            _ => false,
        };
        if !listed {
            return Err(ringdx::dxgi::Error::NOT_FOUND.into());
        }
        Ok(MonitorDesc {
            adapter_luid: 7,
            handle: 11,
            device_name: [0; 32],
            desktop_rect: [0, 0, extent[0] as i32, extent[1] as i32],
            attached_to_desktop: true,
            rotation: 1,
        })
    }
    fn publish(&mut self, writes: &[ringdx::direct3d11::abi::Write<'_>]) -> ringdx::direct3d11::Result<()> {
        use ringdx::direct3d11::abi::Value;
        let size = self.pointer_bytes();
        for write in writes {
            self.span(write.address, match write.value { Value::Bytes(bytes) => bytes.len(), Value::Interface(_) => size })?;
        }
        for write in writes {
            let pointer = match write.value {
                Value::Bytes(bytes) => {
                    let span = self.span(write.address, bytes.len())?;
                    self.memory[span].copy_from_slice(bytes);
                    continue;
                }
                Value::Interface(reference) => reference.map_or(0, |reference| {
                    let slot = self.interfaces.iter().position(|exact| *exact == reference).unwrap_or_else(|| {
                        self.interfaces.push(reference);
                        self.interfaces.len() - 1
                    });
                    slot as u64 + 1
                }),
            };
            let span = self.span(write.address, size)?;
            self.memory[span].copy_from_slice(&pointer.to_le_bytes()[..size]);
        }
        Ok(())
    }
}
