#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_pixel_uav(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, RasterizerDesc, Texture2DDesc, TextureBind,
                TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, SignedRect,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let geometry: [[f32; 4]; 3] = [[-1., 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vertex = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&geometry)),
            )
            .map_err(js)?;
        let vs = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader()).map_err(js)?;
        let ps = device.create_pixel_shader(&modern_shader_bytes::pixel_raw_uav_shader()).map_err(js)?;
        let input = device.create_input_layout(&[InputElement {
            semantic: "POSITION",
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset: 0,
            per_instance: false,
        }], &vs).map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertex), 16, 0).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 1., height: 1., near: 0., far: 1.})).map_err(js)?;

        let desc = Texture2DDesc {
            width: 1, height: 1, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let target = device.create_texture_2d(desc, None).map_err(js)?;
        let rtv = device.create_render_target_view(&target).map_err(js)?;
        let stage_tex = device.create_texture_2d(Texture2DDesc {
            usage: TextureUsage::Staging(CpuAccess::Read), bind: TextureBind(0), ..desc
        }, None).map_err(js)?;
        let depth = device.create_texture_2d(Texture2DDesc {
            format: PixelFormat::Z16, bind: TextureBind::DEPTH_STENCIL, ..desc
        }, None).map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;

        let memory = device
            .create_storage_buffer(
                BufferDesc {byte_width: 64, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default},
                BufferLayout::Raw,
                Some(bytemuck::bytes_of(&std::array::from_fn::<u32, 16, _>(|i| i as u32))),
            )
            .map_err(js)?;
        let stage_buf = device.create_buffer(
            BufferDesc {byte_width: 64, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read)},
            None,
        ).map_err(js)?;
        let first = device.create_buffer_unordered_access_view(&memory, 4..8).map_err(js)?;
        let shifted = device.create_buffer_unordered_access_view(&memory, 8..12).map_err(js)?;
        let expected1 = [0, 1, 2, 3, 0x1122_3344, 12, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15u32];
        let expected2 = [0, 1, 2, 3, 0x1122_3344, 12, 5, 7, 0x1122_3344, 16, 9, 11, 12, 13, 14, 15u32];
        for (uav, ds, bytes, words) in [
            (&first, None, [0u8,255,0,255], expected1),
            (&shifted, Some(&depth), [0,0,255,255], expected2),
        ] {
            context.clear_render_target_view(renderer, &rtv, [0.,0.,1.,1.]).map_err(js)?;
            if let Some(ds) = ds {
                context.clear_depth_stencil_view(renderer, ds, Some(0.), None).map_err(js)?;
            }
            context.set_output_merger(
                Some((&[Some(&rtv)], ds)),
                Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(uav)), initial_count: u32::MAX}])),
            ).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &stage_buf, &memory).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&words) {
                return Err(js(format!("Pixel UAV store, atomic, bound range, or late depth differed: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            context.copy_texture_2d(renderer, &stage_tex, &target).map_err(js)?;
            let map = context.map_texture_2d(renderer, &stage_tex, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != bytes {
                return Err(js(format!("Pixel UAV color or late depth differed: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        let multisample = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let multisample_rtv = device.create_render_target_view(&multisample).map_err(js)?;
        context.clear_render_target_view(renderer, &multisample_rtv, [0., 0., 1., 1.]).map_err(js)?;
        context.set_output_merger(
            Some((&[Some(&multisample_rtv)], None)),
            Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&first)), initial_count: u32::MAX}])),
        ).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &memory).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        let mut expected = expected2;
        expected[5] = 19;
        expected[6] = 12;
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("8x draw should run the pixel UAV atomic once: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        context.resolve_texture_2d(renderer, (&target, 0, 0), (&multisample, 0, 0)).map_err(js)?;
        context.copy_texture_2d(renderer, &stage_tex, &target).map_err(js)?;
        let map = context.map_texture_2d(renderer, &stage_tex, 0, 0, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap()[..4] != [0, 255, 0, 255] {
            return Err(js(format!("8x pixel UAV draw color differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let early = device.create_pixel_shader(&modern_shader_bytes::early_depth_pixel_uav_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&early)).map_err(js)?;
        context.set_output_merger(
            Some((&[Some(&rtv)], Some(&depth))),
            Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&first)), initial_count: u32::MAX}])),
        ).map_err(js)?;
        context.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.]).map_err(js)?;
        let predicate = device.create_occlusion_predicate().map_err(js)?;
        for (clear_depth, visible, word) in [(0., false, 19), (1., true, 26)] {
            context.clear_depth_stencil_view(renderer, &depth, Some(clear_depth), None).map_err(js)?;
            context.begin_occlusion_predicate(&predicate).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &stage_buf, &memory).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            expected[5] = word;
            if context.get_occlusion_predicate_data(&predicate).map_err(js)? != Some(visible)
                || map.bytes().unwrap() != bytemuck::bytes_of(&expected)
            {
                return Err(js(format!("Forced-early predicate or UAV writes for Z={clear_depth}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        let green = device.create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.])).map_err(js)?;
        context.set_pixel_shader(Some(&green)).map_err(js)?;
        for (depth, color) in [(0.75, [0, 0, 255, 255]), (0.375, [0, 255, 0, 255])] {
            context.set_viewport(Some(Viewport {x: 0., y: 0., width: 1., height: 1., near: depth, far: depth})).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &stage_tex, &target).map_err(js)?;
            let map = context.map_texture_2d(renderer, &stage_tex, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != color {
                return Err(js(format!("Forced-early depth write or discarded color at Z={depth}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }

        let uav_only = device.create_pixel_shader(&modern_shader_bytes::pixel_raw_uav_only_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&uav_only)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 2., y: 1., width: 2.75, height: 1., near: 0., far: 1.})).map_err(js)?;
        let scissored = device.create_rasterizer_state(RasterizerDesc {
            cull: Cull::None,
            scissor_enable: true,
            ..RasterizerDesc::default()
        }).map_err(js)?;
        context.set_rasterizer_state(Some(&scissored)).map_err(js)?;
        context.set_scissor_rect(Some(SignedRect::new(3, 0, 5, 3))).map_err(js)?;
        context.set_blend_state(None, None, 0).map_err(js)?;
        context.set_output_merger(
            Some((&[], None)),
            Some((0, &[OutputUavSlot {view: Some(OutputUav::Buffer(&first)), initial_count: u32::MAX}])),
        ).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &memory).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        expected[5] = 33;
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("RTV-less UAV draw should use viewport/scissor and ignore sample mask: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}
