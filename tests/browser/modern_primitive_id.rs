#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_primitive_ids(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, TypedFormat, modern::{VertexFormat, Viewport}, programmable::{Assembly, IndexWidth}},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(282)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let bytecode = modern_shader_bytes::vertex_shader();
        let vertex = device.create_vertex_shader(&bytecode).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::primitive_id_pixel_shader())
            .map_err(|error| js(format!("Primitive ID pixel shader: {error:?}")))?;
        let geometry = device.create_geometry_shader(&modern_shader_bytes::primitive_id_geometry_shader())
            .map_err(|error| js(format!("Primitive ID geometry shader: {error:?}")))?;
        let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(2.);
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let position = InputElement { semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4, slot: 0, offset: 0, per_instance: false };
        let color = InputElement { semantic: "COLOR", offset: 16, ..position };
        let layout = device.create_input_layout(&[position, color], &vertex).map_err(js)?;
        let v = |x, y| [x, y, 0.5f32, 1., 0., 0., 0., 0.];
        let data = [v(-1., 1.), v(-1., -1.), v(0., 1.), v(0., 1.), v(0., -1.), v(1., 1.)];
        let buffer = device.create_buffer(BufferDesc { byte_width: size_of_val(&data) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable }, Some(bytemuck::bytes_of(&data))).map_err(js)?;
        let indices = [0u16, 1, 2, u16::MAX, 3, 4, 5];
        let indexed = device.create_buffer(BufferDesc { byte_width: size_of_val(&indices) as u32, bind: BufferBind::INDEX, usage: BufferUsage::Immutable }, Some(bytemuck::bytes_of(&indices))).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        ctx.set_index_buffer(Some(&indexed), IndexWidth::U16, 0).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 4., height: 2., near: 0., far: 1. })).map_err(js)?;
        let desc = Texture2DDesc { width: 4, height: 2, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint), bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;

        for (strip, gs, tessellated) in [(false, false, false), (true, false, false), (false, true, false), (true, true, false), (false, false, true), (false, true, true)] {
            ctx.set_geometry_shader(gs.then_some(&geometry)).map_err(js)?;
            ctx.set_hull_shader(tessellated.then_some(&hull)).map_err(js)?;
            ctx.set_domain_shader(tessellated.then_some(&domain)).map_err(js)?;
            if tessellated {
                ctx.set_patch_topology(Some(3)).map_err(js)?;
            } else {
                ctx.set_topology(Some(if strip { Assembly::TriangleStrip } else { Assembly::Triangles })).map_err(js)?;
            }
            ctx.clear_render_target_view(renderer, &target, [999., 0., 0., 0.]).map_err(js)?;
            ctx.set_render_target(Some(&target)).map_err(js)?;
            let draw = if strip { ctx.draw_indexed(renderer, 7, 0, 0) } else { ctx.draw_instanced(renderer, 6, 2, 0, 7) };
            draw.map_err(|error| js(format!("Primitive IDs strip={strip} GS={gs} tess={tessellated}: {error:?}")))?;
            ctx.set_render_target(None).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let top: Vec<_> = map.bytes().unwrap()[..16].chunks_exact(4).map(|word| u32::from_le_bytes(word.try_into().unwrap())).collect();
            let base = 55 + if gs { 42 } else { 0 };
            if top[0] != base || top[2] != base + 1 {
                return Err(js(format!("Primitive IDs strip={strip} GS={gs} tess={tessellated}: {top:?}")));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}
