#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_texture_uav_clears(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{CpuAccess, Device, MapMode, Texture3DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(281)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let desc = Texture3DDesc {
            width: 3, height: 2, depth: 3, mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::Rgba16Float),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let texture = device.create_texture_3d(desc, None).map_err(js)?;
        let staging = device.create_texture_3d(Texture3DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let all = device.create_volume_unordered_access_view(&texture, 0, 0, 3).map_err(js)?;
        let middle = device.create_volume_unordered_access_view(&texture, 0, 1, 1).map_err(js)?;
        let before = [0x8000u16, 0x7e55, 0x03ff, 0x3c00];
        ctx.clear_texture_unordered_access_view_uint(renderer, &all, before.map(u32::from)).map_err(js)?;
        let check = async |renderer: &mut Renderer, middle: [u16; 4]| {
            ctx.copy_texture_3d(renderer, &staging, &texture).map_err(js)?;
            let map = ctx.map_texture_3d(renderer, &staging, 0, MapMode::Read).await.map_err(js)?;
            let bytes = map.bytes().unwrap();
            for (z, value) in [before, middle, before].into_iter().enumerate() {
                for y in 0..2 {
                    let start = z * map.slice_pitch() as usize + y * map.row_pitch() as usize;
                    let row = &bytes[start..start + 24];
                    if !row.chunks_exact(8).all(|texel| texel == bytemuck::bytes_of(&value)) {
                        return Err(js(format!("Texture UAV clear z={z} y={y}: {row:?}, expected {value:?}")));
                    }
                }
            }
            map.unmap().map_err(js)
        };
        check(renderer, before).await?;

        for (predicate, expected) in [(false, before), (true, [0x3400, 0xb800, 0x4000, 0x3800])] {
            let empty = device.create_occlusion_predicate().map_err(js)?;
            ctx.begin_occlusion_predicate(&empty).map_err(js)?;
            ctx.end_occlusion_predicate(renderer, &empty).map_err(js)?;
            let mut recorded = device.create_deferred_context().map_err(js)?;
            recorded.set_predication(Some(&empty), predicate).map_err(js)?;
            recorded.clear_texture_unordered_access_view_float(&middle, [0.25, -0.5, 2., 0.5]).map_err(js)?;
            let list = recorded.finish_command_list().map_err(js)?;
            ctx.execute_command_list_with_state(renderer, &list, true).map_err(js)?;
            check(renderer, expected).await?;
        }
        Ok(())
    }

    pub async fn verify_d3d11_typed_texture_uav(&mut self) -> Result<(), JsValue> {
        self.verify_d3d11_typed_texture_uav_profile(true).await
    }

    pub async fn verify_d3d11_typed_texture_uav_profile(
        &mut self,
        additional_formats: bool,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, FeatureLevel, MapMode,
                Texture2DDesc, TextureBind, TextureData, TextureUsage,
                creation::{DeviceOutputs, DeviceRequest, create_device},
                queries::FEATURE_D3D11_OPTIONS2,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = create_device(
            &factory,
            renderer,
            DeviceRequest {
                feature_levels: Some(&[FeatureLevel::Level11_0 as u32]),
                ..Default::default()
            },
            DeviceOutputs { device: true, immediate_context: false },
        ).map_err(js)?.device.unwrap();
        let ctx = device.immediate_context();
        let output_desc = BufferDesc {
            byte_width: 32,
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let output = device
            .create_storage_buffer(output_desc, BufferLayout::Structured { stride: 16 }, None)
            .map_err(js)?;
        let u0 = device.create_buffer_unordered_access_view(&output, 0..2).map_err(js)?;
        let staging = device.create_buffer(
            BufferDesc {
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
                ..output_desc
            },
            None,
        ).map_err(js)?;
        for (format, token, alpha) in [
            (TypedFormat::R32Float, 0x5555, 1f32.to_bits()),
            (TypedFormat::R32Uint, 0x4444, 1),
            (TypedFormat::R32Sint, 0x3333, 1),
        ] {
            let mut caps = [0; 8];
            caps[..4].copy_from_slice(&(format as u32).to_le_bytes());
            device.check_feature_support(3, &mut caps).map_err(js)?;
            if u32::from_le_bytes(caps[4..].try_into().unwrap()) & 0xc0 != 0xc0 {
                return Err(js(format!("No typed UAV load/store on {format:?}")));
            }
            let initial = [0x4040_0000u32; 8];
            let desc = Texture2DDesc {
                width: 4,
                height: 2,
                mip_levels: 2,
                format: PixelFormat::Typed(format),
                bind: TextureBind::UNORDERED_ACCESS | TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            };
            let texture = device.create_texture_2d(desc, Some(&[
                TextureData { bytes: bytemuck::bytes_of(&initial), row_pitch: 16 },
                TextureData { bytes: bytemuck::cast_slice(&initial[..2]), row_pitch: 8 },
            ])).map_err(js)?;
            let input0 = device.create_shader_resource_view(&texture, 0, 1).map_err(js)?;
            let input1 = device.create_shader_resource_view(&texture, 1, 1).map_err(js)?;
            let u3 = device.create_texture_unordered_access_view(&texture, 1).map_err(js)?;
            let target = device.create_render_target_view_at_layer(&texture, 1, 0).map_err(js)?;
            ctx.set_render_target(Some(&target)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, Some(&u3)).map_err(js)?;
            if ctx.render_target().is_some() {
                return Err(js("Typed compute UAV did not displace duplicate RTV binding"));
            }
            ctx.set_render_target(Some(&target)).map_err(js)?;
            if ctx.compute_texture_unordered_access_view(3).is_some() {
                return Err(js("RTV did not displace duplicate typed compute UAV"));
            }
            ctx.set_render_target(None).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&input1)).map_err(js)?;
            ctx.set_compute_texture_resource(5, Some(&input0)).map_err(js)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 3, Some(&input1)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, Some(&u3)).map_err(js)?;
            if ctx.compute_texture_resource(4).is_some()
                || !ctx.compute_texture_resource(5).is_some_and(|view| view.same_object(&input0))
                || ctx.shader_resource(ShaderStage::Pixel, 3).is_some()
            {
                return Err(js("D3D11 CS UAV must unbind only overlapping shader subresources"));
            }
            let bytes = modern_shader_bytes::compute_typed_uav_shader(token, 15, true);
            let shader = device.create_compute_shader(&bytes).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&u0)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let expected = [0x3f40_0000u32, 0, 0, alpha, 0, 0, 0, alpha];
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("{format:?} typed UAV exact in-bounds and out-of-bounds results differed: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, None).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != [0;32] {
                return Err(js("An unbound typed UAV read returned nonzero channels"));
            }
            map.unmap().map_err(js)?;

            let read_texture = device.create_texture_2d(Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            }, None).map_err(js)?;
            ctx.copy_texture_2d(renderer, &read_texture, &texture).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &read_texture, 1, 0, MapMode::Read).await.map_err(js)?;
            if &map.bytes().unwrap()[..8] != bytemuck::bytes_of(&[0x4040_0000u32, 0x3f40_0000]) {
                return Err(js(format!("{format:?} texture copy lost writes or changed adjacent pixels: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        let mut options2 = [0; 32];
        device.check_feature_support(FEATURE_D3D11_OPTIONS2, &mut options2).map_err(js)?;
        let mut expected_options = [0; 16];
        expected_options[4..8].copy_from_slice(&u32::from(additional_formats).to_le_bytes());
        if options2[..16] != expected_options {
            return Err(js(format!("FL11_0 reported the wrong 11.3 capabilities: {options2:?}")));
        }
        if !additional_formats {
            return Ok(());
        }
        use TypedFormat as F;
        let f = 0.75f32.to_bits();
        let unorm = (191.0f32 / 255.0).to_bits();
        for (format, dxgi, kind, expected, alpha) in [
            (PixelFormat::Typed(F::Rgba32Float), 2, 0x5555, f, 0),
            (PixelFormat::Typed(F::Rgba32Uint), 3, 0x4444, f, 0),
            (PixelFormat::Typed(F::Rgba32Sint), 4, 0x3333, f, 0),
            (PixelFormat::Typed(F::Rgba16Float), 10, 0x5555, f, 0),
            (PixelFormat::Typed(F::Rgba16Uint), 12, 0x4444, 65535, 0),
            (PixelFormat::Typed(F::Rgba16Sint), 14, 0x3333, 32767, 0),
            (PixelFormat::Abgr8888, 28, 0x5555, unorm, 0),
            (PixelFormat::Typed(F::Rgba8Uint), 30, 0x4444, 255, 0),
            (PixelFormat::Typed(F::Rgba8Sint), 32, 0x3333, 127, 0),
            (PixelFormat::Typed(F::R16Float), 54, 0x5555, f, 1f32.to_bits()),
            (PixelFormat::Typed(F::R16Uint), 57, 0x4444, 65535, 1),
            (PixelFormat::Typed(F::R16Sint), 59, 0x3333, 32767, 1),
            (PixelFormat::R8Unorm, 61, 0x5555, unorm, 1f32.to_bits()),
            (PixelFormat::Typed(F::R8Uint), 62, 0x4444, 255, 1),
            (PixelFormat::Typed(F::R8Sint), 64, 0x3333, 127, 1),
        ] {
            let mut caps = [0; 8];
            caps[..4].copy_from_slice(&u32::to_le_bytes(dxgi));
            device.check_feature_support(3, &mut caps).map_err(js)?;
            if u32::from_le_bytes(caps[4..].try_into().unwrap()) & 0xc0 != 0xc0 {
                return Err(js(format!("No advertised D3D11.3 load/store on {format:?}")));
            }
            let texture = device.create_texture_2d(Texture2DDesc {
                width: 2, height: 1, mip_levels: 1, format,
                bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
            }, None).map_err(js)?;
            let view = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
            let code = modern_shader_bytes::compute_typed_uav_shader(kind, 15, true);
            let shader = device.create_compute_shader(&code).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, Some(&view)).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js(format!("D3D11.3 typed UAV {format:?} issued an internal readback")));
            }
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let actual: [u32; 8] = bytemuck::pod_read_unaligned(map.bytes().unwrap());
            let tolerance = u32::from(matches!(format, PixelFormat::Abgr8888 | PixelFormat::R8Unorm));
            if actual[0].abs_diff(expected) > tolerance || actual[1..] != [0, 0, alpha, 0, 0, 0, alpha] {
                return Err(js(format!("D3D11.3 typed UAV {format:?}: {actual:x?}, expected first {expected:x} and alpha {alpha:x}")));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_layered_uav(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture1DDesc, Texture2DDesc, Texture3DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let out = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 16 },
                None,
            )
            .map_err(js)?;
        let out_view = device.create_buffer_unordered_access_view(&out, 0..2).map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let format = PixelFormat::Typed(TypedFormat::R32Uint);
        let bind = TextureBind::SHADER_RESOURCE | TextureBind::UNORDERED_ACCESS;
        for (shape, write, read, untouched) in [
            (7, [1, 1, 0], [1, 2, 0], [1, 0, 0]),
            (8, [1, 0, 1], [1, 0, 2], [1, 0, 0]),
            (5, [1, 0, 1], [1, 0, 2], [1, 0, 0]),
        ] {
            let (uav, srv) = if shape == 5 {
                let resource = device
                    .create_texture_3d(
                        Texture3DDesc {
                            width: 2, height: 2, depth: 4, mip_levels: 1, format, bind,
                            usage: TextureUsage::Default,
                        },
                        None,
                    )
                    .map_err(js)?;
                (
                    device.create_volume_unordered_access_view(&resource, 0, 1, 2).map_err(js)?,
                    device.create_volume_shader_resource_view(&resource, 0, 1).map_err(js)?,
                )
            } else {
                let resource = if shape == 7 {
                    device.create_texture_1d(Texture1DDesc {
                        width: 2, mip_levels: 1, array_size: 4, format, bind, usage: TextureUsage::Default,
                    }, None)
                } else {
                    device.create_texture_2d_array(Texture2DDesc {
                        width: 2, height: 2, mip_levels: 1, format, bind, usage: TextureUsage::Default,
                    }, 4, None)
                }.map_err(js)?;
                (
                    device.create_texture_unordered_access_view_at_layers(&resource, 0, 1..3).map_err(js)?,
                    device.create_shader_resource_view(&resource, 0, 1).map_err(js)?,
                )
            };
            let shader = device.create_compute_shader(&modern_shader_bytes::compute_typed_uav_at(
                0x4444, 15, true, shape, write,
            )).map_err(js)?;
            let mut deferred = device.create_deferred_context().map_err(js)?;
            deferred.set_compute_shader(Some(&shader)).map_err(js)?;
            deferred.set_compute_unordered_access_view(0, Some(&out_view)).map_err(js)?;
            deferred.set_compute_texture_unordered_access_view(3, Some(&uav)).map_err(js)?;
            deferred.dispatch([1,1,1]).map_err(js)?;
            let command = deferred.finish_command_list().map_err(js)?;
            ctx.execute_command_list_with_state(renderer, &command, true).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&[0x3f40_0000u32, 0, 0, 1, 0, 0, 0, 1]) {
                return Err(js(format!("Layered UAV shape {shape} store/load differed: {:?}",map.bytes())));
            }
            map.unmap().map_err(js)?;

            for (coord, expected) in [(read, 0x3f40_0000u32), (untouched, 0)] {
                let shader = device.create_compute_shader(&modern_shader_bytes::compute_uint_texture_load_at(shape, coord)).map_err(js)?;
                ctx.set_compute_shader(Some(&shader)).map_err(js)?;
                ctx.set_compute_unordered_access_view(0, Some(&out_view)).map_err(js)?;
                ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
                ctx.dispatch(renderer, [1,1,1]).map_err(js)?;
                ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&[expected,0,0,1]) {
                    return Err(js(format!("Layered UAV shape {shape} copyback {coord:?} differed: {:?}",map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_typed_uav_atomics(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, Texture3DDesc, TextureBind, TextureData, TextureUsage, VolumeData,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let out = device.create_storage_buffer(
            BufferDesc {byte_width: 64, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            BufferLayout::Structured {stride: 16},
            None,
        ).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&out, 0..4).map_err(js)?;
        let staging = device.create_buffer(
            BufferDesc {byte_width: 64, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read) },
            None,
        ).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        fn data(bytes: &[u8]) -> TextureData<'_> {
            TextureData { bytes, row_pitch: 8 }
        }
        for (format, component) in [(TypedFormat::R32Uint, 0x4444), (TypedFormat::R32Sint, 0x3333)] {
            let zero = [0u32; 4];
            let initial2 = [0xffff_fff0u32; 4];
            let initial1 = [40u32; 4];
            let resource = device.create_texture_2d_array(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Typed(format),
                    bind: TextureBind::UNORDERED_ACCESS | TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Default,
                },
                4,
                Some(&[data(bytemuck::bytes_of(&zero)), data(bytemuck::bytes_of(&initial1)),
                       data(bytemuck::bytes_of(&initial2)), data(bytemuck::bytes_of(&zero))]),
            ).map_err(js)?;
            let atomic = device.create_compute_shader(&modern_shader_bytes::compute_typed_texture_atomics(component)).map_err(js)?;
            let srv = device.create_shader_resource_view(&resource, 0, 1).map_err(js)?;
            let main = device.create_texture_unordered_access_view_at_layers(&resource, 0, 1..3).map_err(js)?;
            let shifted = device.create_texture_unordered_access_view_at_layers(&resource, 0, 0..2).map_err(js)?;
            for (view, layer, old) in [
                (&main, 2, [0xffff_fff0u32, 0xffff_fff3, 0xffff_fffd, 17]),
                (&main, 2, [23, 26, 26, 17]),
                (&shifted, 1, [40, 43, 43, 17]),
                (&main, 2, [6, 9, 9, 9]),
            ] {
                if old[0] == 6 {
                    let refresh = [6u32; 4];
                    ctx.update_texture_2d_at_layer(renderer, &resource, 0, 2, None, data(bytemuck::bytes_of(&refresh))).map_err(js)?;
                }
                let expected = if old[0] == 6 { 9 } else { 23 };
                ctx.set_compute_shader(Some(&atomic)).map_err(js)?;
                ctx.set_compute_texture_unordered_access_view(3, Some(view)).map_err(js)?;
                ctx.dispatch(renderer, [1,1,1]).map_err(js)?;
                ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                let all_operations = [
                    old,
                    [expected, 0, 0, 1],
                    [0x8000_0033, 0x8000_0011, 0x8000_0077, 0x8000_0072],
                    [0x2100_0000, 0x9000_0003, 0xffff_fff1, 0xffff_ffe0],
                ];
                if map.bytes().unwrap() != bytemuck::bytes_of(&all_operations) {
                    return Err(js(format!("{format:?} atomic previous values or shared typed load differed at {layer}: {:?}",map.bytes())));
                }
                map.unmap().map_err(js)?;

                let read = device.create_compute_shader(&modern_shader_bytes::compute_integer_texture_load_at(8, [1,0,layer], component)).map_err(js)?;
                ctx.set_compute_texture_unordered_access_view(3, None).map_err(js)?;
                ctx.set_compute_shader(Some(&read)).map_err(js)?;
                ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
                ctx.dispatch(renderer, [1,1,1]).map_err(js)?;
                ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
                let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
                if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&[expected,0,0,1]) {
                    return Err(js(format!("{format:?} ordinary SRV saw stale atomic writes at {layer}: {:?}",map.bytes())));
                }
                map.unmap().map_err(js)?;
            }

            // Queue two dispatches on the same cached GPU scratch and then read
            // the ordinary SRV before a CPU map can force submission.
            ctx.set_compute_shader(Some(&atomic)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, Some(&main)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            let read = device.create_compute_shader(&modern_shader_bytes::compute_integer_texture_load_at(
                8, [1, 0, 2], component,
            )).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, None).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
            ctx.set_compute_shader(Some(&read)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if &map.bytes().unwrap()[..32] != bytemuck::bytes_of(&[[15u32, 0, 0, 1]; 2]) {
                return Err(js(format!("{format:?} queued scratch updates differed: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;

            let mut source = vec![0u32; 2048 * 257];
            source[2048 * 257 - 1] = 0xffff_fff0;
            let volume = device.create_texture_3d(
                Texture3DDesc {
                    width: 1, height: 2048, depth: 257, mip_levels: 1,
                    format: PixelFormat::Typed(format),
                    bind: TextureBind::UNORDERED_ACCESS | TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Default,
                },
                Some(&[VolumeData {
                    bytes: bytemuck::cast_slice(&source), row_pitch: 4, slice_pitch: 8192,
                }]),
            ).map_err(js)?;
            let volume_uav = device.create_volume_unordered_access_view(&volume, 0, 0, 257).map_err(js)?;
            let address = [0, 2047, 256];
            let atomic = device.create_compute_shader(&modern_shader_bytes::compute_typed_texture_atomics_at(component, 5, address)).map_err(js)?;
            ctx.set_compute_shader(Some(&atomic)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, Some(&volume_uav)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1])
                .map_err(|error| js(format!("{format:?} compact atomic volume: {error:?}")))?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let expected = [
                [0xffff_fff0u32, 0xffff_fff3, 0xffff_fffd, 17],
                [23, 0, 0, 1],
                [0x8000_0033, 0x8000_0011, 0x8000_0077, 0x8000_0072],
                [0x2100_0000, 0x9000_0003, 0xffff_fff1, 0xffff_ffe0],
            ];
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("{format:?} compact atomic scratch differed: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;

            let srv = device.create_volume_shader_resource_view(&volume, 0, 1).map_err(js)?;
            let read = device.create_compute_shader(&modern_shader_bytes::compute_integer_texture_load_at(5, address, component)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(3, None).map_err(js)?;
            ctx.set_compute_shader(Some(&read)).map_err(js)?;
            ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let mut expected_after_read = expected;
            expected_after_read[0] = [23, 0, 0, 1];
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected_after_read) {
                return Err(js(format!("{format:?} compact volume scatter differed: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }

        Ok(())
    }

    pub async fn verify_d3d11_float_uav_exchange(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(285)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        for (format, expected) in [(41u32, 8), (42, 0x3f), (43, 0x3f), (3, 0)] {
            let mut caps = [0; 8];
            caps[..4].copy_from_slice(&format.to_le_bytes());
            device.check_feature_support(3, &mut caps).map_err(js)?;
            let actual = u32::from_le_bytes(caps[4..].try_into().unwrap());
            if actual & 0x3f != expected {
                return Err(js(format!("Format {format} atomic Support2 {actual:#x}, wanted {expected:#x}")));
            }
        }
        let output = device.create_storage_buffer(
            BufferDesc { byte_width: 32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            BufferLayout::Structured { stride: 16 }, None,
        ).map_err(js)?;
        let target = device.create_buffer_unordered_access_view(&output, 0..2).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 32, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&target)).map_err(js)?;
        let initial = [0x7fc0_1234u32; 6];
        let desc = Texture2DDesc { width: 3, height: 2, mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Float), bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default };
        let texture = device.create_texture_2d(desc, Some(&[TextureData {
            bytes: bytemuck::bytes_of(&initial), row_pitch: 12,
        }])).map_err(js)?;
        let readback = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let image_view = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
        let buffer = device.create_buffer(BufferDesc {
            byte_width: 24, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, Some(bytemuck::bytes_of(&initial))).map_err(js)?;
        let buffer_view = device.create_typed_buffer_unordered_access_view(&buffer, TypedFormat::R32Float, 3..5).map_err(js)?;
        let staged_words = device.create_buffer(BufferDesc {
            byte_width: 24, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let replacement = 0x8000_0000;
        for dimension in [3, 1] {
            let code = modern_shader_bytes::float_uav_exchange_shader(dimension, true, replacement);
            let shader = device.create_compute_shader(&code).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            if dimension == 3 {
                ctx.set_compute_texture_unordered_access_view(3, Some(&image_view)).map_err(js)?;
            } else {
                ctx.set_compute_unordered_access_view(3, Some(&buffer_view)).map_err(js)?;
            }
            ctx.dispatch(renderer, [1,1,1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let result = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let actual = result.bytes().unwrap();
            let expected = [[initial[4], 0, 0, 0], [replacement, 0, 0, 1f32.to_bits()]];
            if actual != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Float exchange dimension {dimension} old/new inputs: {actual:?}")));
            }
            result.unmap().map_err(js)?;
        }
        let mut expected = initial;
        expected[4] = replacement;
        ctx.copy_texture_2d(renderer, &readback, &texture).map_err(js)?;
        let result = ctx.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        if result.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js("R32_FLOAT texture exchange failed to preserve adjacent NaN payloads"));
        }
        result.unmap().map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staged_words, &buffer).map_err(js)?;
        let result = ctx.map_buffer_with_renderer(renderer, &staged_words, MapMode::Read).await.map_err(js)?;
        if result.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js("R32_FLOAT typed buffer exchange did not write its view-relative word"));
        }
        result.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn verify_d3d11_atomic_paging(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        if !matches!(device.create_occlusion_query(), Err(ringdx::direct3d11::Error::UNSUPPORTED)) {
            return Err(js("Counted queries bypassed the negotiated typed atomics capacity"));
        }
        let ctx = device.immediate_context();
        let descriptor = BufferDesc {
            byte_width: 32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let out = device.create_storage_buffer(descriptor, BufferLayout::Structured { stride: 16 }, None).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&out, 0..2).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..descriptor
        }, None).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        let texture = device.create_texture_2d(Texture2DDesc {
            width: 8192, height: 4097, mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        }, None).map_err(js)?;
        let volume_uav = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
        let atomic = device.create_compute_shader(&modern_shader_bytes::compute_paged_texture_atomics()).map_err(js)?;
        ctx.set_compute_shader(Some(&atomic)).map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(3, Some(&volume_uav)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(|error| js(format!("Paged atomic draw: {error:?}")))?;
        ctx.copy_buffer_with_renderer(renderer, &staging, &out).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&[[0u32, 3, 0, 0], [0, 7, 0, 0]]) {
            return Err(js(format!("Paged atomics lost per-page values: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let pixels = device.create_texture_2d(Texture2DDesc {
            width: 2, height: 1, mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint), bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for (x, y) in [(0, 4095), (1, 4096)] {
            ctx.copy_texture_region(renderer, (&pixels, 0, [x, 0]), (&texture, 0, Some(ringdx::graphics::Rect {
                left: 8191, top: y, right: 8192, bottom: y + 1,
            }))).map_err(js)?;
        }
        let map = ctx.map_texture_2d(renderer, &pixels, 0, 0, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&[3u32, 7]) {
            return Err(js(format!("Paged atomics copied back to the wrong rows: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn verify_ordered_texture_atomics_compute(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Rect, TypedFormat},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let desc = BufferDesc {
            byte_width: 64, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let output = device.create_storage_buffer(
            desc, BufferLayout::Structured { stride: 16 }, None
        ).map_err(js)?;
        for slot in 1..7 {
            let raw = device.create_storage_buffer(desc, BufferLayout::Raw, None).map_err(js)?;
            let view = device.create_buffer_unordered_access_view(&raw, 0..1).map_err(js)?;
            ctx.set_compute_unordered_access_view(slot, Some(&view)).map_err(js)?;
        }
        let desc_texture = Texture2DDesc {
            width: 8192, height: 4097, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let texture = device.create_typeless_color_texture_2d(desc_texture, 39, 1, 1, None).map_err(js)?;
        let image = device.create_texture_unordered_access_view_with_format(&texture, 0, 0..1,
            Some(PixelFormat::Typed(TypedFormat::R32Uint))).map_err(js)?;
        let float = device.create_texture_unordered_access_view_with_format(&texture, 0, 0..1,
            Some(PixelFormat::Typed(TypedFormat::R32Float))).map_err(js)?;
        let result = device.create_buffer_unordered_access_view(&output, 0..4).map_err(js)?;

        let args = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, ..desc }, Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[u32::MAX, 0, 1, 1])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&args, 1..2).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let pixels = device.create_texture_2d(Texture2DDesc {
            width: 11, height: 1, bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc_texture
        }, None).map_err(js)?;

        for (threads, row, delta, values, texels) in [
            (1, 4096, 3, [[0u32, 0, 17, 0], [3, 0, 17, 3], [6, 0, 17, 6], [0; 4]],
                [17u32, 0, 0, 17, 0, 0, 17, 0, 0, 0, 9]),
            (2, 4095, u32::MAX, [[0u32, 0, 17, 3], [3, 0, 17, 0], [6, 0, 17, 9], [9, 0, 17, 6]],
                [17u32, 0, 0, 17, 0, 0, 17, 0, 0, 17, 12]),
        ] {
            let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(delta)).map_err(js)?;
            let consume = device.create_compute_shader(&modern_shader_bytes::compute_ordered_texture_atomics(threads, row)).map_err(js)?;
            ctx.set_compute_shader(Some(&produce)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            let count_maps = || maps.call0(&JsValue::UNDEFINED);
            let before_maps = count_maps()?;
            let readbacks = renderer.statistics().readbacks;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.set_compute_shader(Some(&consume)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&result)).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(7, Some(&image)).map_err(js)?;
            ctx.dispatch_indirect(renderer, &args, 4).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != readbacks || count_maps()? != before_maps {
                return Err(js("Ordered texture atomics observed GPU dispatch control on the CPU"));
            }

            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let read = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap() != bytemuck::bytes_of(&values) {
                return Err(js(format!("Ordered texture atomics with {threads} lanes returned {:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
            for (x, left, right) in [(0, 0, 10), (10, 8191, 8192)] {
                ctx.copy_texture_region(renderer, (&pixels, 0, [x, 0]), (&texture, 0, Some(Rect {
                    left, top: row, right, bottom: row + 1,
                }))).map_err(js)?;
            }
            let read = ctx.map_texture_2d(renderer, &pixels, 0, 0, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap() != bytemuck::bytes_of(&texels) {
                return Err(js(format!("Ordered texture atomics modified the wrong texels: {:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
            if threads == 1 {
                let before_maps = count_maps()?;
                let readbacks = renderer.statistics().readbacks;
                ctx.clear_texture_unordered_access_view_float(renderer, &float, [0.; 4]).map_err(js)?;
                ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                ctx.copy_texture_region(renderer, (&pixels, 0, [0, 0]), (&texture, 0, Some(Rect {
                    left: 8191, top: row, right: 8192, bottom: row + 1,
                }))).map_err(js)?;
                renderer.wait().await.map_err(js)?;
                if renderer.statistics().readbacks != readbacks || count_maps()? != before_maps {
                    return Err(js("Typed UAV backing replacement used a CPU transfer"));
                }
                let read = ctx.map_texture_2d(renderer, &pixels, 0, 0, MapMode::Read).await.map_err(js)?;
                let actual = u32::from_le_bytes(read.bytes().unwrap()[..4].try_into().unwrap());
                if actual != 3 {
                    return Err(js(format!("Ordered atomics updated retired typed backing: expected 3, got {actual}")));
                }
                read.unmap().map_err(js)?;
            }
        }
        Ok(())
    }

    pub async fn verify_mixed_ordered_texture_atomics(&mut self, maps: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Rect, TypedFormat},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        for slot in 0..3 {
            let buffer = device.create_storage_buffer(BufferDesc {
                byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, BufferLayout::Raw, None).map_err(js)?;
            let view = device.create_buffer_unordered_access_view(&buffer, 0..1).map_err(js)?;
            ctx.set_compute_unordered_access_view(slot, Some(&view)).map_err(js)?;
        }
        let desc = Texture2DDesc {
            width: 8192, height: 4097, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let mut textures = Vec::new();
        for slot in 3..8 {
            let desc = if slot < 6 {desc} else {Texture2DDesc { width: 1, height: 1, ..desc }};
            let texture = device.create_texture_2d(desc, None).map_err(js)?;
            let view = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
            ctx.set_compute_texture_unordered_access_view(slot, Some(&view)).map_err(js)?;
            textures.push(texture);
        }
        let shader = device.create_compute_shader(&modern_shader_bytes::compute_mixed_texture_atomics()).map_err(js)?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        let before = maps.call0(&JsValue::UNDEFINED)?;
        let readbacks = renderer.statistics().readbacks;
        ctx.dispatch(renderer, [1; 3]).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != readbacks || maps.call0(&JsValue::UNDEFINED)? != before {
            return Err(js("Mixed texture atomics used an implicit readback"));
        }
        let result = device.create_texture_2d(Texture2DDesc {
            width: 5, height: 1, bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        for (index, texture) in textures.iter().enumerate() {
            ctx.copy_texture_region(renderer, (&result, 0, [index as u32, 0]), (texture, 0,
                Some(Rect {left: 0, top: 0, right: 1, bottom: 1}))).map_err(js)?;
        }
        let read = ctx.map_texture_2d(renderer, &result, 0, 0, MapMode::Read).await.map_err(js)?;
        if read.bytes().unwrap() != bytemuck::bytes_of(&[3u32, 4, 5, 6, 7]) {
            return Err(js(format!("Mixed texture atomics wrote {:?}", read.bytes())));
        }
        read.unmap().map_err(js)
    }

    pub async fn verify_typed_uav_binding_pressure(&mut self, maps: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Rect, TypedFormat},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = BufferDesc {
            byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let mut raw = Vec::new();
        for slot in 0..3 {
            let buffer = device.create_storage_buffer(desc, BufferLayout::Raw, None).map_err(js)?;
            let uav = device.create_buffer_unordered_access_view(&buffer, 0..1).map_err(js)?;
            context.set_compute_unordered_access_view(slot, Some(&uav)).map_err(js)?;
            raw.push(buffer);
        }
        let desc_texture = Texture2DDesc {
            width: 8192, height: 8192, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let atomic = device.create_texture_2d_array(desc_texture, 3, None).map_err(js)?;
        let atomic_view = device.create_texture_unordered_access_view_at_layers(&atomic, 0, 0..3).map_err(js)?;
        context.set_compute_texture_unordered_access_view(7, Some(&atomic_view)).map_err(js)?;
        let mut textures = Vec::new();
        for slot in 3..7 {
            let size = Texture2DDesc { width: 2, height: slot - 2, ..desc_texture };
            let texture = device.create_texture_2d(size, None).map_err(js)?;
            let uav = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
            context.clear_texture_unordered_access_view_uint(renderer, &uav, [slot * 10; 4]).map_err(js)?;
            context.set_compute_texture_unordered_access_view(slot, Some(&uav)).map_err(js)?;
            textures.push(texture);
        }
        let code = modern_shader_bytes::compute_texture_atomics_with_typed_stores();
        let shader = device.create_compute_shader(&code).map_err(|error| js(format!("Typed pressure shader: {error:?}")))?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;

        let before_maps = maps.call0(&JsValue::UNDEFINED)?;
        let readbacks = renderer.statistics().readbacks;
        for _ in 0..2 {
            context.dispatch(renderer, [1; 3]).map_err(|error| js(format!("Typed pressure dispatch: {error:?}")))?;
        }
        let result = device.create_texture_2d(Texture2DDesc {
            width: 10, height: 1, bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read),
            ..desc_texture
        }, None).map_err(js)?;
        for (index, texture) in textures.iter().enumerate() {
            context.copy_texture_region(renderer, (&result, 0, [2 * index as u32, 0]), (texture, 0,
                Some(Rect { left: 0, top: 0, right: 2, bottom: 1 }))).map_err(js)?;
        }
        for (layer, x, y, offset) in [(0, 0, 0, 8), (2, 8191, 8191, 9)] {
            context.copy_texture_region_at_layer(renderer, (&result, 0, 0, [offset, 0]), (&atomic, 0, layer,
                Some(Rect { left: x, top: y, right: x + 1, bottom: y + 1 }))).map_err(js)?;
        }
        let staging = device.create_buffer(BufferDesc {
            byte_width: 8, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for (index, source) in raw.iter().take(2).enumerate() {
            context.copy_buffer_region_with_renderer(renderer, &staging, index as u32 * 4, source, 0..4).map_err(js)?;
        }
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != readbacks || maps.call0(&JsValue::UNDEFINED)? != before_maps {
            return Err(js("Typed UAV binding pressure used an implicit readback"));
        }
        let read = context.map_texture_2d(renderer, &result, 0, 0, MapMode::Read).await.map_err(js)?;
        if read.bytes().unwrap() != bytemuck::bytes_of(&[30u32, 30, 51, 40, 61, 50, 71, 60, 55, 18]) {
            return Err(js(format!("Typed UAV binding pressure wrote {:?}", read.bytes())));
        }
        read.unmap().map_err(js)?;
        let read = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if read.bytes().unwrap() != bytemuck::bytes_of(&[9u32, 30]) {
            return Err(js(format!("Typed UAV binding pressure returned old and read-only values {:?}", read.bytes())));
        }
        read.unmap().map_err(js)
    }

    pub async fn verify_grouped_typed_uav_binding_pressure(&mut self, maps: &js_sys::Function, varying_extent: bool) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureUsage, UavCounter,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Rect, TypedFormat},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let output = BufferDesc {
            byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let counter = device.create_storage_buffer(output, BufferLayout::Structured { stride: 4 }, None).map_err(js)?;
        let counter_view = device.create_buffer_unordered_access_view_with_counter(&counter, 0..1, UavCounter::Counter).map_err(js)?;
        for slot in 1..3 {
            let buffer = device.create_storage_buffer(output, BufferLayout::Raw, None).map_err(js)?;
            let uav = device.create_buffer_unordered_access_view(&buffer, 0..1).map_err(js)?;
            context.set_compute_unordered_access_view(slot, Some(&uav)).map_err(js)?;
        }
        let input = device.create_storage_buffer(BufferDesc { bind: BufferBind::SHADER_RESOURCE, ..output },
            BufferLayout::Raw, Some(&7u32.to_le_bytes())).map_err(js)?;
        let srv = device.create_buffer_shader_resource_view(&input, 0..1).map_err(js)?;
        context.set_compute_shader_resource(0, Some(&srv)).map_err(js)?;
        let desc_texture = Texture2DDesc {
            width: 8192, height: 2731, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let mut textures = Vec::new();
        for slot in 3..8 {
            let delta = if varying_extent { slot - 3 } else { 0 };
            let texture = device.create_texture_2d_array(Texture2DDesc {
                width: desc_texture.width - delta,
                height: desc_texture.height + delta,
                ..desc_texture
            }, 3, None).map_err(js)?;
            let view = device.create_texture_unordered_access_view_at_layers(&texture, 0, 0..3).map_err(js)?;
            context.set_compute_texture_unordered_access_view(slot, Some(&view)).map_err(js)?;
            textures.push(texture);
        }
        let code = modern_shader_bytes::compute_grouped_texture_atomics(varying_extent);
        let shader = device.create_compute_shader(&code).map_err(|error| js(format!("Grouped typed pressure shader: {error:?}")))?;
        let before_maps = maps.call0(&JsValue::UNDEFINED)?;
        let readbacks = renderer.statistics().readbacks;
        let groups = if varying_extent { 32_769 } else { 1 };
        let arguments = if varying_extent {
            let packet = device.create_indirect_buffer(
                BufferDesc { byte_width: 16, ..output },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[u32::MAX, 0, 1, 1])),
            ).map_err(js)?;
            let argument_width = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
            let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(groups)).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&argument_width)).map_err(js)?;
            context.dispatch(renderer, [1; 3]).map_err(js)?;
            Some(packet)
        } else {
            None
        };
        context.set_compute_unordered_access_view_with_initial_count(0, Some(&counter_view), 0).map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        match arguments {
            Some(packet) => context.dispatch_indirect(renderer, &packet, 4),
            None => context.dispatch(renderer, [1; 3]),
        }.map_err(|error| js(format!("Grouped typed pressure dispatch: {error:?}")))?;

        let result = device.create_texture_2d(Texture2DDesc {
            width: 10, height: 1, bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read),
            ..desc_texture
        }, None).map_err(js)?;
        for (i, texture) in textures.iter().enumerate() {
            let delta = if varying_extent { i as u32 } else { 0 };
            for (layer, x, y, offset) in [(0, 0, 0, 2 * i), (2, 8191 - delta, 2730 + delta, 2 * i + 1)] {
                context.copy_texture_region_at_layer(renderer, (&result, 0, 0, [offset as u32, 0]),
                    (texture, 0, layer, Some(Rect {left: x, top: y, right: x + 1, bottom: y + 1}))).map_err(js)?;
            }
        }
        let count = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..output
        }, None).map_err(js)?;
        context.copy_structure_count(renderer, &count, 0, &counter_view).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != readbacks || maps.call0(&JsValue::UNDEFINED)? != before_maps {
            return Err(js("Grouped typed UAVs used implicit readback"));
        }
        let read = context.map_texture_2d(renderer, &result, 0, 0, MapMode::Read).await.map_err(js)?;
        let expected = [13u32, 3 * groups, if varying_extent { 14 } else { 0 },
            if varying_extent { 4 * groups } else { 0 }, 15, 5 * groups, 16, 6 * groups, 17, 7 * groups];
        if read.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Grouped typed UAV result {:?}", read.bytes())));
        }
        read.unmap().map_err(js)?;
        let read = context.map_buffer_with_renderer(renderer, &count, MapMode::Read).await.map_err(js)?;
        if read.bytes().unwrap() != groups.to_le_bytes() {
            return Err(js(format!("Grouped typed UAV counter {:?}", read.bytes())));
        }
        read.unmap().map_err(js)
    }

    pub async fn verify_d3d11_native_normalized_uav_stores(&mut self) -> Result<u32, JsValue> {
        use ringdx::{
            graphics::{
                Renderer as _, TypedFormat,
                modern::{Dispatch, DispatchGroups, StorageTexture, TextureDimension},
            },
            shaders::dxbc::ComputeShader,
        };
        let mut available = 0;
        for (index, (format, components, expected)) in [
            (PixelFormat::Abgr8888, [1., 0.5, 0.25, 0.75], [255, 128, 64, 191]),
            (PixelFormat::Typed(TypedFormat::Rgba8Snorm), [-1., 0.5, -0.25, 0.75], [129, 64, 224, 95]),
        ].into_iter().enumerate() {
            if !self.renderer.modern_texture_support(format).typed_uav_store {
                continue;
            }
            available |= 1 << index;
            let image = Image::new(3, 1, format).map_err(js)?;
            let initial = [9, 31, 117, 200, 0, 0, 0, 0, 27, 33, 142, 99];
            image.try_write(|bytes| bytes.copy_from_slice(&initial)).map_err(js)?;
            let code = modern_shader_bytes::compute_store_texture_value(0x5555, components.map(f32::to_bits));
            let shader = std::rc::Rc::new(ComputeShader::parse(&code).map_err(js)?);
            self.renderer.dispatch_modern(&Dispatch {
                pipeline_statistics: &[],
                shader: &shader, predicate: None, groups: DispatchGroups::Direct([1; 3]),
                constants: &[], shader_resources: &[], unordered_access: &[], textures: &[], samplers: &[],
                storage_textures: &[Some(StorageTexture { images: std::slice::from_ref(&image), dimension: TextureDimension::D2 })],
            }).map_err(js)?;
            self.renderer.readback(&image).await.map_err(js)?;
            image.try_read(|bytes| {
                if bytes[..4] != initial[..4] || bytes[4..8] != expected || bytes[8..] != initial[8..] {
                    return Err(js(format!("Native typed UAV {format:?}: {bytes:?}")));
                }
                Ok(())
            }).map_err(js)??;
        }
        Ok(available)
    }

    pub async fn verify_d3d11_typed_uav_store_matrix(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::Device,
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Renderer as _, TypedFormat as F,
                modern::{Dispatch, DispatchGroups, StorageTexture, TextureDimension},
            },
            shaders::dxbc::ComputeShader,
        };
        let float = [1.0f32, 0.5, 0.25, 0.75].map(f32::to_bits);
        let signed_normal = [-1.0f32, 0.5, -0.25, 0.75].map(f32::to_bits);
        let unsigned = [0x1234_5678, 5, 171, u32::MAX];
        let signed = [-65540i32, 20, -2, i32::MAX].map(|word| word as u32);
        let half_source = [1.0008f32, -1.0008, 100_000., f32::INFINITY].map(f32::to_bits);
        let half = [0x3c00, 0xbc00, 0x7bff, 0x7c00];
        let unorm16 = [65535, 32768, 16384, 49151];
        let snorm16 = [-32767i32, 16384, -8192, 24575].map(|word| word as u32);
        let sint16 = [i16::MIN as u32, 20, -2i32 as u32, i16::MAX as u32];
        let unorm8 = [255, 128, 64, 191];
        let snorm8 = [129, 64, 224, 95];
        let sint8 = [i8::MIN as u32, 20, -2i32 as u32, i8::MAX as u32];
        let widths = |bits, channels| std::array::from_fn(|lane| if lane < channels { bits } else { 0 });
        let mut cases = Vec::new();
        let mut typed = |format, class, input, expected, bits| {
            cases.push((PixelFormat::Typed(format), class, input, expected, bits));
        };
        for (count, [f, u, s]) in [
            (4, [F::Rgba32Float, F::Rgba32Uint, F::Rgba32Sint]),
            (2, [F::Rg32Float, F::Rg32Uint, F::Rg32Sint]),
            (1, [F::R32Float, F::R32Uint, F::R32Sint]),
        ] {
            typed(f, 0x5555, float, float, widths(32, count));
            typed(u, 0x4444, unsigned, unsigned, widths(32, count));
            typed(s, 0x3333, signed, signed, widths(32, count));
        }
        for (count, [f, un, u, sn, s]) in [
            (4, [F::Rgba16Float, F::Rgba16Unorm, F::Rgba16Uint, F::Rgba16Snorm, F::Rgba16Sint]),
            (2, [F::Rg16Float, F::Rg16Unorm, F::Rg16Uint, F::Rg16Snorm, F::Rg16Sint]),
            (1, [F::R16Float, F::R16Unorm, F::R16Uint, F::R16Snorm, F::R16Sint]),
        ] {
            typed(f, 0x5555, half_source, half, widths(16, count));
            typed(un, 0x5555, float, unorm16, widths(16, count));
            typed(u, 0x4444, unsigned, [65535, 5, 171, 65535], widths(16, count));
            typed(sn, 0x5555, signed_normal, snorm16, widths(16, count));
            typed(s, 0x3333, signed, sint16, widths(16, count));
        }
        for (count, [u, sn, s]) in [
            (4, [F::Rgba8Uint, F::Rgba8Snorm, F::Rgba8Sint]),
            (2, [F::Rg8Uint, F::Rg8Snorm, F::Rg8Sint]),
            (1, [F::R8Uint, F::R8Snorm, F::R8Sint]),
        ] {
            typed(u, 0x4444, unsigned, [255, 5, 171, 255], widths(8, count));
            typed(sn, 0x5555, signed_normal, snorm8, widths(8, count));
            typed(s, 0x3333, signed, sint8, widths(8, count));
        }
        typed(F::Rgb10A2Unorm, 0x5555, float, [1023, 512, 256, 2], [10, 10, 10, 2]);
        typed(F::Rgb10A2Uint, 0x4444, unsigned, [1023, 5, 171, 3], [10, 10, 10, 2]);
        typed(F::Rg11B10Float, 0x5555, float, [0x3c0, 0x380, 0x1a0, 0], [11, 11, 10, 0]);
        for (format, bits) in [
            (PixelFormat::Abgr8888, [8; 4]),
            (PixelFormat::Rg8Unorm, [8, 8, 0, 0]),
            (PixelFormat::R8Unorm, [8, 0, 0, 0]),
            (PixelFormat::A8Unorm, [0, 0, 0, 8]),
        ] {
            cases.push((format, 0x5555, float, unorm8, bits));
        }
        assert_eq!(cases.len(), 40);
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &self.renderer);
        let mut buffer_cases = 0;

        for (format, component, values, words, bits) in cases {
            if !self.renderer.modern_texture_support(format).typed_uav_store {
                return Err(js(format!("D3D11 required UAV store format unavailable: {format:?}")));
            }
            let image = Image::new(3, 1, format).map_err(js)?;
            let size = format.bytes_per_pixel() as usize;
            let original = (0..image.pitch()).map(|i| (i * 13 + 7) as u8).collect::<Vec<_>>();
            image.try_write(|bytes| bytes.copy_from_slice(&original)).map_err(js)?;
            let code = modern_shader_bytes::compute_store_texture_value(component, values);
            let shader = std::rc::Rc::new(ComputeShader::parse(&code).map_err(js)?);
            self.renderer.dispatch_modern(&Dispatch {
                shader: &shader, predicate: None, pipeline_statistics: &[], groups: DispatchGroups::Direct([1; 3]),
                constants: &[], shader_resources: &[], unordered_access: &[], textures: &[], samplers: &[],
                storage_textures: &[Some(StorageTexture { images: std::slice::from_ref(&image), dimension: TextureDimension::D2 })],
            }).map_err(|error| js(format!("D3D11 UAV store {format:?}: {error:?}")))?;
            self.renderer.readback(&image).await.map_err(|error| js(format!("D3D11 UAV store readback {format:?}: {error:?}")))?;
            let packed = packed_uav_channels(words, bits);
            image.try_read(|bytes| {
                if bytes[..size] != original[..size]
                    || bytes[size..2 * size] != packed[..size]
                    || bytes[2 * size..3 * size] != original[2 * size..3 * size]
                {
                    return Err(js(format!("D3D11 UAV store {format:?}: {:?}, expected texel {:?}", bytes, &packed[..size])));
                }
                Ok(())
            }).map_err(js)??;
            let buffer_format = match format {
                PixelFormat::Typed(format) => format,
                PixelFormat::Abgr8888 => F::Rgba8Unorm,
                PixelFormat::Rg8Unorm => F::Rg8Unorm,
                PixelFormat::R8Unorm => F::R8Unorm,
                PixelFormat::A8Unorm => continue,
                _ => unreachable!(),
            };
            let uint = packed_uav_channels(values, bits);
            verify_buffer_uav_store(
                &mut self.renderer, &device, buffer_format, component, values, &packed[..size], &uint[..size],
            ).await?;
            buffer_cases += 1;
        }
        assert_eq!(buffer_cases, 39);
        Ok(())
    }

    pub async fn verify_d3d11_compact_packed_uav(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture3DDesc, TextureBind, TextureUsage, VolumeData,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let mut data = vec![0; 3 * 2048 * 257];
        let last = data.len() - 3;
        data[last..].copy_from_slice(&[37, 19, 199]);
        let resource = device.create_texture_3d(
            Texture3DDesc {
                width: 3, height: 2048, depth: 257, mip_levels: 1,
                format: PixelFormat::Typed(TypedFormat::R8Uint),
                bind: TextureBind::UNORDERED_ACCESS | TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            Some(&[VolumeData { bytes: &data, row_pitch: 3, slice_pitch: 3 * 2048 }]),
        ).map_err(js)?;
        let uav = device.create_volume_unordered_access_view(&resource, 0, 0, 257).map_err(js)?;
        let srv = device.create_volume_shader_resource_view(&resource, 0, 1).map_err(js)?;
        let store = device.create_compute_shader(&modern_shader_bytes::compute_store_texture_value_at(
            0x4444, [999, 0, 0, 0], 5, [1, 2047, 256],
        )).map_err(js)?;
        ctx.set_compute_shader(Some(&store)).map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(0, Some(&uav)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(0, None).map_err(js)?;
        let desc = BufferDesc {
            byte_width: 32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let output = device.create_storage_buffer(desc, BufferLayout::Structured { stride: 16 }, None).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&output, 0..2).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        ctx.set_compute_texture_resource(4, Some(&srv)).map_err(js)?;
        for (x, expected) in [(0, 37u32), (1, 255), (2, 199)] {
            let shader = device.create_compute_shader(&modern_shader_bytes::compute_integer_texture_load_at(
                5, [x, 2047, 256], 0x4444,
            )).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&[[expected, 0, 0, 1], [0; 4]]) {
                return Err(js(format!("Compact R8_UINT UAV texel {x}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_d3d11_narrow_uav_capacity(
        &mut self,
        bytes: u32,
        trace: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            graphics::{
                Rect, Renderer as _,
                modern::{Dispatch, DispatchGroups, StorageTexture, TextureDimension},
            },
            shaders::dxbc::ComputeShader,
        };
        let images = (0..8).map(|_| Image::new(8192, bytes / 8192, PixelFormat::R8Unorm))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        let views = images.iter().map(|image| Some(StorageTexture {
            images: std::slice::from_ref(image), dimension: TextureDimension::D2,
        })).collect::<Vec<_>>();
        let shader = std::rc::Rc::new(ComputeShader::parse(&modern_shader_bytes::compute_store_narrow_window()).map_err(js)?);
        trace.call1(&JsValue::NULL, &JsValue::TRUE)?;
        self.renderer.dispatch_modern(&Dispatch {
            shader: &shader, predicate: None, pipeline_statistics: &[], groups: DispatchGroups::Direct([1; 3]), constants: &[],
            shader_resources: &[], unordered_access: &[], textures: &[], samplers: &[],
            storage_textures: &views,
        }).map_err(js)?;
        self.renderer.wait().await.map_err(js)?;
        trace.call1(&JsValue::NULL, &JsValue::FALSE)?;
        let output = Image::new(8, 1, PixelFormat::R8Unorm).map_err(js)?;
        let region = Rect { left: 1, top: 0, right: 2, bottom: 1 };
        for (slot, image) in images.iter().enumerate() {
            self.renderer.copy_rect(image, region, &output, slot as u32, 0).map_err(js)?;
        }
        self.renderer.readback(&output).await.map_err(js)?;
        output.try_read(|bytes| {
            if bytes[..8] != [32, 64, 96, 128, 159, 191, 223, 255] {
                return Err(js(format!("D3D11 compact narrow UAV window: {bytes:?}")));
            }
            Ok(())
        }).map_err(js)??;
        Ok(())
    }
}


fn packed_uav_channels(words: [u32; 4], widths: [u32; 4]) -> [u8; 16] {
    words.into_iter().zip(widths).filter(|&(_, width)| width != 0)
        .fold((0u128, 0), |(packed, offset), (word, width)| {
            (packed | ((u128::from(word) & ((1u128 << width) - 1)) << offset), offset + width)
        }).0.to_le_bytes()
}

async fn verify_buffer_uav_store(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    format: ringdx::graphics::TypedFormat,
    component: u32,
    values: [u32; 4],
    packed: &[u8],
    uint: &[u8],
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, MapMode};

    let ctx = device.immediate_context();
    let size = packed.len();
    let initial = (0..5 * size).map(|i| (i * 37 + 19) as u8).collect::<Vec<_>>();
    let desc = BufferDesc {
        byte_width: initial.len() as u32,
        bind: BufferBind::UNORDERED_ACCESS,
        usage: BufferUsage::Default,
    };
    let output = device.create_buffer(desc, Some(&initial)).map_err(js)?;
    let view = device.create_typed_buffer_unordered_access_view(&output, format, 1..4)
        .map_err(|error| js(format!("Required typed Buffer UAV {format:?}: {error:?}")))?;
    let stage = device.create_buffer(BufferDesc {
        bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
    }, None).map_err(js)?;
    let shader = device.create_compute_shader(&modern_shader_bytes::compute_store_buffer_value(component, values))
        .map_err(|error| js(format!("Typed Buffer UAV shader {format:?}: {error:?}")))?;
    ctx.set_compute_shader(Some(&shader)).map_err(js)?;
    ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
    // All four invocations execute together. Adjacent 8/16-bit stores share a
    // word, and the fourth dispatch lane must not disturb the trailing guard.
    ctx.dispatch(renderer, [1, 1, 1])
        .map_err(|error| js(format!("Typed Buffer UAV dispatch {format:?}: {error:?}")))?;
    ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
    let float = component == 0x5555;
    for (operation, expected_texel) in [("store", packed), ("clear Uint", uint), ("clear Float", packed)] {
        match operation {
            "store" => {}
            "clear Uint" => ctx.clear_unordered_access_view_uint(renderer, &view, values).map_err(js)?,
            "clear Float" if float => {
                let mut deferred = device.create_deferred_context().map_err(js)?;
                deferred.clear_unordered_access_view_float(&view, values.map(f32::from_bits)).map_err(js)?;
                let commands = deferred.finish_command_list().map_err(js)?;
                ctx.execute_command_list_with_state(renderer, &commands, true).map_err(js)?;
            }
            "clear Float" => continue,
            _ => unreachable!(),
        }
        ctx.copy_buffer_with_renderer(renderer, &stage, &output).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &stage, MapMode::Read).await.map_err(js)?;
        let mut expected = initial.clone();
        for texel in expected[size..4 * size].chunks_exact_mut(size) {
            texel.copy_from_slice(expected_texel);
        }
        if map.bytes().unwrap() != expected {
            return Err(js(format!("Typed Buffer UAV {format:?} {operation}: expected {expected:?}, got {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}
