#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_color_casts(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, ComputeShader, CpuAccess,
                Device, MapMode, ShaderResourceView, Texture2DDesc, Texture3DDesc, TextureBind,
                TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let adapter = Factory::new(vec![AdapterDesc::new(336)])
            .and_then(|factory| factory.enum_adapter(0))
            .map_err(js)?;
        let device = Device::new(adapter, renderer);
        let context = device.immediate_context();
        let texture = device
            .create_typeless_color_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::RENDER_TARGET
                        | TextureBind::SHADER_RESOURCE
                        | TextureBind::UNORDERED_ACCESS,
                    usage: TextureUsage::Default,
                },
                1,
                1,
                1,
                None,
            )
            .map_err(js)?;
        let float_target = device
            .create_color_render_target_view(&texture, 2, 0, 0..1)
            .map_err(js)?;
        let uint_target = device
            .create_color_render_target_view(&texture, 3, 0, 0..1)
            .map_err(js)?;
        let floats = device
            .create_color_shader_resource_view(&texture, 2, 0, 1)
            .map_err(js)?;
        let uints = device
            .create_color_shader_resource_view(&texture, 3, 0, 1)
            .map_err(js)?;
        let signed = device
            .create_color_shader_resource_view(&texture, 4, 0, 1)
            .map_err(js)?;
        if device
            .create_color_shader_resource_view(&texture, 10, 0, 1)
            .is_ok()
        {
            return Err(js(
                "An unrelated view format was accepted on a typeless color resource",
            ));
        }
        let desc = BufferDesc {
            byte_width: 48,
            usage: BufferUsage::Default,
            bind: BufferBind::UNORDERED_ACCESS,
        };
        let results = device
            .create_storage_buffer(desc, BufferLayout::Structured { stride: 16 }, None)
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    usage: BufferUsage::Staging(CpuAccess::Read),
                    bind: BufferBind(0),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let uint_shader = device
            .create_compute_shader(&modern_shader_bytes::compute_uint_texture_load_at(
                3, [0; 3],
            ))
            .map_err(js)?;
        let sint_shader = device
            .create_compute_shader(&modern_shader_bytes::compute_integer_texture_load_at(
                3, [0; 3], 0x3333,
            ))
            .map_err(js)?;
        let float_shader = device
            .create_compute_shader(&modern_shader_bytes::compute_texture_shader(false))
            .map_err(js)?;
        let read = |renderer: &mut Renderer,
                    resource: &ShaderResourceView,
                    shader: &ComputeShader,
                    slot|
         -> Result<(), JsValue> {
            let output = device
                .create_buffer_unordered_access_view(&results, slot..slot + 1)
                .map_err(js)?;
            context
                .set_compute_texture_resource(4, Some(resource))
                .map_err(js)?;
            context.set_compute_shader(Some(shader)).map_err(js)?;
            context
                .set_compute_unordered_access_view(0, Some(&output))
                .map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)
        };
        let initial = [0.25f32, -0.5, 0.75, 1.];
        let updated = [1.0f32, 0.5, 0.25, 0.125];
        context
            .clear_render_target_view(renderer, &float_target, initial)
            .map_err(js)?;
        read(renderer, &uints, &uint_shader, 0)?;
        read(renderer, &signed, &sint_shader, 1)?;
        context
            .clear_render_target_view(
                renderer,
                &uint_target,
                updated.map(|value| value.to_bits() as f32),
            )
            .map_err(js)?;
        read(renderer, &floats, &float_shader, 2)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &results)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let expected = [
            initial.map(f32::to_bits),
            initial.map(f32::to_bits),
            updated.map(f32::to_bits),
        ];
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "Typeless color GPU alias reads: {:?}",
                map.bytes()
            )));
        }
        map.unmap().map_err(js)?;

        let store = device
            .create_compute_shader(&modern_shader_bytes::compute_typed_uav_at(
                0x4444, 15, false, 3, [0; 3],
            ))
            .map_err(js)?;
        let uav = device
            .create_texture_unordered_access_view_with_format(
                &texture,
                0,
                0..1,
                Some(PixelFormat::Typed(
                    ringdx::graphics::TypedFormat::Rgba32Uint,
                )),
            )
            .map_err(js)?;
        context
            .set_compute_texture_unordered_access_view(3, Some(&uav))
            .map_err(js)?;
        context.set_compute_shader(Some(&store)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .set_compute_texture_unordered_access_view(3, None)
            .map_err(js)?;
        read(renderer, &floats, &float_shader, 0)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &results)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap()[..16] != *bytemuck::bytes_of(&[0.75f32, 0., 0., 0.]) {
            return Err(js(format!(
                "Typeless UINT UAV write through float SRV: {:?}",
                &map.bytes().unwrap()[..16]
            )));
        }
        map.unmap().map_err(js)?;

        for (family, normalized, integer, channels, native) in [
            (27, 28, 30, 4, [32u32, 96, 224, 255]),
            (48, 49, 50, 2, [32, 96, 0, 1]),
            (60, 61, 62, 1, [32, 0, 0, 1]),
        ] {
            let texture = device
                .create_typeless_color_texture_2d(
                    Texture2DDesc {
                        width: 3,
                        height: 2,
                        mip_levels: 1,
                        format: PixelFormat::Abgr8888,
                        bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                        usage: TextureUsage::Default,
                    },
                    family,
                    1,
                    1,
                    None,
                )
                .map_err(js)?;
            let target = device
                .create_color_render_target_view(&texture, normalized, 0, 0..1)
                .map_err(js)?;
            let uint_target = device
                .create_color_render_target_view(&texture, integer, 0, 0..1)
                .map_err(js)?;
            let source = device
                .create_color_shader_resource_view(&texture, integer, 0, 1)
                .map_err(js)?;
            let normalized_source = device
                .create_color_shader_resource_view(&texture, normalized, 0, 1)
                .map_err(js)?;
            let last_uint = device
                .create_compute_shader(&modern_shader_bytes::compute_uint_texture_load_at(
                    3,
                    [2, 1, 0],
                ))
                .map_err(js)?;
            context
                .clear_render_target_view(
                    renderer,
                    &target,
                    [32. / 255., 96. / 255., 224. / 255., 1.],
                )
                .map_err(js)?;
            read(renderer, &source, &uint_shader, 0)?;
            read(renderer, &source, &last_uint, 1)?;
            context
                .clear_render_target_view(renderer, &uint_target, [192., 64., 16., 255.])
                .map_err(js)?;
            read(renderer, &normalized_source, &float_shader, 2)?;
            context
                .copy_buffer_with_renderer(renderer, &staging, &results)
                .map_err(js)?;
            let map = context
                .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                .await
                .map_err(js)?;
            let words = bytemuck::cast_slice::<u8, u32>(map.bytes().unwrap());
            if words[..8] != [native, native].as_flattened()[..] {
                return Err(js(format!(
                    "DXGI {family} packed typeless integer read: {:?}",
                    &words[..8]
                )));
            }
            let obtained: [u32; 4] =
                std::array::from_fn(|i| (255. * f32::from_bits(words[8 + i])).round() as u32);
            let mut expected = [192u32, 64, 16, 255];
            if channels < 3 {
                expected[channels..3].fill(0);
            }
            if obtained != expected {
                return Err(js(format!(
                    "DXGI {family} packed typeless normalized read: {obtained:?} != {expected:?}"
                )));
            }
            map.unmap().map_err(js)?;
        }

        let typed_desc = Texture2DDesc {
            width: 3,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(ringdx::graphics::TypedFormat::Rgb32Uint),
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let rgb32 = device
            .create_typeless_color_texture_2d(typed_desc, 5, 1, 1, None)
            .map_err(js)?;
        let target = device
            .create_color_render_target_view(&rgb32, 6, 0, 0..1)
            .map_err(js)?;
        let source = device
            .create_color_shader_resource_view(&rgb32, 7, 0, 1)
            .map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, initial)
            .map_err(js)?;
        read(renderer, &source, &uint_shader, 0)?;
        let copy = device.create_texture_2d(typed_desc, None).map_err(js)?;
        context
            .copy_texture_2d(renderer, &copy, &rgb32)
            .map_err(js)?;
        let copied = device
            .create_shader_resource_view(&copy, 0, 1)
            .map_err(js)?;
        read(renderer, &copied, &uint_shader, 1)?;

        let bc1 = device
            .create_typeless_color_texture_2d(
                Texture2DDesc {
                    width: 4,
                    height: 4,
                    bind: TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Immutable,
                    ..typed_desc
                },
                70,
                1,
                1,
                Some(&[TextureData {
                    bytes: &[0, 128, 0, 128, 0, 0, 0, 0],
                    row_pitch: 8,
                }]),
            )
            .map_err(js)?;
        let srgb = device
            .create_color_shader_resource_view(&bc1, 72, 0, 1)
            .map_err(js)?;
        read(renderer, &srgb, &float_shader, 2)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &results)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let words = bytemuck::cast_slice::<u8, u32>(map.bytes().unwrap());
        let mut rgb32 = initial.map(f32::to_bits);
        rgb32[3] = 1;
        if words[..8] != [rgb32, rgb32].as_flattened()[..] {
            return Err(js(format!(
                "RGB32 typeless and copy read: {:?}",
                &words[..8]
            )));
        }
        let red = f32::from_bits(words[8]);
        if (red - f32::powf((132. / 255. + 0.055) / 1.055, 2.4)).abs() > 0.004
            || words[9..12] != [0, 0, 1.0f32.to_bits()]
        {
            return Err(js(format!("BC1 sRGB alias decoded {:?}", &words[8..12])));
        }
        map.unmap().map_err(js)?;

        for count in [4, 8] {
            let desc = Texture2DDesc {
                format: PixelFormat::Typed(ringdx::graphics::TypedFormat::Rgba8Uint),
                ..typed_desc
            };
            let ms = device
                .create_typeless_color_texture_2d(desc, 27, count, 1, None)
                .map_err(js)?;
            let target = device
                .create_color_render_target_view(&ms, 28, 0, 0..1)
                .map_err(js)?;
            let norm = device
                .create_color_shader_resource_view(&ms, 28, 0, 1)
                .map_err(js)?;
            let uint = device
                .create_color_shader_resource_view(&ms, 30, 0, 1)
                .map_err(js)?;
            let typed = device
                .create_multisampled_texture_2d(desc, count)
                .map_err(js)?;
            let typed_view = device
                .create_shader_resource_view(&typed, 0, 1)
                .map_err(js)?;
            let load_u32 = device
                .create_compute_shader(&modern_shader_bytes::compute_typed_ms_load_shader(
                    count,
                    count - 1,
                    0x4444,
                ))
                .map_err(js)?;
            let load_norm = device
                .create_compute_shader(&modern_shader_bytes::compute_ms_load_shader(
                    count,
                    count - 1,
                ))
                .map_err(js)?;
            let codes = [32u32, 96, 224, 255];
            context
                .clear_render_target_view(renderer, &target, codes.map(|n| n as f32 / 255.))
                .map_err(js)?;
            read(renderer, &norm, &load_norm, 0)?;
            read(renderer, &uint, &load_u32, 1)?;
            context.copy_texture_2d(renderer, &typed, &ms).map_err(js)?;
            read(renderer, &typed_view, &load_u32, 2)?;
            context
                .copy_buffer_with_renderer(renderer, &staging, &results)
                .map_err(js)?;
            let map = context
                .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                .await
                .map_err(js)?;
            let words = bytemuck::cast_slice::<u8, u32>(map.bytes().unwrap());
            let floats =
                std::array::from_fn(|lane| (f32::from_bits(words[lane]) * 255.).round() as u32);
            if floats != codes || words[4..] != [codes, codes].as_flattened()[..] {
                return Err(js(format!(
                    "{count}× typeless aliases and typed copy read {floats:?}, {:?}",
                    &words[4..]
                )));
            }
            map.unmap().map_err(js)?;

            let resolved = device
                .create_typeless_color_texture_2d(desc, 27, 1, 1, None)
                .map_err(js)?;
            let resolved_view = device
                .create_color_shader_resource_view(&resolved, 30, 0, 1)
                .map_err(js)?;
            let mut deferred = device.create_deferred_context().map_err(js)?;
            deferred
                .resolve_texture_2d_format(
                    (&resolved, 0, 0),
                    (&ms, 0, 0),
                    PixelFormat::Abgr8888Srgb,
                )
                .map_err(js)?;
            let commands = deferred.finish_command_list().map_err(js)?;
            context
                .execute_command_list_with_state(renderer, &commands, true)
                .map_err(js)?;
            read(renderer, &resolved_view, &uint_shader, 0)?;
            context
                .copy_buffer_with_renderer(renderer, &staging, &results)
                .map_err(js)?;
            let map = context
                .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                .await
                .map_err(js)?;
            let words = bytemuck::cast_slice::<u8, u32>(map.bytes().unwrap());
            if words[..4] != codes {
                return Err(js(format!(
                    "{count}× sRGB explicit typeless resolve returned {:?}",
                    &words[..4]
                )));
            }
            map.unmap().map_err(js)?;
        }

        if device.check_format_support(28).map_err(js)?
            & ringdx::direct3d11::queries::FORMAT_TYPED_UAV
            != 0
        {
            let desc = Texture3DDesc {
                width: 3,
                height: 1,
                depth: 2,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                usage: TextureUsage::Default,
                bind: TextureBind::UNORDERED_ACCESS,
            };
            let volume = device.create_texture_3d(desc, None).map_err(js)?;
            let uav = device
                .create_volume_unordered_access_view(&volume, 0, 0, 2)
                .map_err(js)?;
            let shader = device
                .create_compute_shader(&modern_shader_bytes::compute_typed_uav_at(
                    0x5555,
                    15,
                    false,
                    5,
                    [1, 0, 1],
                ))
                .map_err(js)?;
            context.set_compute_shader(Some(&shader)).map_err(js)?;
            context
                .set_compute_texture_unordered_access_view(3, Some(&uav))
                .map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            let stage = device
                .create_texture_3d(
                    Texture3DDesc {
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        bind: TextureBind(0),
                        ..desc
                    },
                    None,
                )
                .map_err(js)?;
            context
                .copy_texture_3d(renderer, &stage, &volume)
                .map_err(js)?;
            let mapped = context
                .map_texture_3d(renderer, &stage, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let values = mapped.bytes().unwrap();
            let mut expected = [0; 24];
            expected[16] = 191;
            if values != expected {
                return Err(js(format!("Native RGBA8 volume UAV stored {values:?}")));
            }
            mapped.unmap().map_err(js)?;
        }
        Ok(())
    }
}
