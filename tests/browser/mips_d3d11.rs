#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_mip_generation(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat as F,
        };

        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(295)])
            .and_then(|factory| factory.enum_adapter(0))
            .map_err(js)?;
        let device = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let formats = [
            (2, PixelFormat::Typed(F::Rgba32Float)),
            (10, PixelFormat::Typed(F::Rgba16Float)),
            (11, PixelFormat::Typed(F::Rgba16Unorm)),
            (13, PixelFormat::Typed(F::Rgba16Snorm)),
            (16, PixelFormat::Typed(F::Rg32Float)),
            (24, PixelFormat::Typed(F::Rgb10A2Unorm)),
            (26, PixelFormat::Typed(F::Rg11B10Float)),
            (31, PixelFormat::Typed(F::Rgba8Snorm)),
            (34, PixelFormat::Typed(F::Rg16Float)),
            (35, PixelFormat::Typed(F::Rg16Unorm)),
            (37, PixelFormat::Typed(F::Rg16Snorm)),
            (41, PixelFormat::Typed(F::R32Float)),
            (49, PixelFormat::Rg8Unorm),
            (51, PixelFormat::Typed(F::Rg8Snorm)),
            (54, PixelFormat::Typed(F::R16Float)),
            (56, PixelFormat::Typed(F::R16Unorm)),
            (58, PixelFormat::Typed(F::R16Snorm)),
            (61, PixelFormat::R8Unorm),
            (63, PixelFormat::Typed(F::R8Snorm)),
            (65, PixelFormat::A8Unorm),
            (85, PixelFormat::Typed(F::Bgr565Unorm)),
        ];
        let mut missing = Vec::new();
        for (id, format) in formats {
            let capabilities = device.check_format_support(id).map_err(js)?;
            if capabilities & ringdx::direct3d11::queries::FORMAT_MIP_AUTOGEN == 0 {
                missing.push(id);
                continue;
            }
            let fail = |label, error| js(format!("GenerateMips DXGI {id} {label}: {error:?}"));
            let desc = Texture2DDesc {
                width: 4,
                height: 4,
                mip_levels: 3,
                format,
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            };
            let texture = device
                .create_texture_2d(desc, None)
                .map_err(|e| fail("create", e))?;
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(|e| fail("staging", e))?;
            let target = device
                .create_render_target_view(&texture)
                .map_err(|e| fail("rtv", e))?;
            let source = device
                .create_shader_resource_view(&texture, 0, 3)
                .map_err(|e| fail("srv", e))?;
            let snorm = [13, 31, 37, 51, 58, 63].contains(&id);
            context
                .clear_render_target_view(
                    renderer,
                    &target,
                    [if snorm { -0.5 } else { 0.5 }, 0.25, 0.75, 1.0],
                )
                .map_err(|e| fail("clear", e))?;
            context
                .generate_mips(renderer, &source)
                .map_err(|e| fail("generate", e))?;
            context
                .copy_texture_2d(renderer, &staging, &texture)
                .map_err(|e| fail("copy", e))?;
            let bytes = format.bytes_per_pixel() as usize;
            let mut texels = Vec::new();
            for level in [0, 1, 2] {
                let map = context
                    .map_texture_2d(renderer, &staging, level, 0, MapMode::Read)
                    .await
                    .map_err(|e| fail("map", e))?;
                let row_bytes = bytes * (4 >> level);
                let first = &map.bytes().unwrap()[..bytes];
                if map
                    .bytes()
                    .unwrap()
                    .chunks_exact(map.row_pitch() as usize)
                    .any(|row| {
                        row[..row_bytes]
                            .chunks_exact(bytes)
                            .any(|pixel| pixel != first)
                    })
                {
                    return Err(js(format!(
                        "GenerateMips DXGI {id} level {level} is nonuniform"
                    )));
                }
                texels.push(map.bytes().unwrap()[..bytes].to_vec());
                map.unmap().map_err(|e| fail("unmap", e))?;
            }
            if texels[0].iter().all(|&byte| byte == 0)
                || texels[1] != texels[0]
                || texels[2] != texels[0]
            {
                return Err(js(format!("GenerateMips DXGI {id} texels: {texels:?}")));
            }
        }
        if !missing.is_empty() {
            return Err(js(format!(
                "Missing mip generation format roles: {missing:?}"
            )));
        }
        let desc = Texture2DDesc {
            width: 4,
            height: 4,
            mip_levels: 3,
            format: PixelFormat::Typed(F::R32Float),
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let data = [
            [0.0f32, 1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [1.0, 1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0, 0.0],
        ];
        let texture = device
            .create_texture_2d(
                desc,
                Some(&[
                    TextureData {
                        bytes: bytemuck::bytes_of(&data),
                        row_pitch: 16,
                    },
                    TextureData {
                        bytes: &[0; 16],
                        row_pitch: 8,
                    },
                    TextureData {
                        bytes: &[0; 4],
                        row_pitch: 4,
                    },
                ]),
            )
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
        let view = device
            .create_shader_resource_view(&texture, 0, 3)
            .map_err(js)?;
        context.generate_mips(renderer, &view).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &texture)
            .map_err(js)?;
        for (level, expected) in [(1, &[0.5f32, 0.0, 1.0, 0.5][..]), (2, &[0.5][..])] {
            let map = context
                .map_texture_2d(renderer, &staging, level, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let edge = (4 >> level) as usize;
            let got = map
                .bytes()
                .unwrap()
                .chunks_exact(map.row_pitch() as usize)
                .flat_map(|row| row[..4 * edge].chunks_exact(4))
                .map(|word| f32::from_le_bytes(word.try_into().unwrap()))
                .collect::<Vec<_>>();
            if got != expected {
                return Err(js(format!(
                    "GenerateMips R32_FLOAT level {level}: {got:?} != {expected:?}"
                )));
            }
            map.unmap().map_err(js)?;
        }
        verify_volume_mip_generation(renderer, &device).await
    }
}

async fn verify_volume_mip_generation(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, CpuAccess, InputElement, MapMode, Texture2DDesc,
            Texture3DDesc, TextureBind, TextureUsage, VolumeData,
        },
        graphics::{
            Cull,
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
        shaders::ShaderStage,
    };
    let context = device.immediate_context();
    let planes: Vec<_> = [0, 32, 200, 96, 160]
        .into_iter()
        .flat_map(|red| [red, 0, 0, 255].repeat(16))
        .collect();
    let volume = device
        .create_texture_3d(
            Texture3DDesc {
                width: 4,
                height: 4,
                depth: 5,
                mip_levels: 3,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            Some(&[
                VolumeData {
                    bytes: &planes,
                    row_pitch: 16,
                    slice_pitch: 64,
                },
                VolumeData {
                    bytes: &[0; 32],
                    row_pitch: 8,
                    slice_pitch: 16,
                },
                VolumeData {
                    bytes: &[0; 4],
                    row_pitch: 4,
                    slice_pitch: 4,
                },
            ]),
        )
        .map_err(js)?;
    let volume_view = device
        .create_volume_shader_resource_view(&volume, 0, 3)
        .map_err(js)?;
    let mut deferred = device.create_deferred_context().map_err(js)?;
    deferred.generate_mips(&volume_view).map_err(js)?;
    let list = deferred.finish_command_list().map_err(js)?;
    context
        .execute_command_list_with_state(renderer, &list, true)
        .map_err(js)?;

    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let target = device.create_texture_2d(desc, None).map_err(js)?;
    let view = device.create_render_target_view(&target).map_err(js)?;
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
    let vertex = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let element = |semantic, offset| InputElement {
        semantic,
        semantic_index: 0,
        slot: 0,
        offset,
        format: VertexFormat::Float4,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
        .map_err(js)?;
    let vertices = [
        [-1f32, 1., 0.5, 1., 0., 0., 0., 1.],
        [3., 1., 0.5, 1., 0., 0., 0., 1.],
        [-1., -3., 0.5, 1., 0., 0., 0., 1.],
    ];
    let positions = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&vertices) as u32,
                usage: BufferUsage::Immutable,
                bind: BufferBind::VERTEX,
            },
            Some(bytemuck::bytes_of(&vertices)),
        )
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&positions), 32, 0)
        .map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
    context.set_render_target(Some(&view)).map_err(js)?;
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&volume_view))
        .map_err(js)?;
    for (mip, layer, expected) in [(0, 2, 200), (1, 0, 24), (1, 1, 112), (2, 0, 68)] {
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::volume_mip_load_shader(layer, mip))
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &staging, &target)
            .map_err(js)?;
        let map = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let actual = &map.bytes().unwrap()[..4];
        if actual != [expected, 0, 0, 255] {
            return Err(js(format!("Volume mip {mip} slice {layer}: {actual:?}")));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}
