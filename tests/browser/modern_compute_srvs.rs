#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_large_vertex_buffer_srv(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{modern::Viewport, programmable::Assembly},
            shaders::dxbc::ResourceStage,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(290)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let mut data = vec![0u8; 144 << 20];
        data[12..16].copy_from_slice(&1f32.to_le_bytes());
        let source = device.create_storage_buffer(BufferDesc {
            byte_width: data.len() as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
        }, BufferLayout::Raw, Some(&data)).map_err(js)?;
        let view = device.create_buffer_shader_resource_view(&source, 0..data.len() as u32/4).map_err(js)?;
        drop(data);
        let vertex = device.create_vertex_shader(&modern_shader_bytes::raw_buffer_position_vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([0.25, 0.5, 1., 1.])).map_err(js)?;
        let desc = Texture2DDesc { width: 1, height: 1, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_stage_buffer_resource(ResourceStage::Vertex, 4, Some(&view)).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 1., height: 1., near: 0., far: 1.})).map_err(js)?;
        context.draw(renderer, 1, 0).map_err(js)?;
        context.set_render_target(None).map_err(js)?;
        context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap()[..4] != [64, 128, 255, 255] {
            return Err(js(format!("large vertex SRV yielded {:?}", map.bytes())));
        }
        map.unmap().map_err(js)
    }

    pub async fn verify_d3d11_large_compute_buffer_srvs(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode},
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(289)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let shader = device.create_compute_shader(&modern_shader_bytes::compute_all_buffer_srvs_shader()).map_err(js)?;
        let range = 16 * 1024 * 1024;
        let mut data = vec![0u8; range * 9];
        for slot in 0..9 {
            data[range * slot..range * slot + 4].copy_from_slice(&((slot as u32 + 1) * 7).to_le_bytes());
        }
        let buffer = device.create_storage_buffer(BufferDesc {
            byte_width: data.len() as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
        }, BufferLayout::Raw, Some(&data)).map_err(js)?;
        drop(data);
        let words = range as u32 / 4;
        for slot in 0..9 {
            let view = device.create_buffer_shader_resource_view(&buffer, slot * words..(slot + 1) * words).map_err(js)?;
            ctx.set_compute_shader_resource(slot, Some(&view)).map_err(js)?;
        }
        let output = device.create_storage_buffer(BufferDesc {
            byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, BufferLayout::Structured {stride: 4}, None).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&output, 0..1).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        ctx.dispatch(renderer, [1,1,1]).map_err(|error| js(format!("144 MiB compute resource file: {error:?}")))?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 4, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != 315u32.to_le_bytes() {
            return Err(js(format!("144 MiB paged resource file returned {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;

        let full = device.create_buffer_shader_resource_view(&buffer, 0..9 * words).map_err(js)?;
        ctx.set_compute_shader_resource(0, Some(&full)).map_err(js)?;
        for slot in 1..9 {
            ctx.set_compute_shader_resource(slot, None).map_err(js)?;
        }
        let one = device.create_compute_shader(&modern_shader_bytes::compute_buffer_srv_file(1)).map_err(js)?;
        for (name, program) in [("wide", &shader), ("one", &one)] {
            ctx.set_compute_shader(Some(program)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1])
                .map_err(|error| js(format!("144 MiB individual {name}-register compute SRV: {error:?}")))?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != 7u32.to_le_bytes() {
                return Err(js(format!("144 MiB individual {name}-register compute SRV returned {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        ctx.update_buffer_region(renderer, &buffer, 0, &19u32.to_le_bytes()).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != 19u32.to_le_bytes() {
            return Err(js(format!("144 MiB repeated SRV after update returned {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn verify_d3d11_compute_combined_bindings(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage, UavCounter},
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(288)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let shader = device.create_compute_shader(&modern_shader_bytes::compute_full_resource_registers_shader())
            .map_err(|error| js(format!("Create full register compute shader: {error:?}")))?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        let data: [[u32; 4]; 64] = std::array::from_fn(|slot| [slot as u32 + 1, 0, 0, 0]);
        let buffers = device.create_storage_buffer(
            BufferDesc { byte_width: size_of_val(&data) as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default },
            BufferLayout::Raw, Some(bytemuck::bytes_of(&data)),
        ).map_err(js)?;
        let texture = |format, value: u32| device.create_texture_2d(
            Texture2DDesc { width: 1, height: 1, mip_levels: 1, format: PixelFormat::Typed(format),
                bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default },
            Some(&[TextureData { bytes: bytemuck::bytes_of(&value), row_pitch: 4 }]),
        ).map_err(js);
        let uint = texture(TypedFormat::R32Uint, 7)?;
        let float = texture(TypedFormat::R32Float, 11f32.to_bits())?;
        let int_view = device.create_shader_resource_view(&uint, 0, 1).map_err(js)?;
        let float_view = device.create_shader_resource_view(&float, 0, 1).map_err(js)?;
        for slot in 0..64 {
            let at = slot * 4;
            let view = device.create_buffer_shader_resource_view(&buffers, at..at + 1).map_err(js)?;
            ctx.set_compute_shader_resource(slot, Some(&view)).map_err(js)?;
            ctx.set_compute_texture_resource(slot + 64, Some(if slot < 32 { &int_view } else { &float_view })).map_err(js)?;
        }
        let mut constants = Vec::new();
        for slot in 0..14 {
            let uniform = device.create_buffer(BufferDesc {
                byte_width: 16, bind: BufferBind::CONSTANT, usage: BufferUsage::Default,
            }, Some(bytemuck::bytes_of(&[slot + 1, 0, 0, 0]))).map_err(js)?;
            ctx.set_compute_constant_buffer(slot, Some(&uniform)).map_err(js)?;
            constants.push(uniform);
        }
        let mut outputs = Vec::new();
        let mut views = Vec::new();
        let sentinel = 0xdead_beefu32;
        for slot in 0..8 {
            let output = device.create_storage_buffer(
                BufferDesc { byte_width: 48, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                BufferLayout::Structured { stride: 4 },
                Some(bytemuck::bytes_of(&[sentinel; 12])),
            ).map_err(js)?;
            let view = device.create_buffer_unordered_access_view_with_counter(&output, 1..11, UavCounter::Counter).map_err(js)?;
            ctx.set_compute_unordered_access_view_with_initial_count(slot, Some(&view), slot + 1).map_err(js)?;
            outputs.push(output);
            views.push(view);
        }
        ctx.dispatch(renderer, [1,1,1]).map_err(|error| js(format!("Dispatch 8 writable/128 SRV/14 constants: {error:?}")))?;
        ctx.update_buffer_with_renderer(renderer, &constants[13], bytemuck::bytes_of(&[114u32, 0, 0, 0])).map_err(js)?;
        ctx.dispatch(renderer, [1,1,1]).map_err(js)?;
        let staging = |width| device.create_buffer(BufferDesc {
            byte_width: width, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js);
        let counts = staging(32)?;
        let payload = staging(48)?;
        for (slot, view) in views.iter().enumerate() {
            ctx.copy_structure_count(renderer, &counts, slot as u32 * 4, view).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &payload, &outputs[slot]).map_err(js)?;
            let read = ctx.map_buffer_with_renderer(renderer, &payload, MapMode::Read).await.map_err(js)?;
            let mut expected = [sentinel; 12];
            expected[slot + 2] = 2761 + slot as u32;
            expected[slot + 3] = 2861 + slot as u32;
            if read.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Full register compute UAV u{slot}: {:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
        }
        let expected: [u32;8] = std::array::from_fn(|slot| slot as u32 + 3);
        let count = ctx.map_buffer_with_renderer(renderer, &counts, MapMode::Read).await.map_err(js)?;
        if count.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Full register compute hidden counters: {:?}", count.bytes())));
        }
        count.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn verify_d3d11_compute_buffer_srvs(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(287)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let shader = device.create_compute_shader(&modern_shader_bytes::compute_all_buffer_srvs_shader())
            .map_err(|error| js(format!("128 buffer SRV shader creation: {error:?}")))?;
        let data: [[u32; 4]; 129] = std::array::from_fn(|i| [i as u32, 0xdead_beef, 0, 0]);
        let sources = device.create_storage_buffer(
            BufferDesc { byte_width: size_of_val(&data) as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default },
            BufferLayout::Raw, Some(bytemuck::bytes_of(&data)),
        ).map_err(js)?;
        let output = device.create_storage_buffer(
            BufferDesc { byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            BufferLayout::Structured { stride: 4 }, None,
        ).map_err(js)?;
        let words = device.create_buffer_unordered_access_view(&output, 0..1).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 4, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let desc = Texture2DDesc { width: 1, height: 1, mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint), bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default };
        let image = device.create_texture_2d(desc, None).map_err(js)?;
        let image_view = device.create_texture_unordered_access_view(&image, 0).map_err(js)?;
        let image_read = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&words)).map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(1, Some(&image_view)).map_err(js)?;
        for aliases in [false, true] {
            for slot in 0..128u32 {
                let first = if aliases {4} else {4 * (slot + 1)};
                let view = device.create_buffer_shader_resource_view(&sources, first..first + 1)
                    .map_err(|error| js(format!("128 buffer SRV slot {slot}, element {first}: {error:?}")))?;
                ctx.set_compute_shader_resource(slot, Some(&view)).map_err(js)?;
            }
            ctx.dispatch(renderer, [1,1,1]).map_err(|error| js(format!("All 128 buffer SRVs: {error:?}")))?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let expected: u32 = if aliases {128} else {8256};
            if map.bytes().unwrap() != expected.to_le_bytes() {
                return Err(js(format!("128 buffer SRVs (aliases={aliases}): {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            ctx.copy_texture_2d(renderer, &image_read, &image).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &image_read, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != expected.to_le_bytes() {
                return Err(js(format!("Mixed typed UAV resource alongside 128 buffer SRVs: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_typed_uav_metadata(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(288)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let shader = device
            .create_compute_shader(&modern_shader_bytes::typed_uav_dimensions_with_atomic())
            .map_err(js)?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        let desc = Texture2DDesc {
            width: 8,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let mut textures = Vec::new();
        for width in 1..=8 {
            let texture = device
                .create_texture_2d(Texture2DDesc { width, ..desc }, None)
                .map_err(js)?;
            let view = device
                .create_texture_unordered_access_view(&texture, 0)
                .map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(width - 1, Some(&view))
                .map_err(js)?;
            textures.push(texture);
        }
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
        for (unbind, expected) in [(false, 52u32), (true, 96u32)] {
            if unbind {
                ctx.set_compute_texture_unordered_access_view(5, None)
                    .map_err(js)?;
            }
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &textures[7])
                .map_err(js)?;
            let mapped = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if mapped.bytes().unwrap()[..4] != expected.to_le_bytes() {
                return Err(js(format!(
                    "Shared typed UAV metadata returned {:?}",
                    &mapped.bytes().unwrap()[..4]
                )));
            }
            mapped.unmap().map_err(js)?;
        }
        Ok(())
    }
}
