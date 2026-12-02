#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_typed_texture_uav(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::TypedFormat,
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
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
        Ok(())
    }
}
