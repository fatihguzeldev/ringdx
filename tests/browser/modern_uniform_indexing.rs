#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_uniform_shader_indices(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, SamplerDesc, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                AddressMode, CompressedFormat, Cull,
                modern::{Filter, VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::{
                ShaderStage,
                dxbc::{ResourceStage, TextureDimension},
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(202)]).map_err(js)?;
        let device = Device::new(
            factory.enum_adapter(0).map_err(js)?,
            &CountedOcclusionProbe(renderer),
        );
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

        let read_pixel = async |renderer: &mut Renderer| -> Result<[u8; 4], JsValue> {
            context
                .copy_texture_2d(renderer, &staging, &target)
                .map_err(js)?;
            let read = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = read.bytes().unwrap()[..4].try_into().unwrap();
            read.unmap().map_err(js)?;
            Ok(actual)
        };
        let constant = |data: &[u8]| {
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
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::uniform_cb_slot_pixel_shader())
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let cb3 = constant(bytemuck::bytes_of(&[[0f32; 4], [0., 0.25, 0., 0.]]))?;
        let cb5 = constant(bytemuck::bytes_of(&[[0f32, 0.5, 0., 0.], [0.; 4]]))?;
        context
            .set_constant_buffer(ShaderStage::Pixel, 3, Some(&cb3))
            .map_err(js)?;
        context
            .set_constant_buffer(ShaderStage::Pixel, 5, Some(&cb5))
            .map_err(js)?;
        for counted in [false, true] {
            for (slot, vector, green) in
                [(0u32, 1, 64), (2, 0, 128), (1, 0, 0), (0, 2, 0), (35, 0, 0)]
            {
                let selection = constant(bytemuck::bytes_of(&[slot, vector, 0, 0]))?;
                context
                    .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                    .map_err(js)?;
                let query = counted
                    .then(|| device.create_occlusion_query())
                    .transpose()
                    .map_err(js)?;
                if let Some(query) = &query {
                    context.begin_occlusion_query(query).map_err(js)?;
                }
                context.draw(renderer, 3, 0).map_err(js)?;
                if let Some(query) = &query {
                    context.end_occlusion_query(renderer, query).map_err(js)?;
                }
                let actual = read_pixel(renderer).await?;
                if actual != [64, green, 0, 255] {
                    return Err(js(format!(
                        "Uniform cb base+{slot}, vector {vector}, counted={counted}: {actual:?}"
                    )));
                }
                if let Some(query) = &query
                    && observe_query(renderer, || context.get_occlusion_query_data(query)).await? != Some(4)
                {
                    return Err(js(
                        "Uniform CB selection skipped samples in the numeric draw",
                    ));
                }
            }
        }
        for (slot, filter) in [(2, Filter::Point), (6, Filter::Linear)] {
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
        let bc1 = [0x00, 0xf8, 0x1f, 0x00, 0, 0, 0, 0];
        let compressed = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    format: PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
                    bind: TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                Some(&[TextureData {
                    bytes: &bc1,
                    row_pitch: 8,
                }]),
            )
            .map_err(js)?;
        let mut texels = [32u8, 0, 0, 255].repeat(4);
        texels[12] = 160;
        let normal = device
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
        let compressed = device
            .create_shader_resource_view(&compressed, 0, 1)
            .map_err(js)?;
        let normal = device
            .create_shader_resource_view(&normal, 0, 1)
            .map_err(js)?;

        let planes = [[8u8, 0, 0, 255], [32, 0, 0, 255], [160, 0, 0, 255]];
        let initial = planes.each_ref().map(|bytes| TextureData {
            bytes,
            row_pitch: 4,
        });
        let layered = device
            .create_texture_2d_array(
                Texture2DDesc {
                    width: 1,
                    height: 1,
                    bind: TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                3,
                Some(&initial),
            )
            .map_err(js)?;
        let first = device
            .create_shader_resource_view_at_layers(&layered, TextureDimension::D2Array, 0, 1, 0, 2)
            .map_err(js)?;
        let shifted = device
            .create_shader_resource_view_at_layers(&layered, TextureDimension::D2Array, 0, 1, 1, 2)
            .map_err(js)?;
        type SampleWitness = (u32, u32, [u8; 4]);
        let unbound = [0; 4];
        let texture_2d: &[SampleWitness] = &[
            (0, 0, [255, 0, 0, 255]),
            (3, 0, [160, 0, 0, 255]),
            (3, 4, [104, 0, 0, 255]),
            (1, 0, unbound),
            (35, 0, unbound),
        ];
        let texture_array: &[SampleWitness] = &[
            (0, 0, [32, 0, 0, 255]),
            (3, 4, [160, 0, 0, 255]),
            (1, 0, unbound),
        ];
        for (dimension, views, expected) in [
            (3, [&compressed, &normal], texture_2d),
            (8, [&first, &shifted], texture_array),
        ] {
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::uniform_texture_sampler_slots_shader(
                    dimension,
                ))
                .map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            for (slot, view) in [4, 7].into_iter().zip(views) {
                context
                    .set_shader_resource(ShaderStage::Pixel, slot, Some(view))
                    .map_err(js)?;
            }
            for &(slot, sampler, expected) in expected {
                let selection = constant(bytemuck::bytes_of(&[slot, sampler, 0, 0]))?;
                context
                    .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                    .map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                let actual = read_pixel(renderer).await?;
                if actual != expected {
                    return Err(js(format!(
                        "Uniform t slot {slot}, s slot {sampler}, texture dimension {dimension}: {actual:?}, expected {expected:?}"
                    )));
                }
            }
        }

        let linkage = device.create_class_linkage().map_err(js)?;
        let pixel = device
            .create_pixel_shader_with_linkage(
                &modern_shader_bytes::uniform_slots_with_class_shader(8),
                Some(&linkage),
            )
            .map_err(js)?;
        let class = linkage.create_class_instance("One", 0, 0, 0, 0).map_err(js)?;
        context.set_pixel_shader_classes(Some(&pixel), &[class]).map_err(js)?;
        for (slot, green) in [(3, 0.125f32), (7, 0.625)] {
            let buffer = constant(bytemuck::bytes_of(&[green, 0., 0., 0.]))?;
            context
                .set_constant_buffer(ShaderStage::Pixel, slot, Some(&buffer))
                .map_err(js)?;
        }
        for (slot, sampler, expected) in [
            (0u32, 0u32, [32, 32, 64, 255]),
            (3, 4, [160, 159, 64, 255]),
            (1, 0, [0, 32, 64, 0]),
            (1, 4, [0, 159, 64, 0]),
        ] {
            let selection = constant(bytemuck::bytes_of(&[slot, sampler, 0, 0]))?;
            context
                .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            let actual = read_pixel(renderer).await?;
            if actual != expected {
                return Err(js(format!(
                    "Linked class with uniform t slot {slot}, s slot {sampler}: {actual:?}, expected {expected:?}"
                )));
            }
        }

        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::uniform_raw_buffer_slots_shader())
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        for (slot, color) in [(4, [0.125f32, 0., 0., 1.]), (7, [0., 0.5, 0., 1.])] {
            let data = [[1f32; 4], color];
            let storage = device
                .create_storage_buffer(
                    BufferDesc {
                        byte_width: 32,
                        usage: BufferUsage::Default,
                        bind: BufferBind::SHADER_RESOURCE,
                    },
                    BufferLayout::Raw,
                    Some(bytemuck::bytes_of(&data)),
                )
                .map_err(js)?;
            let view = device
                .create_buffer_shader_resource_view(&storage, 4..8)
                .map_err(js)?;
            context
                .set_stage_buffer_resource(ResourceStage::Pixel, slot, Some(&view))
                .map_err(js)?;
        }
        for (slot, expected) in [
            (0u32, [32, 0, 0, 255]),
            (3, [0, 128, 0, 255]),
            (1, unbound),
            (35, unbound),
        ] {
            let selection = constant(bytemuck::bytes_of(&[slot, 0, 0, 0]))?;
            context
                .set_constant_buffer(ShaderStage::Pixel, 0, Some(&selection))
                .map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            let actual = read_pixel(renderer).await?;
            if actual != expected {
                return Err(js(format!(
                    "Uniform raw SRV t[{slot}+4] rendered {actual:?}, expected {expected:?}"
                )));
            }
        }
        Ok(())
    }
}
