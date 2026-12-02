#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_linked_shader_tables(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                SamplerDesc, Texture2DDesc, Texture3DDesc, TextureBind, TextureData, TextureUsage,
                VolumeData,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, Cull, TypedFormat,
                modern::{Filter, VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::{
                ShaderStage,
                dxbc::{ResourceStage, read_class_linkage},
            },
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(194)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let input = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            slot: 0,
            offset,
            format: VertexFormat::Float4,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[input("POSITION", 0), input("COLOR", 16)], &vertex)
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
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context.set_render_target(Some(&view)).map_err(js)?;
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

        let code = modern_shader_bytes::class_linked_pixel_shader();
        let linkage = device.create_class_linkage().map_err(js)?;
        let alternate = linkage
            .create_class_instance("ReD", 0, 0, 0, 0)
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader_with_linkage(&code, Some(&linkage))
            .map_err(js)?;
        let named = linkage.get_class_instance("Named", 0).map_err(js)?;
        let base = linkage
            .create_class_instance("Red", 0, 0, 0, 0)
            .map_err(js)?;
        let early = device
            .create_pixel_shader_with_linkage(
                &modern_shader_bytes::class_linked_early_return_shader(),
                Some(&linkage),
            )
            .map_err(js)?;
        let mixed = device
            .create_pixel_shader_with_linkage(
                &modern_shader_bytes::class_linked_ordinary_subroutine_shader(),
                Some(&linkage),
            )
            .map_err(js)?;
        let system = |pixel: &ringdx::direct3d11::PixelShader,
                      instances: &[ringdx::direct3d11::ClassInstance]| {
            context
                .set_pixel_shader_classes(Some(pixel), instances)
                .map_err(js)?;
            let saved = context.shader_classes(ResourceStage::Pixel);
            if !context
                .pixel_shader()
                .is_some_and(|shader| shader.same_object(pixel))
                || !saved
                    .iter()
                    .zip(instances)
                    .all(|(found, expected)| found.same_object(expected))
                || saved.len() != instances.len()
            {
                return Err(js(
                    "Class binding lost the original shader or instance identity",
                ));
            }
            Ok(())
        };
        for (shader, types, vectors, selector, expected) in [
            (&pixel, [0, 1], [1, 0], 0, [64, 255, 0, 255]),
            (&pixel, [0, 1], [1, 0], 1, [191, 0, 0, 255]),
            (&pixel, [1, 0], [0, 1], 1, [64, 0, 0, 255]),
            (&early, [0, 0], [1, 0], 0, [128, 255, 0, 255]),
            (&early, [0, 0], [1, 0], 1, [64, 255, 0, 255]),
            (&mixed, [0, 1], [1, 0], 0, [64, 255, 64, 255]),
            (&mixed, [0, 1], [1, 0], 1, [191, 0, 0, 255]),
        ] {
            let instances = std::array::from_fn::<_, 2, _>(|slot| {
                if types[slot] == 1 {
                    alternate.clone()
                } else if vectors[slot] == 1 {
                    named.clone()
                } else {
                    base.clone()
                }
            });
            let selection = device
                .create_buffer(
                    BufferDesc {
                        byte_width: 16,
                        usage: BufferUsage::Immutable,
                        bind: BufferBind::CONSTANT,
                    },
                    Some(bytemuck::bytes_of(&[selector as u32, 0, 0, 0])),
                )
                .map_err(js)?;
            system(shader, &instances)?;
            context
                .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &target)
                .map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = &read.bytes().unwrap()[..4];
            if actual != expected {
                return Err(js(format!(
                    "Class types {types:?} at index {selector} rendered {actual:?}"
                )));
            }
            read.unmap().map_err(js)?;
        }
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        if context.pixel_shader().is_some()
            || !context.shader_classes(ResourceStage::Pixel).is_empty()
        {
            return Err(js("A shader with missing class instances remained enabled"));
        }
        let bytes = include_bytes!("../support/dxbc_fxc/interface1.dxbc");
        let metadata = read_class_linkage(bytes).map_err(js)?.unwrap();
        let linkage = device.create_class_linkage().map_err(js)?;
        let pixel = device
            .create_pixel_shader_with_linkage(bytes, Some(&linkage))
            .map_err(js)?;
        let first = linkage
            .create_class_instance(&metadata.types[1].name, 1, 1, 5, 6)
            .map_err(js)?;
        let second = linkage
            .create_class_instance(&metadata.types[0].name, 2, 0, 4, 2)
            .map_err(js)?;
        let mut instances = vec![second; metadata.interface_slot_count() as usize];
        instances[0] = first;
        system(&pixel, &instances)?;

        let constant = |values: &[[f32; 4]]| {
            let data = bytemuck::cast_slice(values);
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: data.len() as u32,
                        usage: BufferUsage::Immutable,
                        bind: BufferBind::CONSTANT,
                    },
                    Some(data),
                )
                .map_err(js)
        };
        let first = constant(&[[0.9, 0., 0., 0.], [0.5, 0., 0., 0.]])?;
        let second = constant(&[[0.25, 0., 0., 0.]])?;
        context
            .set_constant_buffer(ShaderStage::Pixel, 1, Some(&first))
            .map_err(js)?;
        context
            .set_constant_buffer(ShaderStage::Pixel, 2, Some(&second))
            .map_err(js)?;

        let second_texels = [16u8, 0, 0, 255].repeat(16);
        let mut first_texels = [0u8, 0, 0, 255].repeat(16);
        // At (0.25, 0.75), linear filtering averages these four texels. Point would return 255.
        for (pixel, red) in [(9, 128), (12, 128), (13, 255)] {
            first_texels[pixel * 4] = red;
        }
        for (slot, sampler_slot, filter, texels) in [
            (4, 2, Filter::Point, second_texels),
            (5, 6, Filter::Linear, first_texels),
        ] {
            let sampler = device
                .create_sampler_state(SamplerDesc {
                    min: filter,
                    mag: filter,
                    mip: Filter::Point,
                    u: AddressMode::Clamp,
                    v: AddressMode::Clamp,
                    w: AddressMode::Clamp,
                    lod_min: 0.,
                    lod_max: f32::MAX,
                })
                .map_err(js)?;
            let texture = device
                .create_texture_2d(
                    Texture2DDesc {
                        width: 4,
                        height: 4,
                        bind: TextureBind::SHADER_RESOURCE,
                        ..desc
                    },
                    Some(&[TextureData {
                        bytes: &texels,
                        row_pitch: 16,
                    }]),
                )
                .map_err(js)?;
            let srv = device
                .create_shader_resource_view(&texture, 0, 1)
                .map_err(js)?;
            context
                .set_shader_resource(ShaderStage::Pixel, slot, Some(&srv))
                .map_err(js)?;
            context
                .set_sampler(ShaderStage::Pixel, sampler_slot, Some(&sampler))
                .map_err(js)?;
        }

        for (selector, expected) in [(0u32, 64), (252, 80)] {
            let selection = constant(&[[f32::from_bits(selector), 0., 0., 0.]])?;
            context
                .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                .map_err(js)?;
            context
                .clear_render_target_view(renderer, &view, [0., 0., 0., 1.])
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &target)
                .map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = &read.bytes().unwrap()[..4];
            if actual != [expected, 0, 0, 255] {
                return Err(js(format!(
                    "FXC class resource linkage object {selector} rendered {actual:?}"
                )));
            }
            read.unmap().map_err(js)?;
        }
        let linkage = device.create_class_linkage().map_err(js)?;
        let mixed = device
            .create_pixel_shader_with_linkage(
                &modern_shader_bytes::class_linked_mixed_resource_shader(),
                Some(&linkage),
            )
            .map_err(js)?;
        let map = linkage.create_class_instance("Map", 0, 0, 4, 2).map_err(js)?;
        let volume = linkage.create_class_instance("Vol", 0, 0, 5, 6).map_err(js)?;
        system(&mixed, &[map, volume])?;

        let layer = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 1,
                    height: 1,
                    bind: TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                Some(&[TextureData { bytes: &[32, 0, 0, 255], row_pitch: 4 }]),
            )
            .map_err(js)?;
        let volume = device
            .create_texture_3d(
                Texture3DDesc {
                    width: 1,
                    height: 1,
                    depth: 1,
                    mip_levels: 1,
                    format: desc.format,
                    bind: TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Default,
                },
                Some(&[VolumeData { bytes: &[192, 0, 0, 255], row_pitch: 4, slice_pitch: 4 }]),
            )
            .map_err(js)?;
        let layer = device.create_shader_resource_view(&layer, 0, 1).map_err(js)?;
        let volume = device.create_volume_shader_resource_view(&volume, 0, 1).map_err(js)?;
        context.set_shader_resource(ShaderStage::Pixel, 4, Some(&layer)).map_err(js)?;
        context.set_shader_resource(ShaderStage::Pixel, 5, Some(&volume)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.copy_texture_2d(renderer, &staging, &target).map_err(js)?;
        let read = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        if read.bytes().unwrap()[..4] != [32, 192, 255, 255] {
            return Err(js(format!("Mixed Texture2D and Texture3D classes rendered {:?}", &read.bytes().unwrap()[..4])));
        }
        read.unmap().map_err(js)?;
        let linkage = device.create_class_linkage().map_err(js)?;
        let pixel = device
            .create_pixel_shader_with_linkage(
                &modern_shader_bytes::class_runtime_offset_shader(4096),
                Some(&linkage),
            )
            .map_err(js)?;
        let first = linkage
            .create_class_instance("One", 0, 0, 0, 0)
            .map_err(js)?;
        let second = linkage
            .create_class_instance("One", 0, 1, 0, 0)
            .map_err(js)?;
        system(&pixel, &[first, second])?;
        for (selector, expected) in [
            (0u32, [128, 0, 0, 255]),
            (1, [0, 255, 0, 255]),
            (4095, [0, 0, 191, 255]),
            (4096, [0, 0, 0, 255]),
        ] {
            let selection = constant(&[[f32::from_bits(selector), 0., 0., 0.]])?;
            context
                .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &target)
                .map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = &read.bytes().unwrap()[..4];
            if actual != expected {
                return Err(js(format!(
                    "Runtime this and guest ICB index {selector} rendered {actual:?}, expected {expected:?}"
                )));
            }
            read.unmap().map_err(js)?;
        }
        let linkage = device.create_class_linkage().map_err(js)?;
        let pixel = device
            .create_pixel_shader_with_linkage(
                &modern_shader_bytes::class_runtime_cb_slot_shader(),
                Some(&linkage),
            )
            .map_err(js)?;
        let first = linkage.create_class_instance("One", 3, 2, 0, 0).map_err(js)?;
        let second = linkage.create_class_instance("One", 5, 4, 0, 0).map_err(js)?;
        system(&pixel, &[first, second])?;
        for (slot, register, red) in [(3, 3, 0.25), (5, 5, 0.75)] {
            let mut data = vec![[1.; 4]; register + 1];
            data[register] = [red, 0., 0., 1.];
            let field = constant(&data)?;
            context
                .set_constant_buffer(ShaderStage::Pixel, slot, Some(&field))
                .map_err(js)?;
        }
        for (selector, expected) in [(0u32, 64), (1, 191), (2, 0)] {
            let selection = constant(&[[f32::from_bits(selector), 0., 0., 0.]])?;
            context
                .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &target).map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let pixel = &read.bytes().unwrap()[..4];
            if pixel != [expected, 0, 0, 255] {
                return Err(js(format!("Runtime class CB selector {selector} rendered {pixel:?}")));
            }
            read.unmap().map_err(js)?;
        }
        for (slot, filter) in [(2, Filter::Point), (3, Filter::Linear)] {
            let sampler = device
                .create_sampler_state(SamplerDesc {
                    min: filter,
                    mag: filter,
                    mip: Filter::Point,
                    u: AddressMode::Clamp,
                    v: AddressMode::Clamp,
                    w: AddressMode::Clamp,
                    lod_min: 0.,
                    lod_max: f32::MAX,
                })
                .map_err(js)?;
            context
                .set_sampler(ShaderStage::Pixel, slot, Some(&sampler))
                .map_err(js)?;
        }
        for (dimension, integer) in [(3, false), (5, false), (3, true)] {
            let linkage = device.create_class_linkage().map_err(js)?;
            let pixel = device
                .create_pixel_shader_with_linkage(
                    &modern_shader_bytes::class_runtime_texture_array_shader(dimension, integer),
                    Some(&linkage),
                )
                .map_err(js)?;
            let instance = linkage
                .create_class_instance("One", 0, 0, 4, 2)
                .map_err(js)?;
            system(&pixel, &[instance])?;
            for (slot, base) in [(4, 0u8), (5, 32)] {
                let srv = if integer {
                    let bytes = u32::from(base != 0).to_le_bytes();
                    let texture = device
                        .create_texture_2d(
                            Texture2DDesc {
                                width: 1,
                                height: 1,
                                format: PixelFormat::Typed(TypedFormat::R32Uint),
                                bind: TextureBind::SHADER_RESOURCE,
                                ..desc
                            },
                            Some(&[TextureData {
                                bytes: &bytes,
                                row_pitch: 4,
                            }]),
                        )
                        .map_err(js)?;
                    device
                        .create_shader_resource_view(&texture, 0, 1)
                        .map_err(js)?
                } else if dimension == 5 {
                    let mut texels = [base, 0, 0, 255].repeat(8);
                    texels[7 * 4] += 128;
                    let texture = device
                        .create_texture_3d(
                            Texture3DDesc {
                                width: 2,
                                height: 2,
                                depth: 2,
                                mip_levels: 1,
                                format: desc.format,
                                bind: TextureBind::SHADER_RESOURCE,
                                usage: TextureUsage::Default,
                            },
                            Some(&[VolumeData {
                                bytes: &texels,
                                row_pitch: 8,
                                slice_pitch: 16,
                            }]),
                        )
                        .map_err(js)?;
                    device
                        .create_volume_shader_resource_view(&texture, 0, 1)
                        .map_err(js)?
                } else {
                    let mut texels = [base, 0, 0, 255].repeat(4);
                    texels[3 * 4] += 128;
                    let texture = device
                        .create_texture_2d(
                            Texture2DDesc {
                                bind: TextureBind::SHADER_RESOURCE,
                                ..desc
                            },
                            Some(&[TextureData {
                                bytes: &texels,
                                row_pitch: 8,
                            }]),
                        )
                        .map_err(js)?;
                    device
                        .create_shader_resource_view(&texture, 0, 1)
                        .map_err(js)?
                };
                context
                    .set_shader_resource(ShaderStage::Pixel, slot, Some(&srv))
                    .map_err(js)?;
            }
            let expected: &[(u32, u32, u8)] = if integer {
                &[(0, 0, 0), (1, 0, 255), (2, 0, 0)]
            } else if dimension == 5 {
                &[(0, 0, 128), (0, 1, 54), (1, 0, 160), (1, 1, 86), (2, 0, 0)]
            } else {
                &[(0, 0, 128), (0, 1, 72), (1, 0, 160), (1, 1, 104), (2, 0, 0)]
            };
            for &(texture, sampler, red) in expected {
                let selection =
                    constant(&[[f32::from_bits(texture), f32::from_bits(sampler), 0., 0.]])?;
                context
                    .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                    .map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                context
                    .copy_texture_2d(renderer, &staging, &target)
                    .map_err(js)?;
                let read = context
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let actual = &read.bytes().unwrap()[..4];
                if actual != [red, 0, 0, 255] {
                    return Err(js(format!(
                        "Class texture dimension {dimension}, integer={integer}, t[{texture}], s[{sampler}] rendered {actual:?}, expected red {red}"
                    )));
                }
                read.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}
