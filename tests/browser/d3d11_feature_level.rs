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
                abi::{ContextMethod, DeviceMethod, Export, Frame, Interface, Process, ReturnValue},
                creation::{DeviceOutputs, DeviceRequest, DRIVER_HARDWARE, SDK_VERSION},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, PointerWidth, modern::{VertexFormat, Viewport}, programmable::Assembly},
            shaders::ShaderStage,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(284)]).map_err(js)?;
        let levels = [0xb100, 0xb000];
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
            let frame_args = |host: &mut FeatureLevelGuest, words: &[u32]| match width {
                PointerWidth::Bits32 => {
                    host.memory[132..132 + words.len() * 4].copy_from_slice(bytemuck::cast_slice(words));
                    Frame::X86 { stack_pointer: 128 }
                }
                PointerWidth::Bits64 => {
                    for (index, value) in words[4..].iter().enumerate() {
                        let start = 168 + index * 8;
                        host.memory[start..start + 8].copy_from_slice(&u64::from(*value).to_le_bytes());
                    }
                    Frame::X64 { stack_pointer: 128, integer: [0, DRIVER_HARDWARE.into(), 0, 0], xmm_low_word: [0; 4] }
                }
            };
            let dry = [0, DRIVER_HARDWARE, 0, 0, 8, 2, SDK_VERSION, 0, 88, 0];
            let dry_swap = [0, DRIVER_HARDWARE, 0, 0, 8, 2, SDK_VERSION, u32::MAX, 0, 0, 88, 0];
            for (export, words) in [(Export::D3D11CreateDevice, dry.as_slice()), (Export::D3D11CreateDeviceAndSwapChain, dry_swap.as_slice())] {
                let frame = frame_args(&mut host, words);
                let completion = process.invoke_export(&mut host, renderer, export, frame).await.map_err(js)?;
                if completion.value != ReturnValue::HResult(1) || host.memory[88..92] != 0xb000u32.to_le_bytes() || !host.interfaces.is_empty() {
                    return Err(js(format!("FL11_0 query-only guest {export:?} returned {completion:?}")));
                }
            }
            let frame = frame_args(&mut host, &args);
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
}

struct FeatureLevelGuest {
    width: ringdx::graphics::PointerWidth,
    memory: [u8; 2048],
    interfaces: Vec<ringdx::direct3d11::abi::InterfaceRef>,
    window: Option<(u64, [u32; 2])>,
}

impl FeatureLevelGuest {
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
    fn pointer_width(&self) -> ringdx::graphics::PointerWidth { self.width }
    fn validate_read(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> { self.span(address, len).map(drop) }
    fn validate_write(&self, address: u64, len: usize) -> ringdx::direct3d11::Result<()> { self.span(address, len).map(drop) }
    fn read(&self, address: u64, bytes: &mut [u8]) -> ringdx::direct3d11::Result<()> {
        bytes.copy_from_slice(&self.memory[self.span(address, bytes.len())?]);
        Ok(())
    }
    fn interface(&self, address: u64) -> ringdx::direct3d11::Result<ringdx::direct3d11::abi::InterfaceRef> { self.reference(address) }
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
