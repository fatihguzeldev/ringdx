#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_clip_distances(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(279)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vs = device.create_vertex_shader(&modern_shader_bytes::distance_vertex_shader()).map_err(|err| js(format!("create VS: {err:?}")))?;
        let ps = device.create_pixel_shader(&modern_shader_bytes::distance_pixel_shader(2)).map_err(|err| js(format!("create PS: {err:?}")))?;
        let gs = device.create_geometry_shader(&modern_shader_bytes::distance_geometry_shader()).map_err(|err| js(format!("create GS: {err:?}")))?;
        let (hs, ds) = modern_shader_bytes::distance_tessellation_shaders();
        let hs = device.create_hull_shader(&hs).map_err(|err| js(format!("create HS: {err:?}")))?;
        let ds = device.create_domain_shader(&ds).map_err(|err| js(format!("create DS: {err:?}")))?;
        let layout = device.create_input_layout(&["POSITION", "DISTANCE"].into_iter().enumerate().map(|(index, semantic)| {
            InputElement { semantic, semantic_index: 0, slot: 0, offset: index as u32 * 16,
                format: VertexFormat::Float4, per_instance: false }
        }).collect::<Vec<_>>(), &vs).map_err(|err| js(format!("input layout: {err:?}")))?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport { x:0., y:0., width:4., height:4., near:0., far:1. })).map_err(js)?;
        let desc = Texture2DDesc { width: 4, height: 4, mip_levels: 1,
            format: PixelFormat::Abgr8888, bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let image = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(|err| js(format!("resource: {err:?}")))?;
        ctx.set_render_target(Some(&target)).map_err(|err| js(format!("target binding: {err:?}")))?;
        let visible = [[0,0,0,0], [0,0,0,0], [64,255,128,255], [191,255,128,255]];
        for (geometry, tessellation, clip, cull, expected) in [
            (None, false, -1.0, 0.5, visible),
            (Some(&gs), false, -1.0, 0.5, visible),
            (None, true, -1.0, 0.5, visible),
            (Some(&gs), true, -1.0, 0.5, visible),
            (None, false, -1.0, -1.0, [[0;4];4]),
            (None, false, f32::NAN, 0.5, [[0;4];4]),
        ] {
            ctx.set_geometry_shader(geometry).map_err(js)?;
            ctx.set_hull_shader(tessellation.then_some(&hs)).map_err(js)?;
            ctx.set_domain_shader(tessellation.then_some(&ds)).map_err(js)?;
            if tessellation {
                ctx.set_patch_topology(Some(3)).map_err(js)?;
            } else {
                ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
            }
            let other_cull = if tessellation { [cull;2] } else { [f32::NAN,-1.] };
            let vertices: [[f32; 8]; 3] = [
                [-1., 1., 0.5, 1., clip, 1., cull, 1.],
                [-1., -3., 0.5, 1., -1., 1., other_cull[0], 1.],
                [3., 1., 0.5, 1., 3., 1., other_cull[1], 1.],
            ];
            let source = device.create_buffer(BufferDesc {
                byte_width: size_of_val(&vertices) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
            }, Some(bytemuck::bytes_of(&vertices))).map_err(js)?;
            ctx.set_vertex_buffer(0, Some(&source), 32, 0).map_err(js)?;
            ctx.clear_render_target_view(renderer, &target, [0.;4]).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(|err| js(format!("draw: {err:?}")))?;
            ctx.copy_texture_2d(renderer, &staging, &image).map_err(|err| js(format!("copy: {err:?}")))?;
            let result = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(|err| js(format!("map: {err:?}")))?;
            let actual = &result.bytes().unwrap()[..16];
            if actual != expected.as_flattened() {
                return Err(js(format!("Distances with GS={} tessellation={tessellation} clip={clip} cull={cull}: {actual:?}, expected {expected:?}", geometry.is_some())));
            }
            result.unmap().map_err(js)?;
        }
        let msaa = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let ms_target = device.create_render_target_view(&msaa).map_err(js)?;
        let red = device.create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([1.,0.,0.,1.])).map_err(js)?;
        ctx.set_pixel_shader(Some(&red)).map_err(js)?;
        ctx.set_render_target(Some(&ms_target)).map_err(|err| js(format!("target binding: {err:?}")))?;
        let vertices: [[f32; 8]; 3] = [
            [-1., 1., 0.5, 1., -1.25, 1., 1., 1.],
            [-1., -3., 0.5, 1., -1.25, 1., 1., 1.],
            [3., 1., 0.5, 1., 2.75, 1., 1., 1.],
        ];
        let source = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&vertices) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&vertices))).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&source), 32, 0).map_err(js)?;
        ctx.clear_render_target_view(renderer, &ms_target, [0.;4]).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(|err| js(format!("draw: {err:?}")))?;
        ctx.resolve_texture_2d(renderer, (&image,0,0), (&msaa,0,0)).map_err(|err| js(format!("resolve: {err:?}")))?;
        ctx.copy_texture_2d(renderer, &staging, &image).map_err(|err| js(format!("copy: {err:?}")))?;
        let result = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(|err| js(format!("map: {err:?}")))?;
        let actual = &result.bytes().unwrap()[..16];
        let expected = [0,0,0,0, 0,0,0,0, 128,0,0,128, 255,0,0,255];
        if actual != expected {
            return Err(js(format!("Clip distances at sample frequency: {actual:?}, expected {expected:?}")));
        }
        result.unmap().map_err(js)?;
        Ok(())
    }
}
