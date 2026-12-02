#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_color_msaa_arrays(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, Error, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Cull, Rect,
                modern::{TextureDimension, VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };

        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
            .map_err(js)?;
        let vertices: [[f32; 8]; 3] = [
            [-1., -1., 0., 1., 0., 1., 0., 1.],
            [-1., 3., 0., 1., 0., 1., 0., 1.],
            [3., -1., 0., 1., 0., 1., 0., 1.],
        ];
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&buffer), 32, 0)
            .map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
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
        let draw = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let output_view = device.create_render_target_view(&output).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    bind: TextureBind(0),
                    ..desc
                },
                None,
            )
            .map_err(js)?;

        for (samples, averaged) in [(4, [191, 64, 0, 255]), (8, [223, 32, 0, 255])] {
            let fail = |error| js(format!("{samples}x color array: {error:?}"));
            let source = device
                .create_multisampled_texture_2d_array(desc, samples, 3)
                .map_err(fail)?;
            let copied = device
                .create_multisampled_texture_2d_array(desc, samples, 2)
                .map_err(fail)?;
            let resolved = device
                .create_texture_2d_array(desc, 3, None)
                .map_err(fail)?;
            let slice = |layer| {
                device
                    .create_render_target_view_at_layer(&source, 0, layer)
                    .map_err(fail)
            };
            for (layer, color) in [
                (0, [1., 1., 1., 1.]),
                (1, [0., 0., 1., 1.]),
                (2, [1., 0., 0., 1.]),
            ] {
                context
                    .clear_render_target_view(renderer, &slice(layer)?, color)
                    .map_err(fail)?;
            }
            context.set_render_target(Some(&slice(2)?)).map_err(fail)?;
            context.set_pixel_shader(Some(&draw)).map_err(fail)?;
            context.set_blend_state(None, None, 1 << 2).map_err(fail)?;
            context.draw(renderer, 3, 0).map_err(fail)?;
            context
                .set_blend_state(None, None, u32::MAX)
                .map_err(fail)?;
            if context.copy_texture_region_at_layer(
                renderer,
                (&copied, 0, 0, [0, 0]),
                (
                    &source,
                    0,
                    2,
                    Some(Rect {
                        left: 0,
                        top: 0,
                        right: 1,
                        bottom: 1,
                    }),
                ),
            ) != Err(Error::INVALID_ARGUMENT)
            {
                return Err(js(
                    "Multisampled color array allowed a partial subresource copy",
                ));
            }
            context
                .copy_texture_region_at_layer(
                    renderer,
                    (&copied, 0, 0, [0, 0]),
                    (&source, 0, 2, None),
                )
                .map_err(fail)?;

            let srv = device
                .create_shader_resource_view_at_layers(
                    &source,
                    TextureDimension::D2MsArray,
                    0,
                    1,
                    1,
                    2,
                )
                .map_err(fail)?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
                .map_err(fail)?;
            if context.shader_resource(ShaderStage::Pixel, 4).is_some() {
                return Err(js(
                    "SRV was allowed while an intersecting MSAA slice was bound",
                ));
            }
            context.set_render_target(None).map_err(fail)?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
                .map_err(fail)?;
            context.set_render_target(Some(&slice(0)?)).map_err(fail)?;
            if context.shader_resource(ShaderStage::Pixel, 4).is_none() {
                return Err(js("Color array RTV evicted a nonintersecting SRV"));
            }
            context.set_render_target(Some(&slice(1)?)).map_err(fail)?;
            if context.shader_resource(ShaderStage::Pixel, 4).is_some() {
                return Err(js("Color array RTV left an intersecting SRV bound"));
            }
            context
                .set_render_target(Some(&output_view))
                .map_err(fail)?;
            context
                .set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
                .map_err(fail)?;
            for (layer, sample, expected) in [
                (0, 2, [0, 0, 255, 255]),
                (1, 0, [255, 0, 0, 255]),
                (1, 2, [0, 255, 0, 255]),
            ] {
                let ld_ms = device
                    .create_pixel_shader(&modern_shader_bytes::multisample_array_load_shader(
                        0, layer, sample,
                    ))
                    .map_err(fail)?;
                context.set_pixel_shader(Some(&ld_ms)).map_err(fail)?;
                context.draw(renderer, 3, 0).map_err(fail)?;
                context
                    .copy_texture_2d(renderer, &staging, &output)
                    .map_err(fail)?;
                let map = context
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                if map.bytes().unwrap()[..4] != expected {
                    return Err(js(format!(
                        "{samples}x array layer {layer}, sample {sample}: {:?}, expected {expected:?}",
                        &map.bytes().unwrap()[..4]
                    )));
                }
                map.unmap().map_err(fail)?;
            }
            context
                .clear_render_target_view(renderer, &slice(2)?, [1., 1., 0., 1.])
                .map_err(fail)?;
            context.draw(renderer, 3, 0).map_err(fail)?;
            context
                .copy_texture_2d(renderer, &staging, &output)
                .map_err(fail)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            if map.bytes().unwrap()[..4] != [255, 255, 0, 255] {
                return Err(js(
                    "Cleared source slice did not update the resident MSAA array SRV",
                ));
            }
            map.unmap().map_err(fail)?;

            let untouched = device
                .create_render_target_view_at_layer(&resolved, 0, 1)
                .map_err(fail)?;
            context
                .clear_render_target_view(renderer, &untouched, [1., 0., 1., 1.])
                .map_err(fail)?;
            context
                .resolve_texture_2d(renderer, (&resolved, 0, 2), (&copied, 0, 0))
                .map_err(fail)?;
            for (layer, expected) in [(1, [255, 0, 255, 255]), (2, averaged)] {
                context
                    .copy_texture_region_at_layer(
                        renderer,
                        (&staging, 0, 0, [0, 0]),
                        (&resolved, 0, layer, None),
                    )
                    .map_err(fail)?;
                let map = context
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                if map.bytes().unwrap()[..4] != expected {
                    return Err(js(format!(
                        "{samples}x resolved layer {layer}: {:?}, expected {expected:?}",
                        &map.bytes().unwrap()[..4]
                    )));
                }
                map.unmap().map_err(fail)?;
            }
        }
        let large_desc = Texture2DDesc {
            width: 2049,
            height: 2048,
            ..desc
        };
        let clear = device
            .create_multisampled_texture_2d(large_desc, 8)
            .map_err(js)?;
        let copy = device
            .create_multisampled_texture_2d(large_desc, 8)
            .map_err(js)?;
        let view = device.create_render_target_view(&clear).map_err(js)?;
        let resolved = device.create_texture_2d(large_desc, None).map_err(js)?;
        context
            .clear_render_target_view(renderer, &view, [0.75, 0.25, 0.5, 1.])
            .map_err(js)?;
        context
            .copy_texture_2d(renderer, &copy, &clear)
            .map_err(js)?;
        context
            .resolve_texture_2d(renderer, (&resolved, 0, 0), (&copy, 0, 0))
            .map_err(js)?;
        let srv = device
            .create_shader_resource_view(&copy, 0, 1)
            .map_err(js)?;
        context.set_render_target(Some(&output_view)).map_err(js)?;
        context
            .set_shader_resource(ShaderStage::Pixel, 4, Some(&srv))
            .map_err(js)?;
        for y in [2046, 2047] {
            let ld = device
                .create_pixel_shader(&modern_shader_bytes::multisample_texture_load_at(
                    8,
                    7,
                    [2048, y],
                ))
                .map_err(js)?;
            context.set_pixel_shader(Some(&ld)).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context
                .copy_texture_2d(renderer, &staging, &output)
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap()[..4] != [191, 64, 128, 255] {
                return Err(js(format!(
                    "8x last sample in row {y}: {:?}",
                    &map.bytes().unwrap()[..4]
                )));
            }
            map.unmap().map_err(js)?;
            context
                .copy_texture_region(
                    renderer,
                    (&staging, 0, [0, 0]),
                    (
                        &resolved,
                        0,
                        Some(Rect {
                            left: 2048,
                            top: y,
                            right: 2049,
                            bottom: y + 1,
                        }),
                    ),
                )
                .map_err(js)?;
            let map = context
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap()[..4] != [191, 64, 128, 255] {
                return Err(js(format!(
                    "8x last resolved pixel in row {y}: {:?}",
                    &map.bytes().unwrap()[..4]
                )));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}
