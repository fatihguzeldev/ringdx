mod modern_shader_bytes {
    include!("../support/dxbc.rs");
}
#[path = "../support/dxbc_level9.rs"]
#[allow(dead_code)]
mod level9_shader_bytes;

#[wasm_bindgen]
impl Probe {
    pub async fn verify_copy_replay(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 2,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let source = device.create_texture_2d(desc, None).map_err(js)?;
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device.create_render_target_view(&source).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.copy_texture_2d(&output, &source).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;

        // Queue both producers, replays and snapshots before either explicit Map.
        let initial = renderer.statistics().readbacks;
        let mut results = Vec::new();
        for (color, expected) in [
            ([1., 0., 0., 1.], 0xffff0000u32),
            ([0., 0., 1., 1.], 0xff0000ff),
        ] {
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(js)?;
            context
                .clear_render_target_view(renderer, &view, color)
                .map_err(js)?;
            context
                .execute_command_list(renderer, &commands)
                .map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &output)
                .map_err(js)?;
            results.push((staging, expected));
        }
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != initial {
            return Err(js("CopyResource replay performed a hidden readback"));
        }
        for (staging, expected) in results {
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let correct = map
                .bytes()
                .is_some_and(|b| b[..8] == *bytemuck::bytes_of(&[expected; 2]));
            map.unmap().map_err(js)?;
            if !correct {
                return Err(js(format!("Replayed CopyResource expected {expected:#x}")));
            }
        }
        Ok(())
    }

    pub async fn verify_modern_d3d11(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 74;
        let extent = [canvas.width(), canvas.height()];
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = verify_dxbc_draw(&mut self.renderer, window, extent, capture).await;
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        result.and(cleanup)
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_dxgi_display_formats(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 113;
        let extent = [canvas.width(), canvas.height()];
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = async {
            verify_xr_presentation(&mut self.renderer, window, extent, capture).await?;
            verify_other_display_formats(&mut self.renderer, window, extent, capture).await
        }
        .await;
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        result.and(cleanup)
    }
}

async fn verify_xr_presentation(
    renderer: &mut Renderer,
    window: u64,
    extent: [u32; 2],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureUsage, queries::*,
        },
        dxgi::{AdapterDesc, Factory, Output, SwapChainDesc, SwapEffect},
        graphics::TypedFormat,
    };
    let factory = Factory::new(vec![AdapterDesc::new(141)]).map_err(js)?;
    let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let format = PixelFormat::Typed(TypedFormat::Rgb10A2XrBias);
    let roles = device.check_format_support(89).map_err(js)?;
    if roles
        != FORMAT_TEXTURE2D
            | FORMAT_CPU_LOCKABLE
            | FORMAT_DISPLAY
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_BACK_BUFFER_CAST
    {
        return Err(js(format!("XR format roles {roles:#x}")));
    }
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            SwapChainDesc {
                width: extent[0],
                height: extent[1],
                format,
                buffer_count: 2,
                effect: SwapEffect::Sequential,
                output: Output::Window {
                    handle: window,
                    extent,
                },
            },
        )
        .await
        .map_err(|error| js(format!("create XR swap chain: {error:?}")))?;
    let back = device
        .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
        .map_err(js)?;
    if device.create_render_target_view(&back).is_ok()
        || device
            .create_color_render_target_view(&back, 89, 0, 0..1)
            .is_ok()
    {
        return Err(js(
            "The XR type is only supported through a renderable view",
        ));
    }
    let norm = device
        .create_color_render_target_view(&back, 24, 0, 0..1)
        .map_err(|error| js(format!("create XR UNORM view: {error:?}")))?;
    let uint = device
        .create_color_render_target_view(&back, 25, 0, 0..1)
        .map_err(|error| js(format!("create XR UINT view: {error:?}")))?;
    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                width: extent[0],
                height: extent[1],
                format,
                mip_levels: 1,
                usage: TextureUsage::Staging(CpuAccess::Read),
                bind: TextureBind(0),
            },
            None,
        )
        .map_err(js)?;
    let context = device.immediate_context();
    for (view, color, codes) in [
        (
            &norm,
            [384. / 1023., 640. / 1023., 894. / 1023., 1.],
            [384, 640, 894, 3],
        ),
        (&uint, [1023., 0., 640., 3.], [1023, 0, 640, 3]),
    ] {
        context
            .clear_render_target_view(renderer, view, color)
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &back)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let encoded: u32 = codes[0] | codes[1] << 10 | codes[2] << 20 | codes[3] << 30;
        if map.bytes().unwrap()[..4] != encoded.to_le_bytes() {
            return Err(js(format!("XR staging for {codes:?}: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        chain.present(renderer, 0, 0).await.map_err(js)?;
        capture.call0(&JsValue::NULL)?;
    }
    // A held cast view must follow BUFFER(0) across the SEQUENTIAL flip.
    let previous = device
        .texture_from_back_buffer(chain.get_buffer(1).map_err(js)?)
        .map_err(js)?;
    context
        .copy_texture_2d(renderer, &staging, &previous)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    if map.bytes().unwrap()[..4] != (1023u32 | 640 << 20 | 3 << 30).to_le_bytes() {
        return Err(js(format!("XR earlier flip buffer: {:?}", map.bytes())));
    }
    map.unmap().map_err(js)
}

async fn verify_other_display_formats(
    renderer: &mut Renderer,
    window: u64,
    extent: [u32; 2],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureUsage,
            queries::{FORMAT_BACK_BUFFER_CAST, FORMAT_DISPLAY},
        },
        dxgi::{AdapterDesc, Factory, Output, SwapChainDesc, SwapEffect},
        graphics::TypedFormat,
    };
    let factory = Factory::new(vec![AdapterDesc::new(142)]).map_err(js)?;
    let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let context = device.immediate_context();
    let half = [0x3400u16, 0x3800, 0x3c00, 0x3c00]
        .map(u16::to_le_bytes)
        .concat();
    let packed = (245u32 | 514 << 10 | 668 << 20 | 3 << 30).to_le_bytes();
    for (dxgi, format, view_format, clear, raw) in [
        (
            10,
            PixelFormat::Typed(TypedFormat::Rgba16Float),
            None,
            [0.25, 0.5, 1., 1.],
            Some(half.as_slice()),
        ),
        (
            24,
            PixelFormat::Typed(TypedFormat::Rgb10A2Unorm),
            Some(25),
            [245., 514., 668., 3.],
            Some(packed.as_slice()),
        ),
        (28, PixelFormat::Abgr8888, Some(29), [0., 0.5, 1., 1.], None),
        (
            29,
            PixelFormat::Abgr8888Srgb,
            Some(28),
            [0., 0.5, 1., 1.],
            None,
        ),
        (87, PixelFormat::Argb8888, Some(91), [0., 0.5, 1., 1.], None),
        (
            91,
            PixelFormat::Argb8888Srgb,
            Some(87),
            [0., 0.5, 1., 1.],
            None,
        ),
    ] {
        let support = device.check_format_support(dxgi).map_err(js)?;
        let required = FORMAT_DISPLAY
            | if view_format.is_some() {
                FORMAT_BACK_BUFFER_CAST
            } else {
                0
            };
        if support & required != required {
            return Err(js(format!("DXGI {dxgi} display roles {support:#x}")));
        }
        let mut chain = factory
            .create_swap_chain(
                device.dxgi_device(),
                renderer,
                SwapChainDesc {
                    width: extent[0],
                    height: extent[1],
                    format,
                    buffer_count: 1,
                    effect: SwapEffect::Discard,
                    output: Output::Window {
                        handle: window,
                        extent,
                    },
                },
            )
            .await
            .map_err(|error| js(format!("create swap chain for {dxgi}: {error:?}")))?;
        let back = device
            .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
            .map_err(js)?;
        let view = match view_format {
            Some(typed) => device.create_color_render_target_view(&back, typed, 0, 0..1),
            None => device.create_render_target_view(&back),
        }
        .map_err(|error| js(format!("create RTV for {dxgi}: {error:?}")))?;
        context
            .clear_render_target_view(renderer, &view, clear)
            .map_err(js)?;
        if let Some(expected) = raw {
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        width: extent[0],
                        height: extent[1],
                        format,
                        mip_levels: 1,
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                    },
                    None,
                )
                .map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &back)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if &map.bytes().unwrap()[..expected.len()] != expected {
                return Err(js(format!(
                    "DXGI {dxgi} raw swap chain data {:?}",
                    map.bytes()
                )));
            }
            map.unmap().map_err(js)?;
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        capture.call0(&JsValue::NULL)?;
    }
    Ok(())
}

async fn verify_dxbc_draw(
    renderer: &mut Renderer,
    window: u64,
    extent: [u32; 2],
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{self, BufferBind, BufferDesc, BufferUsage, Device, InputElement},
        dxgi,
        graphics::{
            Cull, Renderer as _, TypedFormat,
            modern::{VertexFormat, Viewport},
            programmable::{Assembly, IndexWidth},
        },
        shaders::ShaderStage,
    };
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(78)]).map_err(js)?;
    let adapter = factory.enum_adapter(0).map_err(js)?;
    let device = Device::new(adapter, renderer);
    use direct3d11::queries::*;
    let rgba8 = 28;
    let sampled_2d =
        FORMAT_TEXTURE2D | FORMAT_SHADER_LOAD | FORMAT_SHADER_SAMPLE | FORMAT_CPU_LOCKABLE;
    let color_target = FORMAT_RENDER_TARGET
        | FORMAT_BLENDABLE
        | FORMAT_MULTISAMPLE_RENDERTARGET
        | FORMAT_MULTISAMPLE_LOAD
        | FORMAT_MULTISAMPLE_RESOLVE;
    let rgba_roles = sampled_2d
        | FORMAT_SHADER_GATHER
        | color_target
        | FORMAT_TEXTURE1D
        | FORMAT_TEXTURE3D
        | FORMAT_TEXTURECUBE
        | FORMAT_MIP
        | FORMAT_CAST_WITHIN_BIT_LAYOUT
        | FORMAT_MIP_AUTOGEN;
    let storage_role = |format| {
        if renderer.modern_texture_support(format).typed_uav_store {
            FORMAT_TYPED_UAV
        } else {
            0
        }
    };
    let rgba8_roles = rgba_roles
        | FORMAT_BUFFER
        | FORMAT_IA_VERTEX_BUFFER
        | FORMAT_DISPLAY
        | FORMAT_BACK_BUFFER_CAST
        | storage_role(PixelFormat::Abgr8888);
    let depth_roles = FORMAT_CPU_LOCKABLE
        | FORMAT_TEXTURE1D
        | FORMAT_TEXTURE2D
        | FORMAT_TEXTURECUBE
        | FORMAT_MIP
        | FORMAT_DEPTH_STENCIL
        | FORMAT_CAST_WITHIN_BIT_LAYOUT
        | FORMAT_MULTISAMPLE_RENDERTARGET;
    let bc_roles = sampled_2d
        | FORMAT_TEXTURE3D
        | FORMAT_TEXTURECUBE
        | FORMAT_MIP
        | FORMAT_CAST_WITHIN_BIT_LAYOUT
        | FORMAT_SHADER_GATHER;
    if device.feature_level().is_some()
        || device.check_format_support(rgba8).map_err(js)? != rgba8_roles
        || device
            .check_multisample_quality_levels(rgba8, 1)
            .map_err(js)?
            != 1
        || device
            .check_multisample_quality_levels(rgba8, 4)
            .map_err(js)?
            != 1
        || device.check_format_support(93).map_err(js)? != rgba_roles
        || device.check_format_support(45).map_err(js)? != depth_roles
        || device.check_multisample_quality_levels(45, 1).map_err(js)? != 1
        || device.check_multisample_quality_levels(45, 4).map_err(js)? != 1
        || device.check_format_support(55).map_err(js)? != depth_roles
        || device.check_multisample_quality_levels(55, 1).map_err(js)? != 1
        || device.check_format_support(49).map_err(js)?
            != sampled_2d
                | FORMAT_BUFFER
                | FORMAT_SHADER_GATHER
                | color_target
                | FORMAT_TEXTURE1D
                | FORMAT_TEXTURE3D
                | FORMAT_TEXTURECUBE
                | FORMAT_MIP
                | FORMAT_CAST_WITHIN_BIT_LAYOUT
                | FORMAT_MIP_AUTOGEN
                | FORMAT_IA_VERTEX_BUFFER
                | storage_role(PixelFormat::Rg8Unorm)
        || device.check_format_support(65).map_err(js)?
            != sampled_2d
                | FORMAT_SHADER_GATHER
                | color_target
                | FORMAT_TEXTURE1D
                | FORMAT_TEXTURE3D
                | FORMAT_TEXTURECUBE
                | FORMAT_MIP
                | FORMAT_MIP_AUTOGEN
                | storage_role(PixelFormat::A8Unorm)
        || device.check_format_support(61).map_err(js)?
            != sampled_2d
                | FORMAT_BUFFER
                | FORMAT_SHADER_GATHER
                | color_target
                | FORMAT_TEXTURE1D
                | FORMAT_TEXTURE3D
                | FORMAT_TEXTURECUBE
                | FORMAT_MIP
                | FORMAT_CAST_WITHIN_BIT_LAYOUT
                | FORMAT_MIP_AUTOGEN
                | FORMAT_IA_VERTEX_BUFFER
                | storage_role(PixelFormat::R8Unorm)
        || device.check_format_support(71).map_err(js)? != bc_roles
        || device.check_format_support(31).map_err(js)?
            != bc_roles
                | FORMAT_BUFFER
                | FORMAT_TEXTURE1D
                | FORMAT_IA_VERTEX_BUFFER
                | FORMAT_MIP_AUTOGEN
                | color_target
                | storage_role(PixelFormat::Typed(TypedFormat::Rgba8Snorm))
    {
        let roles = [28, 93, 45, 55, 49, 65, 61, 71, 31]
            .map(|format| (format, device.check_format_support(format)));
        return Err(js(format!(
            "D3D11 format queries differ from actual resource paths: {roles:x?}"
        )));
    }
    let comparison_roles =
        FORMAT_SHADER_SAMPLE_COMPARISON | FORMAT_SHADER_GATHER | FORMAT_SHADER_GATHER_COMPARISON;
    for format in [41, 46, 56] {
        if device.check_format_support(format).map_err(js)? & comparison_roles != comparison_roles {
            return Err(js(format!(
                "D3D11 format {format} omitted usable shader sampling instructions"
            )));
        }
    }
    let context = device.immediate_context();
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width: extent[0],
                height: extent[1],
                format: PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Sequential,
                output: dxgi::Output::Window {
                    handle: window,
                    extent,
                },
            },
        )
        .await
        .map_err(js)?;
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
        .map_err(js)?;
    let view = device.create_render_target_view(&texture).map_err(js)?;
    let vs = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::pixel_shader())
        .map_err(js)?;
    let layout = device
        .create_input_layout(
            &[
                InputElement {
                    semantic: "POSITION",
                    semantic_index: 0,
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 0,
                    per_instance: false,
                },
                InputElement {
                    semantic: "COLOR",
                    semantic_index: 0,
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 16,
                    per_instance: false,
                },
            ],
            &vs,
        )
        .map_err(js)?;

    let vertices: [[f32; 8]; 6] = [
        [-1., -1., 0.5, 1., 1., 0.5, 0.25, 1.],
        [-1., 1., 0.5, 1., 1., 0.5, 0.25, 1.],
        [0., -1., 0.5, 1., 1., 0.5, 0.25, 1.],
        [0., -1., 0.5, 1., 0.25, 1., 0.5, 1.],
        [1., -1., 0.5, 1., 0.25, 1., 0.5, 1.],
        [1., 1., 0.5, 1., 0.25, 1., 0.5, 1.],
    ];
    let indices = [99u16, 4, 5, 6];
    let vertex = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&vertices) as u32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::cast_slice(&vertices)),
        )
        .map_err(js)?;
    let index = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&indices) as u32,
                bind: BufferBind::INDEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::cast_slice(&indices)),
        )
        .map_err(js)?;
    context.set_render_target(Some(&view)).map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_pixel_shader(Some(&ps)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: extent[0] as f32,
            height: extent[1] as f32,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&vertex), 32, 0)
        .map_err(js)?;
    context
        .set_index_buffer(Some(&index), IndexWidth::U16, 0)
        .map_err(js)?;

    for repetitions in [1, 20] {
        let prior = renderer.statistics();
        context
            .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
            .map_err(js)?;
        for _ in 0..repetitions {
            context.draw(renderer, 3, 0).map_err(js)?;
            context.draw_indexed(renderer, 3, 1, -1).map_err(js)?;
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        capture.call0(&JsValue::NULL)?;
        let next = renderer.statistics();
        if next.render_passes != prior.render_passes + 1
            || next.draws != prior.draws + 2 * repetitions
            || next.batches != prior.batches + 1
            || next.readbacks != prior.readbacks
            || next.texture_bytes_uploaded != prior.texture_bytes_uploaded
            || repetitions > 1
                && (next.geometry_bytes_uploaded != prior.geometry_bytes_uploaded
                    || next.cached_pipelines != prior.cached_pipelines)
        {
            return Err(js(
                "D3D11 draws did not batch or reuse their resident input data",
            ));
        }
    }

    let vs = device
        .create_vertex_shader(&modern_shader_bytes::constant_vertex_shader())
        .map_err(js)?;
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::constant_pixel_shader())
        .map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_pixel_shader(Some(&ps)).map_err(js)?;
    let constant_desc = BufferDesc {
        byte_width: 16,
        bind: BufferBind::CONSTANT,
        usage: BufferUsage::Default,
    };
    let vertex_data = [1f32, 0.5, 1., 1.];
    let pixel_data = [0.5f32, 1., 0.5, 1.];
    let vc = device
        .create_buffer(constant_desc, Some(bytemuck::bytes_of(&vertex_data)))
        .map_err(js)?;
    let pc = device
        .create_buffer(constant_desc, Some(bytemuck::bytes_of(&pixel_data)))
        .map_err(js)?;
    context
        .set_constant_buffer(ShaderStage::Vertex, 1, Some(&vc))
        .map_err(js)?;
    context
        .set_constant_buffer(ShaderStage::Pixel, 1, Some(&pc))
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context
        .update_buffer(&pc, bytemuck::bytes_of(&[0.5f32, 1., 1., 1.]))
        .map_err(js)?;
    context.draw_indexed(renderer, 3, 1, -1).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let vertex_ids = device
        .create_vertex_shader(&modern_shader_bytes::id_vertex_shader())
        .map_err(js)?;
    let flat = device
        .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
        .map_err(js)?;
    let position = InputElement {
        semantic: "POSITION",
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 0,
        offset: 0,
        per_instance: false,
    };
    let id_layout = device
        .create_input_layout(&[position], &vertex_ids)
        .map_err(js)?;
    let offsets = [99u16, 2, 3, 4];
    let id_indices = device
        .create_buffer(index.desc(), Some(bytemuck::bytes_of(&offsets)))
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex_ids)).map_err(js)?;
    context.set_pixel_shader(Some(&flat)).map_err(js)?;
    context.set_input_layout(Some(&id_layout)).map_err(js)?;
    context
        .set_index_buffer(Some(&id_indices), IndexWidth::U16, 0)
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw_instanced(renderer, 3, 2, 3, 5).map_err(js)?;
    context
        .draw_indexed_instanced(renderer, 3, 1, 1, -2, 7)
        .map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let vertex = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let extrema = device
        .create_pixel_shader(&modern_shader_bytes::extrema_pixel_shader())
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
    context.set_pixel_shader(Some(&extrema)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let denorm = device
        .create_pixel_shader(&modern_shader_bytes::denorm_pixel_shader())
        .map_err(js)?;
    context.set_pixel_shader(Some(&denorm)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &view, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let varying_limit = renderer.max_interstage_shader_variables();
    if varying_limit < 31 {
        let (vertex, pixel) = modern_shader_bytes::varying_shaders(varying_limit + 1);
        let vs = device.create_vertex_shader(&vertex).map_err(js)?;
        let ps = device.create_pixel_shader(&pixel).map_err(js)?;
        let layout = device.create_input_layout(&[position], &vs).map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        use direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureUsage};
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    width: extent[0],
                    height: extent[1],
                    mip_levels: 1,
                    format: texture.format(),
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &view, [1., 0., 0., 1.])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &texture)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let row = 6 * map.row_pitch() as usize;
        let bytes = map.bytes().unwrap();
        if bytes[row + 4..row + 8] != [0, 0, 255, 255]
            || bytes[row + 40..row + 44] != [255, 0, 0, 255]
        {
            return Err(js("D3D11 wide shading changed covered or uncovered pixels"));
        }
        map.unmap().map_err(js)?;
    }
    context.flush(renderer).map_err(js)?;
    verify_dxbc_texture(renderer, &device, &view, &mut chain, capture).await?;
    verify_modern_texture_shapes(renderer, &device).await
}

async fn verify_dxbc_texture(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    target: &ringdx::direct3d11::RenderTargetView,
    chain: &mut ringdx::dxgi::SwapChain,
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BlendDesc, BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc,
            InputElement, MapMode, RasterizerDesc, Texture2DDesc, TextureBind, TextureData,
            TextureUsage,
        },
        graphics::{
            AddressMode, BlendFactor, Compare, Cull, SignedRect, StencilOp, StencilState,
            modern::{Filter, SamplerDesc, VertexFormat},
            programmable::{Blend, BlendOp},
        },
        shaders::ShaderStage,
    };

    let context = device.immediate_context();
    let vertex = device
        .create_vertex_shader(level9_shader_bytes::VERTEX_9_1)
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(level9_shader_bytes::TEXTURE_9_1)
        .map_err(js)?;
    let element = |semantic, format, offset| InputElement {
        semantic,
        semantic_index: 0,
        format,
        slot: 0,
        offset,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(
            &[
                element("POSITION", VertexFormat::Float3, 0),
                element("TEXCOORD", VertexFormat::Float2, 12),
                element("COLOR", VertexFormat::Float4, 20),
            ],
            &vertex,
        )
        .map_err(js)?;
    let vertices: [[f32; 9]; 6] = [
        [-1., -1., 0.5, 0.5, 0.5, 1., 1., 1., 1.],
        [-1., 1., 0.5, 0.5, 0.5, 1., 1., 1., 1.],
        [0., -1., 0.5, 0.5, 0.5, 1., 1., 1., 1.],
        [0., -1., 0.5, 0.5, 0.5, 1., 1., 1., 1.],
        [1., -1., 0.5, 0.5, 0.5, 1., 1., 1., 1.],
        [1., 1., 0.5, 0.5, 0.5, 1., 1., 1., 1.],
    ];
    let identity: [[f32; 4]; 4] = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    let make_buffer = |bind, data: &[u8]| {
        device
            .create_buffer(
                BufferDesc {
                    byte_width: data.len() as u32,
                    bind,
                    usage: BufferUsage::Immutable,
                },
                Some(data),
            )
            .map_err(js)
    };
    let geometry = make_buffer(BufferBind::VERTEX, bytemuck::bytes_of(&vertices))?;
    let geometry_twin = make_buffer(BufferBind::VERTEX, bytemuck::bytes_of(&vertices))?;
    let transforms = make_buffer(BufferBind::CONSTANT, bytemuck::bytes_of(&[identity; 2]))?;
    let red = [255, 0, 0, 255].repeat(4);
    let green = [0, 255, 0, 255].repeat(4);
    let mip = [255, 255, 0, 255];
    let data = |bytes, row_pitch| TextureData { bytes, row_pitch };
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 2,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[data(&red, 8), data(&mip, 4)]),
        )
        .map_err(js)?;
    let both_levels = device
        .create_shader_resource_view(&texture, 0, 2)
        .map_err(js)?;
    let last_level = device
        .create_shader_resource_view(&texture, 1, 1)
        .map_err(js)?;
    let sampler = device
        .create_sampler_state(SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Point,
            u: AddressMode::Clamp,
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: -f32::MAX,
            lod_max: f32::MAX,
        })
        .map_err(js)?;

    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&geometry), 36, 0)
        .map_err(js)?;
    context
        .set_constant_buffer(ShaderStage::Vertex, 0, Some(&transforms))
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&both_levels))
        .map_err(js)?;
    context
        .set_sampler(ShaderStage::Pixel, 0, Some(&sampler))
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, target, [0., 0., 1., 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context
        .update_texture_2d(renderer, &texture, 0, None, data(&green, 8))
        .map_err(js)?;
    context.draw(renderer, 3, 3).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&last_level))
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, target, [0., 0., 1., 1.])
        .map_err(js)?;
    let before = renderer.statistics();
    for vertex in [&geometry, &geometry_twin].into_iter().cycle().take(20) {
        context
            .set_vertex_buffer(0, Some(vertex), 36, 0)
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
    }
    chain.present(renderer, 0, 0).await.map_err(js)?;
    let after = renderer.statistics();
    if after.geometry_bytes_uploaded
        != before.geometry_bytes_uploaded + size_of_val(&vertices) as u64
        || after.texture_bytes_uploaded != before.texture_bytes_uploaded
        || after.batches != before.batches + 1
    {
        return Err(js(
            "unchanged D3D11 shader resources were uploaded or submitted repeatedly",
        ));
    }
    capture.call0(&JsValue::NULL)?;

    verify_bc_mip_sampling(renderer, device, target).await?;
    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&last_level))
        .map_err(js)?;

    verify_float_dsv(renderer, device, target).await?;

    let (width, height) = target.dimensions();
    let depth_texture = device
        .create_texture_2d(
            Texture2DDesc {
                width,
                height,
                mip_levels: 1,
                format: PixelFormat::Z24S8,
                bind: TextureBind::DEPTH_STENCIL,
                usage: TextureUsage::Default,
            },
            None,
        )
        .map_err(js)?;
    let depth = device
        .create_depth_stencil_view(&depth_texture, 0)
        .map_err(js)?;
    context
        .set_render_targets(Some(target), Some(&depth))
        .map_err(js)?;
    context
        .clear_depth_stencil_view(renderer, &depth, Some(0.75), Some(3))
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, target, [0., 0., 1., 1.])
        .map_err(js)?;
    let greater = device
        .create_depth_stencil_state(DepthStencilDesc {
            depth_compare: Compare::Greater,
            ..Default::default()
        })
        .map_err(js)?;
    context
        .set_depth_stencil_state(Some(&greater), 0)
        .map_err(js)?;
    context.draw(renderer, 6, 0).map_err(js)?;

    let equal = StencilState {
        test: Compare::Equal,
        fail: StencilOp::Keep,
        depth_fail: StencilOp::Keep,
        pass: StencilOp::Keep,
        read_mask: 0xff,
        write_mask: 0,
    };
    let less_equal_stencil = device
        .create_depth_stencil_state(DepthStencilDesc {
            stencil: Some([equal; 2]),
            ..Default::default()
        })
        .map_err(js)?;
    context
        .set_depth_stencil_state(Some(&less_equal_stencil), 2)
        .map_err(js)?;
    context.draw(renderer, 6, 0).map_err(js)?;

    let add = Blend {
        source: BlendFactor::One,
        destination: BlendFactor::One,
        op: BlendOp::Add,
    };
    let state = device
        .create_blend_state(BlendDesc {
            blend: Some([add; 2]),
            ..Default::default()
        })
        .map_err(js)?;
    let raster = device
        .create_rasterizer_state(RasterizerDesc {
            cull: Cull::None,
            scissor_enable: true,
            ..Default::default()
        })
        .map_err(js)?;
    context
        .set_depth_stencil_state(Some(&less_equal_stencil), 3)
        .map_err(js)?;
    context
        .set_blend_state(Some(&state), None, u32::MAX)
        .map_err(js)?;
    context.set_rasterizer_state(Some(&raster)).map_err(js)?;
    context
        .set_scissor_rect(Some(SignedRect::new(6, -2, 12, 8)))
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&both_levels))
        .map_err(js)?;
    context.draw(renderer, 6, 0).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    context.set_render_targets(Some(target), None).map_err(js)?;
    context.set_blend_state(None, None, u32::MAX).map_err(js)?;
    context.set_rasterizer_state(None).map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    let srgb_bytes = [128, 0, 0, 255, 128, 255, 0, 255].repeat(2);
    let blank = [0, 0, 0, 255];
    let srgb = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 2,
                format: PixelFormat::Abgr8888Srgb,
                bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            Some(&[data(&srgb_bytes, 8), data(&blank, 4)]),
        )
        .map_err(js)?;
    let srgb_all = device
        .create_shader_resource_view(&srgb, 0, 2)
        .map_err(js)?;
    let srgb_mip = device
        .create_shader_resource_view(&srgb, 1, 1)
        .map_err(js)?;
    context.generate_mips(renderer, &srgb_all).map_err(js)?;
    context
        .clear_render_target_view(renderer, target, [0., 0., 1., 1.])
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&srgb_mip))
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    let srgb_mip_target = device
        .create_render_target_view_at_mip(&srgb, 1)
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &srgb_mip_target, [0., 0., 0.5, 1.])
        .map_err(js)?;
    context.draw(renderer, 3, 3).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    verify_multisample_resolve(renderer, device).await?;

    for (format, expected) in [
        (PixelFormat::R8Unorm, &b"\x40"[..]),
        (PixelFormat::Rg8Unorm, &b"\x40\x80"[..]),
        (PixelFormat::A8Unorm, &b"\xbf"[..]),
    ] {
        let desc = Texture2DDesc {
            width: 2,
            height: 1,
            mip_levels: 1,
            format,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device.create_render_target_view(&texture).map_err(js)?;
        context
            .clear_render_target_view(renderer, &view, [0.25, 0.5, 1., 0.75])
            .map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &texture)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().is_none_or(|bytes| {
            bytes[..expected.len() * 2]
                .chunks_exact(expected.len())
                .any(|pixel| pixel != expected)
        }) {
            return Err(js(format!(
                "D3D11 packed color readback differs for {format:?}"
            )));
        }
        map.unmap().map_err(js)?;
    }

    let loads = device
        .create_pixel_shader(&modern_shader_bytes::load_pixel_shader(
            3,
            [u32::MAX, 0, 0, 0],
        ))
        .map_err(js)?;
    context.set_pixel_shader(Some(&loads)).map_err(js)?;
    let source = device
        .create_texture_2d(
            Texture2DDesc {
                width: 1,
                height: 1,
                mip_levels: 1,
                format: PixelFormat::R8Unorm,
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[data(&[37], 1)]),
        )
        .map_err(js)?;
    let narrow = device
        .create_shader_resource_view(&source, 0, 1)
        .map_err(js)?;
    let output_desc = Texture2DDesc {
        width,
        height,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let output = device.create_texture_2d(output_desc, None).map_err(js)?;
    let output_view = device.create_render_target_view(&output).map_err(js)?;
    let read = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..output_desc
            },
            None,
        )
        .map_err(js)?;
    context.set_render_target(Some(&output_view)).map_err(js)?;
    for (view, alpha) in [(Some(&narrow), 255), (None, 0)] {
        context
            .set_shader_resource(ShaderStage::Pixel, 4, view)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &output_view, [1., 0., 0., 0.5])
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &read, &output)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let at = (height as usize - 2) * map.row_pitch() as usize + 4;
        if map.bytes().unwrap()[at..at + 4] != [0, 0, 0, alpha] {
            return Err(js(
                "out-of-bounds D3D11 texture load returned the wrong default channel",
            ));
        }
        map.unmap().map_err(js)?;
    }
    // Sample one texture on either side of UpdateSubresource. Reuse the
    // caller's bytes before submitting either the immediate or recorded draws.
    macro_rules! draw_halves {
        ($ctx:ident $(, $gpu:ident)?) => {{
            use ringdx::graphics::{modern::Viewport, programmable::Assembly};
            $ctx.clear_state().map_err(js)?;
            $ctx.set_render_target(Some(target)).map_err(js)?;
            $ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
            $ctx.set_cull_mode(Cull::None).map_err(js)?;
            $ctx.set_viewport(Some(Viewport {
                x: 0., y: 0., width: width as f32, height: height as f32, near: 0., far: 1.,
            })).map_err(js)?;
            $ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
            $ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
            $ctx.set_input_layout(Some(&layout)).map_err(js)?;
            $ctx.set_vertex_buffer(0, Some(&geometry), 36, 0).map_err(js)?;
            $ctx.set_constant_buffer(ShaderStage::Vertex, 0, Some(&transforms)).map_err(js)?;
            $ctx.set_shader_resource(ShaderStage::Pixel, 0, Some(&both_levels)).map_err(js)?;
            $ctx.set_sampler(ShaderStage::Pixel, 0, Some(&sampler)).map_err(js)?;
            $ctx.clear_render_target_view($($gpu,)? target, [0., 0., 0., 1.]).map_err(js)?;
            $ctx.update_texture_2d($($gpu,)? &texture, 0, None, data(&red, 8)).map_err(js)?;
            $ctx.draw($($gpu,)? 3, 0).map_err(js)?;
            let mut upload = [0, 0, 255, 255].repeat(4);
            $ctx.update_texture_2d($($gpu,)? &texture, 0, None, TextureData { bytes: &upload, row_pitch: 8 }).map_err(js)?;
            upload.fill(0x5a);
            $ctx.draw($($gpu,)? 3, 3).map_err(js)?;
        }};
    }
    draw_halves!(context, renderer);
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;
    let mut recording = device.create_deferred_context().map_err(js)?;
    draw_halves!(recording);
    let commands = recording.finish_command_list().map_err(js)?;
    context.execute_command_list(renderer, &commands).map_err(js)?;
    chain.present(renderer, 0, 0).await.map_err(js)?;
    capture.call0(&JsValue::NULL)?;

    let event = device.create_event_query().map_err(js)?;
    context.end_event(renderer, &event).map_err(js)?;
    renderer.wait().await.map_err(js)?;
    if !context.get_event_data(&event).map_err(js)? {
        return Err(js(
            "D3D11 event query did not observe completion of the submitted queue",
        ));
    }
    Ok(())
}

async fn verify_bc_mip_sampling(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    restore_target: &ringdx::direct3d11::RenderTargetView,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{CompressedFormat, TypedFormat},
        shaders::ShaderStage,
    };

    let context = device.immediate_context();
    let bc1 = [0x00, 0xf8, 0x1f, 0x00, 0, 0, 0, 0];
    let blue = [0x1f, 0x00, 0x00, 0xf8, 0, 0, 0, 0];
    let contents = [bc1, bc1, blue];
    let initial = contents.each_ref().map(|bytes| TextureData {
        bytes,
        row_pitch: 8,
    });
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                height: 4,
                mip_levels: 3,
                format: PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Immutable,
            },
            Some(&initial),
        )
        .map_err(js)?;
    let whole = device
        .create_shader_resource_view(&texture, 0, 3)
        .map_err(js)?;
    let tail = device
        .create_shader_resource_view(&texture, 2, 1)
        .map_err(js)?;
    let (width, height) = restore_target.dimensions();
    let color_desc = Texture2DDesc {
        width,
        height,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let color = device.create_texture_2d(color_desc, None).map_err(js)?;
    let target = device.create_render_target_view(&color).map_err(js)?;
    let readback = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..color_desc
            },
            None,
        )
        .map_err(js)?;
    context.set_render_target(Some(&target)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &target, [0., 1., 0., 1.])
        .map_err(js)?;
    for (first, source) in [(0, whole), (3, tail)] {
        context
            .set_shader_resource(ShaderStage::Pixel, 0, Some(&source))
            .map_err(js)?;
        context.draw(renderer, 3, first).map_err(js)?;
    }
    context
        .copy_texture_2d(renderer, &readback, &color)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    let offset = |x| ((height * 3 / 4) * map.row_pitch() + x * 4) as usize;
    let bytes = map.bytes().unwrap();
    let left = &bytes[offset(width / 8)..][..4];
    let right = &bytes[offset(width * 7 / 8)..][..4];
    if left != [255, 0, 0, 255] || right != [0, 0, 255, 255] {
        return Err(js(format!(
            "BC base and tail mip pixels differ: {left:?} {right:?}"
        )));
    }
    map.unmap().map_err(js)?;

    let signed = device
        .create_texture_2d(
            Texture2DDesc {
                width: 2,
                height: 2,
                mip_levels: 1,
                format: PixelFormat::Typed(TypedFormat::Rgba8Snorm),
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Immutable,
            },
            Some(&[TextureData {
                bytes: &[0x81, 127, 0, 127].repeat(4),
                row_pitch: 8,
            }]),
        )
        .map_err(js)?;
    let signed = device
        .create_shader_resource_view(&signed, 0, 1)
        .map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 0, Some(&signed))
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context
        .copy_texture_2d(renderer, &readback, &color)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    let offset = ((height * 3 / 4) * map.row_pitch() + width / 8 * 4) as usize;
    let pixel = &map.bytes().unwrap()[offset..][..4];
    if pixel != [0, 255, 0, 255] {
        return Err(js(format!(
            "Signed normalized texture was not sampled as signed: {pixel:?}"
        )));
    }
    map.unmap().map_err(js)?;
    let float_desc = Texture2DDesc {
        format: PixelFormat::Typed(TypedFormat::Rgba16Float),
        bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
        ..color_desc
    };
    let float_target = device.create_texture_2d(float_desc, None).map_err(js)?;
    let float_view = device
        .create_render_target_view(&float_target)
        .map_err(js)?;
    let float_readback = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..float_desc
            },
            None,
        )
        .map_err(js)?;
    context.set_render_target(Some(&float_view)).map_err(js)?;
    context
        .clear_render_target_view(renderer, &float_view, [2.5, -0.75, 0.125, 1.5])
        .map_err(js)?;
    context.draw(renderer, 3, 0).map_err(js)?;
    context
        .copy_texture_2d(renderer, &float_readback, &float_target)
        .map_err(js)?;
    let map = context
        .map_texture_2d(renderer, &float_readback, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    let offset = |x, y| (y * map.row_pitch() + x * 8) as usize;
    let bytes = map.bytes().unwrap();
    let touched = &bytes[offset(width / 8, height * 3 / 4)..][..8];
    let untouched = &bytes[offset(width * 7 / 8, height * 3 / 4)..][..8];
    let encode = |values: [f32; 4]| {
        values
            .map(|v| half::f16::from_f32(v).to_bits().to_le_bytes())
            .concat()
    };
    if touched != encode([-1.0, 1.0, 0.0, 1.0]) || untouched != encode([2.5, -0.75, 0.125, 1.5]) {
        return Err(js(format!(
            "Typed float attachment changed native values: {touched:?} {untouched:?}"
        )));
    }
    map.unmap().map_err(js)?;
    let previous_shader = context.pixel_shader().unwrap();
    context.set_render_target(Some(&target)).map_err(js)?;
    for (signed, format, value) in [
        (false, TypedFormat::R32Uint, 0xffff_fffe),
        (true, TypedFormat::R32Sint, (-123456i32) as u32),
    ] {
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::check_integer_texture_shader(
                signed,
                [value, 0, 0, 1],
            ))
            .map_err(js)?;
        let bytes = value.to_le_bytes();
        let integer = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 1,
                    height: 1,
                    mip_levels: 1,
                    format: PixelFormat::Typed(format),
                    bind: TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Immutable,
                },
                Some(&[TextureData {
                    bytes: &bytes,
                    row_pitch: 4,
                }]),
            )
            .map_err(js)?;
        let sr = device
            .create_shader_resource_view(&integer, 0, 1)
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&sr))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, None)
            .map_err(js)?;
        context.draw(renderer, 3, 3).map_err(js)?;
        context
            .copy_texture_2d(renderer, &readback, &color)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let offset = |x| ((height * 3 / 4) * map.row_pitch() + x * 4) as usize;
        let bound = &map.bytes().unwrap()[offset(width / 8)..][..4];
        let unbound = &map.bytes().unwrap()[offset(width * 7 / 8)..][..4];
        if bound != [255; 4] || unbound != [0, 255, 255, 255] {
            return Err(js(format!(
                "Typed or unbound integer texture load differed: {bound:?} {unbound:?}"
            )));
        }
        map.unmap().map_err(js)?;
    }
    context
        .set_pixel_shader(Some(&previous_shader))
        .map_err(js)?;

    context
        .set_render_target(Some(restore_target))
        .map_err(js)?;
    Ok(())
}

async fn verify_multisample_resolve(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureUsage};

    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 1,
        format: PixelFormat::Abgr8888Srgb,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let source = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
    let target = device.create_render_target_view(&source).map_err(js)?;
    let result = device.create_texture_2d(desc, None).map_err(js)?;
    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &target, [0.25, 0.5, 0.75, 1.0])
        .map_err(js)?;
    context
        .resolve_texture_2d(renderer, (&result, 0, 0), (&source, 0, 0))
        .map_err(js)?;
    context
        .copy_texture_2d(renderer, &staging, &result)
        .map_err(js)?;
    let mapped = context
        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    for pixel in mapped.bytes().unwrap().chunks_exact(4) {
        if pixel
            .iter()
            .zip([137u8, 188, 225, 255])
            .any(|(&actual, expected)| actual.abs_diff(expected) > 1)
        {
            return Err(js(format!("4x sRGB resolve readback differed: {pixel:?}")));
        }
    }
    mapped.unmap().map_err(js)
}

async fn verify_float_dsv(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    restore_target: &ringdx::direct3d11::RenderTargetView,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            CpuAccess, DepthStencilDesc, MapMode, Texture2DDesc, TextureBind, TextureUsage,
        },
        graphics::{Compare, StencilOp, StencilState},
    };
    let context = device.immediate_context();
    let (width, height) = restore_target.dimensions();
    let desc = Texture2DDesc {
        width,
        height,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let color = device.create_texture_2d(desc, None).map_err(js)?;
    let target = device.create_render_target_view(&color).map_err(js)?;
    let readback = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    for (native, format) in [(40, PixelFormat::Z32Float), (20, PixelFormat::Z32FloatS8)] {
        if native == 20 && device.check_format_support(native).map_err(js)? == 0 {
            continue;
        }
        let depth = device
            .create_texture_2d(
                Texture2DDesc {
                    format,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let stencil_face = StencilState {
            test: Compare::Equal,
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: StencilOp::Keep,
            read_mask: 0xff,
            write_mask: 0,
        };
        let state = device
            .create_depth_stencil_state(DepthStencilDesc {
                stencil: format.has_stencil().then_some([stencil_face; 2]),
                ..Default::default()
            })
            .map_err(js)?;
        context
            .set_render_targets(Some(&target), Some(&depth))
            .map_err(js)?;
        context
            .set_depth_stencil_state(Some(&state), 12)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        context
            .clear_depth_stencil_view(
                renderer,
                &depth,
                Some(f32::from_bits(0.5f32.to_bits() + 1)),
                format.has_stencil().then_some(12),
            )
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .clear_depth_stencil_view(
                renderer,
                &depth,
                Some(0.5),
                format.has_stencil().then_some(12),
            )
            .map_err(js)?;
        context.draw(renderer, 3, 3).map_err(js)?;
        context
            .copy_texture_2d(renderer, &readback, &color)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let offset = |x| ((height * 3 / 4) * map.row_pitch() + x * 4) as usize;
        let left = &map.bytes().unwrap()[offset(width / 8)..][..4];
        let right = &map.bytes().unwrap()[offset(width * 7 / 8)..][..4];
        if left != [255, 255, 0, 255] || right != [0, 0, 255, 255] {
            return Err(js(format!(
                "Float depth and stencil tests differed: {format:?} {left:?} {right:?}"
            )));
        }
        map.unmap().map_err(js)?;
    }
    context
        .set_render_target(Some(restore_target))
        .map_err(js)?;
    context.set_depth_stencil_state(None, 0).map_err(js)
}
