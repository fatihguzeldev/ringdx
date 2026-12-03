#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_constant_slots(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, ConstantStage, ContextInterface,
                CpuAccess, Device, FeatureLevel, InputElement, MapMode, Texture2DDesc, TextureBind,
                TextureUsage,
            },
            dxgi,
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::ShaderStage,
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(9)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let (vs, ps) = modern_shader_bytes::full_graphics_constants();
        let vs = device.create_vertex_shader(&vs).map_err(js)?;
        let ps = device.create_pixel_shader(&ps).map_err(js)?;
        let layout = device
            .create_input_layout(
                &[InputElement {
                    semantic: "POSITION",
                    semantic_index: 0,
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 0,
                    per_instance: false,
                }],
                &vs,
            )
            .map_err(js)?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        let vertices = [[-1f32, 1., 0., 1.], [3., 1., 0., 1.], [-1., -3., 0., 1.]];
        let vb = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vb), 16, 0).map_err(js)?;
        let constant = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Default,
                },
                Some(bytemuck::bytes_of(&[1f32 / 64., 1. / 32., 0., 1. / 16.])),
            )
            .map_err(js)?;
        for stage in [ShaderStage::Vertex, ShaderStage::Pixel] {
            for slot in 0..14 {
                ctx.set_constant_buffer(stage, slot, Some(&constant))
                    .map_err(js)?;
            }
        }
        let output_desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(output_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let copy = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..output_desc
                },
                None,
            )
            .map_err(js)?;
        ctx.set_render_target(Some(&target)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        let ready = renderer.statistics();
        ctx.draw(renderer, 3, 0).map_err(js)?;
        let repeated = renderer.statistics();
        if repeated.cached_pipelines != ready.cached_pipelines
            || repeated.geometry_bytes_uploaded != ready.geometry_bytes_uploaded
        {
            return Err(js(
                "D3D11 full constant binding failed to reuse a warm pipeline and data",
            ));
        }
        ctx.copy_texture_2d(renderer, &copy, &output).map_err(js)?;
        let map = ctx
            .map_texture_2d(renderer, &copy, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        // Ordinary bindings use all 14 slots in each stage, including the storage-backed ones.
        let expected = [112u8, 223, 0, 255];
        if map.bytes().unwrap()[..4] != expected {
            return Err(js(format!(
                "D3D11 full constant slots produced {:?}",
                &map.bytes().unwrap()[..4]
            )));
        }
        map.unmap().map_err(js)?;

        let viewport = Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        };
        let ring = device
            .create_buffer(
                BufferDesc {
                    byte_width: 65_808,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let upload = device
            .create_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[2u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let count = device
            .create_buffer_unordered_access_view(&arguments, 0..1)
            .map_err(js)?;
        let add = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(1))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&add)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&count))
            .map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_vertex_shader(Some(&vs)).map_err(js)?;
        deferred.set_pixel_shader(Some(&ps)).map_err(js)?;
        deferred.set_input_layout(Some(&layout)).map_err(js)?;
        deferred
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        deferred
            .set_vertex_buffer(0, Some(&vb), 16, 0)
            .map_err(js)?;
        deferred.set_render_target(Some(&target)).map_err(js)?;
        deferred.set_viewport(Some(viewport)).map_err(js)?;
        for (stage, slot, offset) in [
            (ConstantStage::Vertex, 0, 4096),
            (ConstantStage::Pixel, 0, 4112),
            (ConstantStage::Pixel, 1, 4128),
        ] {
            deferred
                .set_constant_buffer_range(stage, slot, Some(&ring), Some([offset, 16]))
                .map_err(js)?;
        }
        deferred
            .clear_render_target_view(&target, [1., 1., 1., 1.])
            .map_err(js)?;
        deferred
            .draw_instanced_indirect(&arguments, 0)
            .map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;

        let versioned = device
            .create_context_state(
                renderer,
                0,
                &[FeatureLevel::Level11_0 as u32],
                ContextInterface::Direct3D11_1,
            )
            .map_err(js)?;
        let original = ctx.swap_device_context_state(&versioned).map_err(js)?;
        ctx.set_constant_buffer_range(ConstantStage::Vertex, 0, Some(&ring), Some([0, 16]))
            .map_err(js)?;
        let late = device.create_texture_2d(copy.desc(), None).map_err(js)?;
        let readbacks = renderer.statistics().readbacks;
        for (values, state, staging, restore) in [
            (
                [[0.25f32, 0., 0., 0.5], [0., 0.5, 0., 0.5]],
                &original,
                &copy,
                true,
            ),
            (
                [[0.5, 0., 0., 0.5], [0., 0., 0.25, 0.5]],
                &versioned,
                &late,
                false,
            ),
        ] {
            ctx.swap_device_context_state(state).map_err(js)?;
            ctx.update_buffer_region(renderer, &upload, 0, bytemuck::bytes_of(&values))
                .map_err(js)?;
            ctx.copy_buffer_region_with_renderer(renderer, &ring, 65_536, &upload, 0..16)
                .map_err(js)?;
            ctx.copy_buffer_region_with_renderer(renderer, &ring, 65_792, &upload, 16..32)
                .map_err(js)?;
            ctx.execute_command_list_with_state(renderer, &commands, restore)
                .map_err(js)?;
            let actual = ctx
                .constant_buffer_range(ConstantStage::Vertex, 0)
                .map(|(_, range)| range);
            if actual != restore.then_some([0, 4096]) {
                return Err(js(format!(
                    "Revision one replay left context range {actual:?}"
                )));
            }
            ctx.copy_texture_2d(renderer, staging, &output)
                .map_err(js)?;
        }
        if renderer.statistics().readbacks != readbacks {
            return Err(js("Revision one replay read GPU data on the CPU"));
        }
        for (staging, expected) in [(&copy, [64, 128, 0, 255]), (&late, [128, 0, 64, 255])] {
            let map = ctx
                .map_texture_2d(renderer, staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let pixel = &map.bytes().unwrap()[..4];
            if pixel != expected {
                return Err(js(format!(
                    "Revision one replay produced {pixel:?}, expected {expected:?}"
                )));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}
