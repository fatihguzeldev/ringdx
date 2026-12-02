#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_compute_full_texture_file(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                SamplerDesc, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{AddressMode, TypedFormat, modern::{Filter, TextureDimension}},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 1, height: 1, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
        };
        for slot in 0..124u32 {
            let bytes = (3 * slot + 5).to_le_bytes();
            let texture = device.create_texture_2d(desc, Some(&[TextureData {bytes: &bytes, row_pitch: 4}])).map_err(js)?;
            let resource = device.create_shader_resource_view(&texture, 0, 1).map_err(js)?;
            context.set_compute_texture_resource(slot, Some(&resource)).map_err(js)?;
        }
        let mip = device.create_texture_2d(
            Texture2DDesc { width: 2, height: 2, mip_levels: 2, format: PixelFormat::Abgr8888, ..desc },
            Some(&[
                TextureData { bytes: &[0; 16], row_pitch: 8 },
                TextureData { bytes: &[0, 255, 0, 255], row_pitch: 4 },
            ]),
        ).map_err(js)?;
        let mip_view = device.create_shader_resource_view(&mip, 0, 2).map_err(js)?;
        context.set_compute_texture_resource(124, Some(&mip_view)).map_err(js)?;
        context.set_compute_texture_resource(125, Some(&mip_view)).map_err(js)?;
        let array = device.create_texture_2d_array(Texture2DDesc {format: PixelFormat::Abgr8888, ..desc}, 2, Some(&[
            TextureData {bytes: &[255, 0, 0, 255], row_pitch: 4},
            TextureData {bytes: &[0, 0, 255, 255], row_pitch: 4},
        ])).map_err(js)?;
        let array_view = device.create_shader_resource_view_at_layers(&array, TextureDimension::D2Array, 0, 1, 0, 2).map_err(js)?;
        context.set_compute_texture_resource(126, Some(&array_view)).map_err(js)?;

        let sampler = device.create_sampler_state(SamplerDesc {
            min: Filter::Linear, mag: Filter::Linear, mip: Filter::Point,
            u: AddressMode::Clamp, v: AddressMode::Clamp, w: AddressMode::Clamp,
            lod_min: 0.0, lod_max: 10.0,
        }).map_err(js)?;
        context.set_compute_sampler(2, Some(&sampler)).map_err(js)?;
        let shader = device.create_compute_shader(&modern_shader_bytes::compute_full_texture_file_shader()).map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        let output_desc = BufferDesc {
            byte_width: 128 * 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let output = device.create_storage_buffer(output_desc, BufferLayout::Structured {stride: 16}, None).map_err(js)?;
        let output_view = device.create_buffer_unordered_access_view(&output, 0..128).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&output_view)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..output_desc
        }, None).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let one = 1.0f32.to_bits();
        let actual = map.bytes().unwrap();
        for (slot, bytes) in actual.chunks_exact(16).enumerate() {
            let expected = match slot {
                124 => [0, one, 0, one],
                125 => [1, 1, 0, 2],
                126 => [0, 0, one, one],
                127 => [0; 4],
                _ => [3 * slot as u32 + 5, 0, 0, 1],
            };
            if bytes != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Compute full texture file slot {slot}: {bytes:?}, expected {expected:?}")));
            }
        }
        map.unmap().map_err(js)
    }

    pub async fn verify_d3d11_compute_textures(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                SamplerDesc, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{AddressMode, modern::Filter},
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let data = |bytes| TextureData { bytes, row_pitch: 8 };
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 2,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind(TextureBind::SHADER_RESOURCE.0 | TextureBind::RENDER_TARGET.0),
                    usage: TextureUsage::Default,
                },
                Some(&[
                    data(&[255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 255, 0, 255]),
                    TextureData { bytes: &[255, 255, 0, 255], row_pitch: 4 },
                ]),
            )
            .map_err(js)?;
        let srv = device.create_shader_resource_view(&texture, 0, 2).map_err(js)?;
        let sampler = device
            .create_sampler_state(SamplerDesc {
                min: Filter::Point,
                mag: Filter::Point,
                mip: Filter::Point,
                u: AddressMode::Clamp,
                v: AddressMode::Clamp,
                w: AddressMode::Clamp,
                lod_min: 0.,
                lod_max: f32::MAX,
            })
            .map_err(js)?;
        let sample = device
            .create_compute_shader(&modern_shader_bytes::compute_texture_shader(true))
            .map_err(js)?;
        let load = device
            .create_compute_shader(&modern_shader_bytes::compute_texture_shader(false))
            .map_err(js)?;
        let storage = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 16 },
                None,
            )
            .map_err(js)?;
        let output = |index| {
            device
                .create_buffer_unordered_access_view(&storage, index..index + 1)
                .map_err(js)
        };
        ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
        ctx.set_compute_sampler(2, Some(&sampler)).map_err(js)?;
        ctx.set_compute_shader(Some(&sample)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&output(0)?)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;

        ctx.set_compute_shader(Some(&load)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&output(1)?)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;

        ctx.update_texture_2d(
            renderer,
            &texture,
            0,
            None,
            data(&[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255]),
        )
        .map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
        deferred.set_compute_sampler(2, Some(&sampler)).map_err(js)?;
        deferred.set_compute_shader(Some(&sample)).map_err(js)?;
        deferred.set_compute_unordered_access_view(0, Some(&output(2)?)).map_err(js)?;
        deferred.dispatch([1, 1, 1]).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        ctx.execute_command_list_with_state(renderer, &commands, true).map_err(js)?;

        let biased = device.create_biased_sampler_state(sampler.desc(), 1.).map_err(js)?;
        ctx.set_compute_sampler(2, Some(&biased)).map_err(js)?;
        ctx.set_compute_shader(Some(&sample)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&output(3)?)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;

        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staging, &storage).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let expected: [[f32; 4]; 4] = [[0., 1., 0., 1.], [1., 0., 0., 1.], [0., 0., 1., 1.], [1., 1., 0., 1.]];
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Compute SampleLevel, Load and deferred update differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;

        let rtv = device.create_render_target_view(&texture).map_err(js)?;
        ctx.set_render_target(Some(&rtv)).map_err(js)?;
        if ctx.compute_texture_resource(4).is_some() {
            return Err(js("RTV binding left overlapping compute SRV"));
        }
        ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
        if ctx.compute_texture_resource(4).is_some() {
            return Err(js("Compute SRV rebound while overlapping RTV was active"));
        }
        verify_resource_dimensions(renderer, &device).await
    }
}

async fn verify_resource_dimensions(renderer: &mut Renderer, device: &ringdx::direct3d11::Device) -> Result<(), JsValue> {
    use ringdx::direct3d11::{
        BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode, Texture2DDesc,
        TextureBind, TextureUsage,
    };
    let texture = device.create_texture_2d(Texture2DDesc {
        width: 16, height: 8, mip_levels: 3, format: PixelFormat::Abgr8888,
        bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
    }, None).map_err(js)?;
    let mip_view = device.create_shader_resource_view(&texture, 1, 2).map_err(js)?;
    let desc = BufferDesc { byte_width: 96, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default };
    let output = device.create_storage_buffer(desc, BufferLayout::Structured { stride: 16 }, None).map_err(js)?;
    let uav = device.create_buffer_unordered_access_view(&output, 0..6).map_err(js)?;
    let staging = device.create_buffer(BufferDesc { bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
    let shader = device.create_compute_shader(&modern_shader_bytes::compute_texture_dimensions_shader(3, false)).map_err(js)?;
    let ctx = device.immediate_context();
    ctx.set_compute_shader(Some(&shader)).map_err(js)?;
    ctx.set_compute_unordered_access_view(0, Some(&uav)).map_err(js)?;
    let inf = f32::INFINITY.to_bits();
    let check = async |renderer: &mut Renderer, expected: [[u32; 4]; 6]| {
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let read = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let actual = read.bytes().unwrap();
        if actual != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Texture resinfo: {actual:?}, expected {expected:?}")));
        }
        read.unmap().map_err(js)
    };
    let unbound = [[0; 4], [0; 4], [0; 4], [inf, inf, 0, 0], [inf, inf, 0, 0], [0; 4]];
    for (view, expected) in [
        (Some(&mip_view), [
            [8, 4, 0, 2],
            [4, 2, 0, 2],
            [0, 0, 0, 2],
            [0.25f32.to_bits(), 0.5f32.to_bits(), 0, 2f32.to_bits()],
            [inf, inf, 0, 2f32.to_bits()],
            [8f32.to_bits(), 4f32.to_bits(), 0, 2f32.to_bits()],
        ]),
        (None, unbound),
    ] {
        ctx.set_compute_texture_resource(4, view).map_err(js)?;
        check(renderer, expected).await?;
    }
    let array = device.create_texture_2d_array(
        Texture2DDesc { width: 8, height: 4, mip_levels: 2,
            format: PixelFormat::Typed(ringdx::graphics::TypedFormat::R32Float),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default },
        4, None,
    ).map_err(js)?;
    let view = device.create_texture_unordered_access_view_at_layers(&array, 1, 1..3).map_err(js)?;
    let shader = device.create_compute_shader(&modern_shader_bytes::compute_texture_dimensions_shader(8, true)).map_err(js)?;
    ctx.set_compute_shader(Some(&shader)).map_err(js)?;
    ctx.set_compute_texture_unordered_access_view(4, Some(&view)).map_err(js)?;
    check(renderer, [
        [4, 2, 2, 1],
        [0, 0, 0, 1],
        [0, 0, 0, 1],
        [inf, inf, 0, 1f32.to_bits()],
        [inf, inf, 0, 1f32.to_bits()],
        [4f32.to_bits(), 2f32.to_bits(), 2f32.to_bits(), 1f32.to_bits()],
    ]).await?;
    ctx.set_compute_texture_unordered_access_view(4, None).map_err(js)?;
    check(renderer, unbound).await
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_compute_multisample_planes(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::modern::TextureAspect,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(131)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let output = device.create_storage_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, BufferLayout::Structured { stride: 16 }, None).map_err(js)?;
        let uav = device.create_buffer_unordered_access_view(&output, 0..1).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&uav)).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for (declared, samples, depth, sample, expected) in [
            (4, 4, false, 2, [1f32, 0., 0., 1.]),
            (0, 8, false, 7, [1., 0., 0., 1.]),
            (4, 4, true, 2, [0.5, 0., 0., 1.]),
            (0, 4, true, 7, [0., 0., 0., 1.]),
        ] {
            let (format, bind) = if depth {
                (PixelFormat::Z32Float, TextureBind::DEPTH_STENCIL)
            } else {
                (PixelFormat::Abgr8888, TextureBind::RENDER_TARGET)
            };
            let desc = Texture2DDesc {
                width: 4, height: 4, mip_levels: 1, format,
                bind: bind | TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
            };
            let texture = if depth {
                device.create_typeless_depth_texture_2d(desc, samples)
            } else {
                device.create_multisampled_texture_2d(desc, samples)
            }.map_err(js)?;
            let srv = if depth {
                let view = device.create_depth_stencil_view(&texture, 0).map_err(js)?;
                ctx.clear_depth_stencil_view(renderer, &view, Some(0.5), None).map_err(js)?;
                device.create_depth_shader_resource_view(&texture, TextureAspect::Depth, 0, 1)
            } else {
                let view = device.create_render_target_view(&texture).map_err(js)?;
                ctx.clear_render_target_view(renderer, &view, [1., 0., 0., 1.]).map_err(js)?;
                device.create_shader_resource_view(&texture, 0, 1)
            }.map_err(js)?;
            let shader = device.create_compute_shader(&modern_shader_bytes::compute_ms_load_shader(declared, sample)).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(|err| js(format!(
                "Compute LoadMS declared={declared}, samples={samples}, depth={depth}, sample={sample}: {err:?}"
            )))?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "Compute LoadMS declared={declared}, samples={samples}, depth={depth}, sample={sample}: {:?}, expected {expected:?}", map.bytes()
                )));
            }
            map.unmap().map_err(js)?;
        }
        verify_rgb32_multisample(renderer, &device, &output, &staging).await
    }
}

async fn verify_rgb32_multisample(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    output: &ringdx::direct3d11::Buffer,
    staging: &ringdx::direct3d11::Buffer,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, CpuAccess, InputElement, MapMode, Texture2DDesc,
            TextureBind, TextureData, TextureUsage,
            queries::{FORMAT_BLENDABLE, FORMAT_MULTISAMPLE_LOAD, FORMAT_MULTISAMPLE_RESOLVE, FORMAT_TYPED_UAV},
        },
        graphics::{BlendFactor, Cull, Rect, TypedFormat, modern::{ColorOutput, VertexFormat, Viewport}, programmable::{Assembly, Blend, BlendOp}},
    };

    let ctx = device.immediate_context();
    let alpha = Blend { source: BlendFactor::DstAlpha, destination: BlendFactor::Zero, op: BlendOp::Add };
    let rgb_blend = device.create_blend_state(ColorOutput {
        blend: Some([alpha; 2]), ..Default::default()
    }).map_err(js)?;
    let vertex = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader()).map_err(js)?;
    let layout = device.create_input_layout(&[InputElement {
        semantic: "POSITION", semantic_index: 0, offset: 0,
        format: VertexFormat::Float4, slot: 0, per_instance: false,
    }], &vertex).map_err(js)?;
    let triangle = [[-1f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
    let buffer = device.create_buffer(BufferDesc {
        byte_width: size_of_val(&triangle) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
    }, Some(bytemuck::bytes_of(&triangle))).map_err(js)?;
    ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
    ctx.set_input_layout(Some(&layout)).map_err(js)?;
    ctx.set_vertex_buffer(0, Some(&buffer), 16, 0).map_err(js)?;
    ctx.set_cull_mode(Cull::None).map_err(js)?;
    ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
    ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 3., height: 2., near: 0., far: 1. })).map_err(js)?;

    let initial = [0.25f32, 0.5, -1., 0.];
    let drawn = [1.25f32, -0.5, 3., 0.];
    for (kind, component, values, before, after) in [
        (TypedFormat::Rgb32Float, 0x5555, initial, [0.25f32, 0.5, -1., 1.].map(f32::to_bits),
            [1.25f32, -0.5, 3., 1.].map(f32::to_bits)),
        (TypedFormat::Rgb32Uint, 0x4444, [17., 31., 47., 53.], [17, 31, 47, 1], [0xfedc_ba98, 7, 9, 1]),
        (TypedFormat::Rgb32Sint, 0x3333, [-17., 31., -47., 53.], [(-17i32) as u32, 31, (-47i32) as u32, 1],
            [i32::MIN as u32, 7, (-9i32) as u32, 1]),
    ] {
        let integer = kind.is_integer();
        let roles = device.check_format_support(kind as u32).map_err(js)?;
        let roles_mask = FORMAT_MULTISAMPLE_LOAD | FORMAT_MULTISAMPLE_RESOLVE | FORMAT_BLENDABLE | FORMAT_TYPED_UAV;
        let expected_roles = FORMAT_MULTISAMPLE_LOAD | if integer { 0 } else {FORMAT_MULTISAMPLE_RESOLVE | FORMAT_BLENDABLE};
        if roles & roles_mask != expected_roles {
            return Err(js(format!("{kind:?} multisample role mask {roles:#x}")));
        }
        let code = if integer {
            modern_shader_bytes::integer_target_pixel_shader(component == 0x3333, [after[0], after[1], after[2], 99])
        } else {
            modern_shader_bytes::color_target_pixel_shader(drawn)
        };
        let pixel = device.create_pixel_shader(&code).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let desc = Texture2DDesc {
            width: 3, height: 2, mip_levels: 1, format: PixelFormat::Typed(kind),
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
        };
        for samples in [4, 8] {
            let image = device.create_multisampled_texture_2d(desc, samples).map_err(js)?;
            let view = device.create_render_target_view(&image).map_err(js)?;
            ctx.clear_render_target_view(renderer, &view, values).map_err(js)?;
            ctx.set_render_target(Some(&view)).map_err(js)?;
            ctx.set_blend_state(None, None, 1 << 1).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.set_render_target(None).map_err(js)?;
            let srv = device.create_shader_resource_view(&image, 0, 1).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
            for (sample, expected) in [(1, after), (2, before), (samples, [0, 0, 0, before[3]])] {
                let code = modern_shader_bytes::compute_typed_ms_load_shader(samples, sample, component);
                let shader = device.create_compute_shader(&code).map_err(js)?;
                ctx.set_compute_shader(Some(&shader)).map_err(js)?;
                ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                ctx.copy_buffer_with_renderer(renderer, staging, output).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, staging, MapMode::Read).await.map_err(js)?;
                if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                    return Err(js(format!("{kind:?} {samples}x sample {sample}: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            if integer { continue; }
            let resolved = device.create_texture_2d(desc, None).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&image, 0, 0)).map_err(js)?;
            let readback = device.create_texture_2d(Texture2DDesc {
                bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
            }, None).map_err(js)?;
            let check = async |renderer: &mut Renderer, colors: [[u32; 3]; 6]| {
                ctx.copy_texture_2d(renderer, &readback, &resolved).map_err(js)?;
                let map = ctx.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
                if map.bytes().unwrap().len() != map.row_pitch() as usize * 2
                    || !map.bytes().unwrap().chunks_exact(map.row_pitch() as usize).zip(colors.chunks_exact(3))
                    .all(|(actual, expected)| &actual[..36] == bytemuck::cast_slice(expected)) {
                    return Err(js(format!("RGB32F {samples}x packed readback: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)
            };
            let average = std::array::from_fn(|lane| (initial[lane] + (drawn[lane] - initial[lane]) / samples as f32).to_bits());
            check(renderer, [average; 6]).await?;
            let target = device.create_render_target_view(&resolved).map_err(js)?;
            ctx.set_render_target(Some(&target)).map_err(js)?;
            ctx.set_blend_state(Some(&rgb_blend), None, u32::MAX).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.set_render_target(None).map_err(js)?;
            let patch = [3f32.to_bits(), 4f32.to_bits(), 5f32.to_bits()];
            let region = Rect { left: 1, top: 1, right: 2, bottom: 2 };
            ctx.update_texture_2d(renderer, &resolved, 0, Some(region), TextureData {
                bytes: bytemuck::bytes_of(&patch), row_pitch: 12,
            }).map_err(js)?;
            let mut updated = [after[..3].try_into().unwrap(); 6];
            updated[4] = patch;
            check(renderer, updated).await?;
        }
    }
    Ok(())
}
