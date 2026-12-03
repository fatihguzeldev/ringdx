#[wasm_bindgen]
pub fn tessellation_shader_sources() -> Result<js_sys::Array, JsValue> {
    use ringdx::shaders::dxbc::{DomainShader, HullShader};
    let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(2.);
    let hull = HullShader::parse(&hull).map_err(js)?;
    let domain = DomainShader::parse(&domain).map_err(js)?;
    hull.link_domain(&domain).map_err(js)?;
    Ok([
        JsValue::from_str(hull.source()),
        JsValue::from_str(domain.source()),
    ]
    .into_iter()
    .collect())
}

#[wasm_bindgen]
pub fn tessellation_mesh_sources() -> js_sys::Array {
    let mesh = include_str!("../../src/webgpu/tessellation/mesh.wgsl");
    let storage = include_str!("../../src/webgpu/tessellation/mesh_storage.wgsl");
    let surfaces = include_str!("../../src/webgpu/tessellation/surfaces.wgsl");
    let unit_triangle = include_str!("../../src/graphics/tessellation_unit_triangle.wgsl");
    ["mesh_isoline", "mesh_triangle", "mesh_quad"]
        .into_iter()
        .map(|name| JsValue::from_str(&format!(
            "{mesh}\n{storage}\n{unit_triangle}\n{surfaces}\nfn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {name}(mesh, base); }}"
        )))
        .collect()
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_cold_gpu_indirect_tessellation(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess,
                Device, MapMode, Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, modern::Viewport},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let terminal = 4096;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        #[derive(Debug)]
        enum Factors { Fixed(f32), Varying, Pooled, Maximum }
        for (factor, last_patch, vertex_patch, width, visible) in [
            (Factors::Fixed(1.), terminal, terminal, 8, green),
            (Factors::Fixed(2.), terminal, terminal, 8, green),
            (Factors::Fixed(5.5), terminal, terminal, 8, green),
            (Factors::Fixed(0.), terminal, terminal, 8, blue),
            (Factors::Varying, terminal, terminal, 8, green),
            (Factors::Varying, terminal, terminal - 1, 8, blue),
            // 24×24 tiles exceed the resident mesh pool, including the green sample's tile.
            (Factors::Pooled, 8, 8, 192, green),
            (Factors::Pooled, 16, 16, 192, green),
            (Factors::Maximum, 0, 0, 8, green),
            // Cross tile and bin boundaries, then shrink the GPU packet to an empty patch.
            (Factors::Maximum, 0, 0, 131, green),
            (Factors::Maximum, 4, 4, 131, green),
        ] {
            let desc = Texture2DDesc { width, height: width, ..desc };
            let output = device.create_texture_2d(desc, None).map_err(js)?;
            let staging = device.create_texture_2d(Texture2DDesc {
                bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
            }, None).map_err(js)?;
            let target = device.create_render_target_view(&output).map_err(js)?;
            context.set_render_target(Some(&target)).map_err(js)?;
            context.set_viewport(Some(Viewport {
                x: 0., y: 0., width: width as f32, height: width as f32, near: 0., far: 1.,
            })).map_err(js)?;
            let vertex = device.create_vertex_shader(
                &modern_shader_bytes::terminal_vertex_id_patch_input(vertex_patch)
            ).map_err(js)?;
            context.set_vertex_shader(Some(&vertex)).map_err(js)?;
            let (hs, ds) = match factor {
                Factors::Fixed(value) => modern_shader_bytes::triangle_tessellation_shaders(value),
                Factors::Varying => modern_shader_bytes::varying_triangle_tessellation_shaders(),
                Factors::Pooled => modern_shader_bytes::varying_large_triangle_tessellation_shaders(),
                Factors::Maximum => modern_shader_bytes::varying_maximum_triangle_tessellation_shaders(),
            };
            let hull = device.create_hull_shader(&hs).map_err(js)?;
            let domain = device.create_domain_shader(&ds).map_err(js)?;
            context.set_hull_shader(Some(&hull)).map_err(js)?;
            context.set_domain_shader(Some(&domain)).map_err(js)?;
            let packet = device.create_indirect_buffer(
                BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[u32::MAX, 3u32, 1, 17, 9])),
            ).map_err(js)?;
            let arguments = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
            for (delta, expected) in [(last_patch * 3, visible), (u32::MAX, blue)] {
                let producer = device.create_compute_shader(
                    &modern_shader_bytes::compute_add_structured_word(delta)
                ).map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&arguments)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                context.draw_instanced_indirect(renderer, &packet, 4).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js(format!("opaque GPU tessellation factor {factor:?} arguments were read back")));
                }
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                let mapping = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await.map_err(js)?;
                let sample = (width as usize * 5 / 8) * mapping.row_pitch() as usize + (width as usize * 3 / 8) * 4;
                let actual = &mapping.bytes().unwrap()[sample..sample + 4];
                if actual != expected {
                    return Err(js(format!("opaque GPU tessellation factor {factor:?} on patch {vertex_patch} pixel {actual:?}, expected {expected:?}")));
                }
                mapping.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_resident_tessellation(
        &mut self, scenario: &[u32], repetitions: u32,
        now: &js_sys::Function, maps: &js_sys::Function,
    ) -> Result<js_sys::Array, JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, Device, InputElement,
                Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, modern::{VertexFormat, Viewport}},
        };
        let [width, factor, samples, patches] = *scenario else {
            return Err(js("Dense tessellation needs an extent, factor, sample count and patch count"));
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let height = if width == 3840 { 2160 } else { width };
        let desc = Texture2DDesc {
            width, height, mip_levels: 1, format: PixelFormat::Z32Float,
            bind: TextureBind::DEPTH_STENCIL, usage: TextureUsage::Default,
        };
        let depth = if samples == 1 {
            device.create_texture_2d(desc, None)
        } else {
            device.create_multisampled_texture_2d(desc, samples)
        }.map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let vertex_shader = if patches == 1 {
            modern_shader_bytes::terminal_vertex_id_patch_input(0)
        } else {
            modern_shader_bytes::geometry_vertex_shader()
        };
        let vertex = device.create_vertex_shader(&vertex_shader).map_err(js)?;
        if patches > 1 {
            let mut positions = Vec::new();
            for patch in 0..patches {
                let depth = 0.875 - 0.5 * patch as f32 / patches as f32;
                let triangle = if factor == 1 {
                    // The left-plane intersection can retain identity weights after
                    // rounding while moving the first corner from NDC x=-2 to x=-1.
                    [[-2.0e-20, -0.25e-20, 0.5e-20, 1.0e-20], [-1., 0.5, 0.5, 1.], [0., 0.5e30, 0.5e30, 1.0e30]]
                } else {
                    [[-0.5, -0.5, depth, 1.], [0.5, -0.5, depth, 1.], [-0.5, 0.5, depth, 1.]]
                };
                for point in triangle {
                    positions.extend(point);
                    positions.extend([0.0, 1.0, 0.0, 1.0]);
                }
            }
            let input = device.create_input_layout(&[
                InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                    format: if factor == 1 { VertexFormat::Float4 } else { VertexFormat::Float3 }, per_instance: false },
                InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 16,
                    format: VertexFormat::Float4, per_instance: false },
            ], &vertex).map_err(js)?;
            let bytes = bytemuck::cast_slice(&positions);
            let buffer = device.create_buffer(BufferDesc {
                byte_width: bytes.len() as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
            }, Some(bytes)).map_err(js)?;
            context.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
            context.set_input_layout(Some(&input)).map_err(js)?;
        }
        let (hull, domain) = match factor {
            1 => modern_shader_bytes::pooled_unit_triangle_tessellation_shaders(),
            64 => modern_shader_bytes::varying_maximum_triangle_tessellation_shaders(),
            _ => modern_shader_bytes::varying_large_triangle_tessellation_shaders(),
        };
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_render_targets(None, Some(&depth)).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: width as f32, height: height as f32, near: 0., far: 1. })).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;

        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3 * patches)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED).map(|count| count.as_f64().unwrap());
        let js_now = || now.call0(&JsValue::UNDEFINED).map(|value| value.as_f64().unwrap());
        let before_maps = map_count()?;
        let before_reads = renderer.statistics().readbacks;
        let timings = js_sys::Array::new();
        let query = device.create_occlusion_query().map_err(js)?;
        for index in 0..=repetitions {
            context.clear_depth_stencil_view(renderer, &depth, Some(1.0), None).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let start = js_now()?;
            if index == repetitions {
                context.begin_occlusion_query(&query).map_err(js)?;
            }
            context.draw_instanced_indirect(renderer, &packet, 0).map_err(js)?;
            if index == repetitions {
                context.end_occlusion_query(renderer, &query).map_err(js)?;
            }
            renderer.wait().await.map_err(js)?;
            if index != 0 {
                timings.push(&JsValue::from_f64(js_now()? - start));
            }
        }
        if renderer.statistics().readbacks != before_reads || map_count()? != before_maps {
            return Err(js("Dense opaque tessellation mapped its arguments or query results"));
        }
        let passed = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?
            .ok_or_else(|| js("Dense tessellation returned no occlusion data"))?;
        if passed == 0 { return Err(js("Dense tessellation covered no samples")); }
        if width == 3840 && patches > 4 {
            // Each even patch passes depth and covers half of the central half-width,
            // half-height rectangle. The integer 4K edges cover half its sample positions.
            let expected = u64::from(width) * u64::from(height) * u64::from(samples) / 8 * u64::from(patches.div_ceil(2));
            if passed != expected {
                return Err(js(format!("Opaque {patches}-patch tessellation covered {passed} samples, expected {expected}")));
            }
        }
        context.clear_depth_stencil_view(renderer, &depth, Some(1.0), None).map_err(js)?;
        let before_maps = map_count()?;
        let before_reads = renderer.statistics().readbacks;
        context.begin_occlusion_query(&query).map_err(js)?;
        context.draw(renderer, 3 * patches, 0).map_err(js)?;
        context.end_occlusion_query(renderer, &query).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != before_reads || map_count()? != before_maps {
            return Err(js("Dense direct tessellation mapped intermediates or query results"));
        }
        let expected = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
        if expected != Some(passed) {
            return Err(js(format!("Opaque {patches}-patch tessellation covered {passed} samples, direct draw {expected:?}")));
        }
        Ok(js_sys::Array::of2(&timings, &JsValue::from_f64(passed as f64)))
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_tessellation_depth_only(&mut self, maps: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, Device,
                Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, modern::Viewport},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let depth = device.create_multisampled_texture_2d(Texture2DDesc {
            width: 8, height: 8, mip_levels: 1, format: PixelFormat::Z32Float,
            bind: TextureBind::DEPTH_STENCIL, usage: TextureUsage::Default,
        }, 8).map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)).map_err(js)?;
        let (hull, domain) = modern_shader_bytes::varying_triangle_tessellation_shaders();
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_render_targets(None, Some(&depth)).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.clear_depth_stencil_view(renderer, &depth, Some(1.0), None).map_err(js)?;

        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 17, 9])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED).map(|count| count.as_f64().unwrap());
        let before_maps = map_count()?;
        let before_reads = renderer.statistics().readbacks;
        let queries = [device.create_occlusion_query().map_err(js)?, device.create_occlusion_query().map_err(js)?];
        for query in &queries {
            context.begin_occlusion_query(query).map_err(js)?;
            context.draw_instanced_indirect(renderer, &packet, 0).map_err(js)?;
            context.end_occlusion_query(renderer, query).map_err(js)?;
        }
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != before_reads || map_count()? != before_maps {
            return Err(js("Depth-only opaque tessellation mapped its arguments or query results"));
        }
        let first = observe_query(renderer, || context.get_occlusion_query_data(&queries[0])).await?;
        let second = observe_query(renderer, || context.get_occlusion_query_data(&queries[1])).await?;
        if first.is_none_or(|samples| samples == 0) || second != Some(0) {
            return Err(js(format!("8× depth-only tessellation counted {first:?}, then {second:?}")));
        }
        Ok(())
    }

    pub async fn verify_opaque_indexed_tessellation(&mut self, maps: &js_sys::Function, extent: u32) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                InputElement, MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::IndexWidth,
            },
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: extent, height: extent, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let (hull, domain) = if extent == 8 {
            modern_shader_bytes::triangle_tessellation_shaders(2.)
        } else {
            modern_shader_bytes::varying_maximum_triangle_tessellation_shaders()
        };
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let input = device.create_input_layout_with_step_rates(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 1, offset: 0,
                format: VertexFormat::Float4, per_instance: true },
        ], &[0, 2], &vertex).map_err(js)?;
        let immutable = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Immutable,
        }, Some(bytes)).map_err(js);
        let positions = [[-1., 1., 0.5f32], [1., 1., 0.5], [-1., -1., 0.5]];
        let mut colors = [[1., 0., 0., 1.0f32]; 10];
        colors[9] = [0., 1., 0., 1.];
        let positions = immutable(bytemuck::bytes_of(&positions), BufferBind::VERTEX)?;
        let colors = immutable(bytemuck::bytes_of(&colors), BufferBind::VERTEX)?;
        context.set_vertex_buffer(0, Some(&positions), 12, 0).map_err(js)?;
        context.set_vertex_buffer(1, Some(&colors), 16, 0).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: extent as f32, height: extent as f32, near: 0., far: 1. })).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED).map(|count| count.as_f64().unwrap());
        // The large case exceeds projected patch capacity even after strip cuts.
        let complete_patches = if extent == 8 { 1u32 } else { 32 };
        let all_indices = 1 + 4 * complete_patches;
        let all_vertices = 1 + u64::from(3 * complete_patches);
        let mut u32_indices = vec![99u32, 99, 5];
        for _ in 0..complete_patches {
            u32_indices.extend([u32::MAX, 2, 3, 4]);
        }
        u32_indices.push(99);
        let u16_indices: Vec<_> = u32_indices.iter().map(|&index| index as u16).collect();
        for (format, offset, indices) in [
            (IndexWidth::U16, 2, bytemuck::cast_slice(&u16_indices)),
            (IndexWidth::U32, 4, bytemuck::cast_slice(&u32_indices)),
        ] {
            let index = immutable(indices, BufferBind::INDEX)?;
            context.set_index_buffer(Some(&index), format, offset).map_err(js)?;
            let packet = device.create_indirect_buffer(
                BufferDesc { byte_width: 24, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[u32::MAX, 0, 1, 1, (-2i32) as u32, 9])),
            ).map_err(js)?;
            let arguments = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
            for (delta, vertices, patches, expected) in [
                (all_indices, all_vertices, u64::from(complete_patches), [0, 255, 0, 255]),
                (4u32.wrapping_sub(all_indices), 3, 0, [0, 0, 255, 255]),
            ] {
                let producer = device.create_compute_shader(
                    &modern_shader_bytes::compute_add_structured_word(delta)
                ).map_err(js)?;
                context.set_compute_shader(Some(&producer)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&arguments)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                let query = device.create_pipeline_statistics_query().map_err(js)?;
                let reads = renderer.statistics().readbacks;
                let before_maps = map_count()?;
                context.begin_pipeline_statistics(&query).map_err(js)?;
                context.draw_indexed_instanced_indirect(renderer, &packet, 4).map_err(js)?;
                context.end_pipeline_statistics(renderer, &query).map_err(js)?;
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                renderer.wait().await.map_err(js)?;
                if renderer.statistics().readbacks != reads || map_count()? != before_maps {
                    return Err(js("Opaque indexed tessellation issued a GPU-to-CPU transfer"));
                }
                let mapped = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                let sample = mapped.row_pitch() as usize + 4;
                let pixel = &mapped.bytes().unwrap()[sample..sample + 4];
                if pixel != expected {
                    return Err(js(format!("Indexed tessellation offset {offset} produced {pixel:?}, expected {expected:?}")));
                }
                mapped.unmap().map_err(js)?;
                let statistics = observe_query(renderer, || context.get_pipeline_statistics(&query))
                    .await?.ok_or_else(|| js("Missing indexed tessellation statistics"))?;
                if statistics.ia_vertices != vertices
                    || statistics.ia_primitives != patches
                    || statistics.vs_invocations != patches * 3
                    || statistics.hs_invocations != patches
                    || (statistics.ds_invocations > 0) != (patches != 0)
                    || (statistics.ps_invocations > 0) != (patches != 0)
                {
                    return Err(js(format!("Indexed tessellation statistics at offset {offset}: {statistics:?}")));
                }
                context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
                context.begin_pipeline_statistics(&query).map_err(js)?;
                let direct_indices = if patches == 0 { 4 } else { all_indices };
                context.draw_indexed_instanced(renderer, direct_indices, 1, 1, -2, 9).map_err(js)?;
                context.end_pipeline_statistics(renderer, &query).map_err(js)?;
                let direct = observe_query(renderer, || context.get_pipeline_statistics(&query)).await?;
                if direct != Some(statistics) {
                    return Err(js(format!("Direct indexed tessellation statistics at offset {offset}: {direct:?}, expected {statistics:?}")));
                }
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                let mapped = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                let sample = mapped.row_pitch() as usize + 4;
                let pixel = &mapped.bytes().unwrap()[sample..sample + 4];
                if pixel != expected {
                    return Err(js(format!("Direct indexed tessellation offset {offset} produced {pixel:?}, expected {expected:?}")));
                }
                mapped.unmap().map_err(js)?;
            }
        }
        Ok(())
    }

    pub async fn verify_opaque_geometry_patches(&mut self, map_requests: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::IndexWidth},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(282)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let input = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0, format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12, format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 8., height: 8., near: 0., far: 1.})).map_err(js)?;
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let image = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        let pixels = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        let feedback_desc = BufferDesc { byte_width: 12, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default };
        let output = device.create_buffer(feedback_desc, None).map_err(js)?;
        let staging = device.create_buffer(BufferDesc { bind: BufferBind(0),
            usage: BufferUsage::Staging(CpuAccess::Read), ..feedback_desc }, None).map_err(js)?;
        let immutable = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32, bind, usage: BufferUsage::Immutable,
        }, Some(bytes)).map_err(js);
        let maps = || map_requests.call0(&JsValue::UNDEFINED).map(|value| value.as_f64());
        for (points, indexed, raster) in [(5u8, false, true), (32, true, true), (32, true, false)] {
            let bytecode = modern_shader_bytes::geometry_shader_for_patch(u32::from(points));
            let geometry = device.create_geometry_shader_with_stream_output(&bytecode, &[
                StreamOutputElement { semantic: Some("COLOR"), semantic_index: 0, first_component: 0, components: 1, output_slot: 0 },
            ], &[4], raster).map_err(js)?;
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            context.set_patch_topology(Some(points)).map_err(js)?;
            context.set_render_target(raster.then_some(&target)).map_err(js)?;
            let mut controls = [[10f32, 10., 0.5, 1., 0., 0., 1.]; 32];
            controls[0] = [-1., 1., 0.5, 1., 0., 0., 1.];
            controls[1] = [0., 1., 0.5, 1., 0., 0., 1.];
            controls[usize::from(points)-1] = [-1., -1., 0.5, 1., 0., 0., 1.];
            let vertices = immutable(bytemuck::bytes_of(&controls), BufferBind::VERTEX)?;
            context.set_vertex_buffer(0, Some(&vertices), 28, 0).map_err(js)?;
            let indices: Vec<_> = [99u16, u16::MAX].into_iter().chain(0..u16::from(points)).collect();
            let indices = immutable(bytemuck::cast_slice(&indices), BufferBind::INDEX)?;
            context.set_index_buffer(indexed.then_some(&indices), IndexWidth::U16, 0).map_err(js)?;
            let words = [0u32, 1, u32::from(indexed), 0, 0];
            let arguments = device.create_indirect_buffer(BufferDesc {
                byte_width: if indexed { 20 } else { 16 }, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::cast_slice(&words[..4 + usize::from(indexed)]))).map_err(js)?;
            let count = device.create_buffer_unordered_access_view(&arguments, 0..1).map_err(js)?;
            let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(u32::from(points) + u32::from(indexed))).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &output, offset: 0 })]).map_err(js)?;
            let stream = device.create_stream_output_statistics(None).map_err(js)?;
            let pipeline = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_stream_output_statistics(&stream).map_err(js)?;
            context.begin_pipeline_statistics(&pipeline).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            let before = maps()?;
            if indexed {
                context.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, 0).await
            } else {
                context.draw_instanced_indirect_with_readback(renderer, &arguments, 0).await
            }.map_err(|error| js(format!("Untessellated opaque geometry patch {points}: {error:?}")))?;
            context.end_stream_output_statistics(renderer, &stream).map_err(js)?;
            context.end_pipeline_statistics(renderer, &pipeline).map_err(js)?;
            context.set_stream_output_targets(&[]).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != reads || maps()? != before {
                return Err(js(format!("Geometry patch {points} mapped opaque GPU state")));
            }
            let stream = observe_query(renderer, || context.get_stream_output_statistics_data(&stream)).await?;
            let pipeline = observe_query(renderer, || context.get_pipeline_statistics(&pipeline)).await?;
            if stream.is_none_or(|s| s.primitives_written != 1 || s.primitives_storage_needed != 1)
                || pipeline.is_none_or(|p| p.ia_vertices != u64::from(points) || p.ia_primitives != 1
                    || p.vs_invocations != u64::from(points) || p.gs_invocations != 1 || p.gs_primitives != 1
                    || p.hs_invocations != 0 || p.ds_invocations != 0 || (p.ps_invocations != 0) != raster)
            {
                return Err(js(format!("Geometry patch {points} counters: {stream:?} {pipeline:?}")));
            }
            context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&[1f32; 3]) {
                return Err(js(format!("Geometry patch {points} output: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            context.copy_texture_2d(renderer, &pixels, &image).map_err(js)?;
            let map = context.map_texture_2d(renderer, &pixels, 0, 0, MapMode::Read).await.map_err(js)?;
            let sample = map.row_pitch() as usize + 4;
            let actual = &map.bytes().unwrap()[sample..sample+4];
            let expected = if raster { [255, 0, 0, 0] } else { [0, 0, 255, 255] };
            if actual != expected {
                return Err(js(format!("Geometry patch {points} raster={raster}: {actual:?}, expected {expected:?}")));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_modern_tessellation(
        &mut self,
        count_allocations: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                InputElement, MapMode, OutputUav, OutputUavSlot, StreamOutputElement,
                StreamOutputTarget, Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };

        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &CountedOcclusionProbe(renderer));
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 8,
            height: 8,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let readback = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read),
            ..desc
        }, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let (hull, _) = modern_shader_bytes::triangle_tessellation_shaders(2.);
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain_bytecode = modern_shader_bytes::triangle_tessellation_patch_id_shader(2.);
        let domain = device.create_domain_shader(&domain_bytecode).map_err(js)?;
        let (culled, _) = modern_shader_bytes::triangle_tessellation_shaders(0.);
        let culled = device.create_hull_shader(&culled).map_err(js)?;
        let element = |semantic, offset, format| InputElement {
            semantic, semantic_index: 0, format, slot: 0, offset, per_instance: false,
        };
        let input = device.create_input_layout(&[
            element("POSITION", 0, VertexFormat::Float3),
            element("COLOR", 12, VertexFormat::Float4),
        ], &vertex).map_err(js)?;
        let positions: [[f32; 7]; 7] = [
            [0.,   0., 0.5, 1., 1., 1., 1.],
            [-1.,  1., 0.5, 1., 0., 0., 1.],
            [0.,   1., 0.5, 1., 0., 0., 1.],
            [-1., -1., 0.5, 1., 0., 0., 1.],
            [0.,   1., 0.5, 0., 1., 0., 1.],
            [1.,   1., 0.5, 0., 1., 0., 1.],
            [1.,  -1., 0.5, 0., 1., 0., 1.],
        ];
        let index_words = [0xffffu16, 0, 1, 2, 3, 4, 5];
        let immutable = |bytes: &[u8], bind| device.create_buffer(BufferDesc {
            byte_width: bytes.len() as u32,
            bind,
            usage: BufferUsage::Immutable,
        }, Some(bytes)).map_err(js);
        let buffer = immutable(bytemuck::bytes_of(&positions), BufferBind::VERTEX)?;
        let indices = immutable(bytemuck::bytes_of(&index_words), BufferBind::INDEX)?;
        let viewport = Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. };
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&buffer), 28, 0).map_err(js)?;
        context.set_index_buffer(Some(&indices), IndexWidth::U16, 0).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(viewport)).map_err(js)?;
        let (patch_hull, patch_domain) = modern_shader_bytes::patch_only_tessellation_with_subsets(1);
        let patch_hull = device.create_hull_shader(&patch_hull).map_err(js)?;
        let patch_domain = device.create_domain_shader(&patch_domain).map_err(js)?;
        context.set_hull_shader(Some(&patch_hull)).map_err(js)?;
        context.set_domain_shader(Some(&patch_domain)).map_err(js)?;
        context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
        context.draw(renderer, 3, 1).map_err(js)?;
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let patch_map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        let offset = |x, y| (y * patch_map.row_pitch() + x * 4u32) as usize;
        let pixels = patch_map.bytes().unwrap();
        let sample = |x, y| &pixels[offset(x, y)..offset(x, y) + 4];
        if sample(1, 1) != [0, 255, 0, 255] || sample(7, 7) != [0, 0, 255, 255] {
            return Err(js(format!("Patch-only domain colors: {:?} {:?}", sample(1, 1), sample(7, 7))));
        }
        patch_map.unmap().map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        let blue = [0., 0., 1., 1.];
        let reads = renderer.statistics().readbacks;
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        context.draw_indexed_instanced(renderer, 6, 2, 1, 1, 4).map_err(js)?;
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("tessellation read intermediate shader data back"));
        }
        let check_pixels = |mapping: &ringdx::direct3d11::TextureMapping, visible| {
            for (x, y, color) in [
                (1, 1, [255, 0, 0, 0]),
                (6, 1, [0, 255, 0, 255]),
                (4, 7, [0, 0, 255, 255]),
            ] {
                let expected = if visible { color } else { [0, 0, 255, 255] };
                let offset = y * mapping.row_pitch() as usize + x * 4;
                let actual = &mapping.bytes().unwrap()[offset..offset + 4];
                if actual != expected {
                    return Err(js(format!("tessellation output at {x},{y}: {actual:?}, expected {expected:?}")));
                }
            }
            Ok(())
        };
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await.map_err(js)?;
        check_pixels(&map, true)?;
        map.unmap().map_err(js)?;

        let allocations = count_allocations.call0(&JsValue::UNDEFINED)?;
        let geometry = device
            .create_geometry_shader(&modern_shader_bytes::tessellated_triangle_geometry_shader())
            .map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        context.draw_indexed_instanced(renderer, 6, 2, 1, 1, 4).map_err(js)?;
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await.map_err(js)?;
        let repeated = count_allocations.call0(&JsValue::UNDEFINED)?;
        if repeated != allocations {
            return Err(js(format!("tessellation allocated fresh work buffers for an unchanged scratch layout ({allocations:?} to {repeated:?})")));
        }
        check_pixels(&map, true)?;
        map.unmap().map_err(js)?;
        context.set_geometry_shader(None).map_err(js)?;

        let multisample = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let multisample_target = device.create_render_target_view(&multisample).map_err(js)?;
        context.set_render_target(Some(&multisample_target)).map_err(js)?;
        let direct_samples = device.create_occlusion_query().map_err(js)?;
        context.set_hull_shader(None).map_err(js)?;
        context.set_domain_shader(None).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.begin_occlusion_query(&direct_samples).map_err(js)?;
        context.draw_indexed_instanced(renderer, 6, 2, 1, 1, 4).map_err(js)?;
        context.end_occlusion_query(renderer, &direct_samples).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        for geometry_stage in [None, Some(&geometry)] {
            context.set_geometry_shader(geometry_stage).map_err(js)?;
            context.clear_render_target_view(renderer, &multisample_target, blue).map_err(js)?;
            let samples = device.create_occlusion_query().map_err(js)?;
            context.begin_occlusion_query(&samples).map_err(js)?;
            context.draw_indexed_instanced(renderer, 6, 2, 1, 1, 4).map_err(js)?;
            context.end_occlusion_query(renderer, &samples).map_err(js)?;
            context.resolve_texture_2d(renderer, (&output, 0, 0), (&multisample, 0, 0)).map_err(js)?;
            context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await.map_err(js)?;
            check_pixels(&map, true)?;
            map.unmap().map_err(js)?;
            let reference = observe_query(renderer, || context.get_occlusion_query_data(&direct_samples)).await?;
            let captured = observe_query(renderer, || context.get_occlusion_query_data(&samples)).await?;
            if reference.is_none_or(|count| count == 0) || reference != captured {
                return Err(js(format!("software tessellation sample count {captured:?}, expected {reference:?}")));
            }
        }
        context.set_geometry_shader(None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;

        let feedback_shader = |bytecode: &[u8]| device.create_geometry_shader_with_stream_output(
            bytecode,
            &[StreamOutputElement {
                semantic: Some("COLOR"), semantic_index: 0, first_component: 3,
                components: 1, output_slot: 0,
            }],
            &[4],
            false,
        ).map_err(js);
        let marker = 0x8123_4567u32;
        let feedback_desc = BufferDesc {
            byte_width: 80 * 4,
            usage: BufferUsage::Default,
            bind: BufferBind::STREAM_OUTPUT,
        };
        let feedback = device.create_buffer(feedback_desc, Some(bytemuck::bytes_of(&[marker; 80])))
            .map_err(js)?;
        let feedback_read = device.create_buffer(BufferDesc {
            bind: BufferBind(0),
            usage: BufferUsage::Staging(CpuAccess::Read),
            ..feedback_desc
        }, None).map_err(js)?;
        let predicate = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&predicate).map_err(js)?;
        context.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
        context.set_render_target(None).map_err(js)?;
        for bytecode in [modern_shader_bytes::tessellated_triangle_geometry_shader(), domain_bytecode] {
            context.update_buffer_with_renderer(renderer, &feedback, bytemuck::bytes_of(&[marker; 80])).map_err(js)?;
            let shader = feedback_shader(&bytecode)?;
            context.set_geometry_shader(Some(&shader)).map_err(js)?;
            context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })])
                .map_err(js)?;
            for draw_enabled in [false, true] {
                context.set_predication((!draw_enabled).then_some(&predicate), false).map_err(js)?;
                context.draw_indexed_instanced(renderer, 6, 2, 1, 1, 4).map_err(js)?;
                context.set_predication(None, false).map_err(js)?;
                context.copy_buffer_with_renderer(renderer, &feedback_read, &feedback).map_err(js)?;
                let map = context.map_buffer_with_renderer(renderer, &feedback_read, MapMode::Read)
                    .await.map_err(js)?;
                let expected = std::array::from_fn::<_, 80, _>(|vertex| {
                    if !draw_enabled || vertex >= 72 {
                        marker
                    } else {
                        f32::from(((vertex / 18) % 2) as u8).to_bits()
                    }
                });
                if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                    return Err(js(format!("tessellated geometry feedback (enabled {draw_enabled}) bytes: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            context.set_stream_output_targets(&[]).map_err(js)?;
        }
        context.set_geometry_shader(None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;

        let words = [99u32, 6, 2, 1, 1, 4];
        let arguments = device.create_indirect_buffer(
            BufferDesc {
                byte_width: size_of_val(&words) as u32,
                usage: BufferUsage::Immutable,
                bind: BufferBind(0),
            },
            None,
            Some(bytemuck::bytes_of(&words)),
        ).map_err(js)?;
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        context.draw_indexed_instanced_indirect(renderer, &arguments, 4).map_err(js)?;
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await.map_err(js)?;
        check_pixels(&map, true)?;
        map.unmap().map_err(js)?;


        let indirect_args = |words: &[u32]| {
            device.create_indirect_buffer(
                BufferDesc {
                    byte_width: size_of_val(words) as u32,
                    usage: BufferUsage::Default,
                    bind: BufferBind::UNORDERED_ACCESS,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::cast_slice(words)),
            ).map_err(js)
        };
        let nonindexed_args = indirect_args(&[0xdeadbeef, 0, 2, 1, 4])?;
        let nonindexed_count = device.create_buffer_unordered_access_view(&nonindexed_args, 1..2).map_err(js)?;
        let full_patch_count = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(6)).map_err(js)?;
        context.set_compute_shader(Some(&full_patch_count)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&nonindexed_count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect_with_readback(renderer, &nonindexed_args, 4).await.map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Nonindexed tessellation mapped its GPU-written indirect arguments"));
        }
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        check_pixels(&map, true)?;
        map.unmap().map_err(js)?;

        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect(renderer, &nonindexed_args, 4).map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Tessellation reread an unchanged indirect packet"));
        }
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        check_pixels(&map, true)?;
        map.unmap().map_err(js)?;

        let proven_args = device.create_indirect_buffer(
            BufferDesc { byte_width: 32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Raw),
            Some(bytemuck::bytes_of(&[0xdeadbeefu32, 0, 0, 0, 0, 2, 1, 4])),
        ).map_err(|err| js(format!("Raw tessellation indirect buffer: {err:?}")))?;
        let count_view = device.create_buffer_unordered_access_view(&proven_args, 4..5)
            .map_err(|err| js(format!("Raw tessellation count view: {err:?}")))?;
        for (count, right, copied) in [
            (6u32, [0, 255, 0, 255], false),
            (3, [0, 0, 255, 255], false),
            (6, [0, 255, 0, 255], true),
        ] {
            if copied {
                let count_source = device.create_buffer(
                    BufferDesc { byte_width: 4, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable },
                    Some(&count.to_le_bytes()),
                ).map_err(js)?;
                context.copy_buffer_region_with_renderer(renderer, &proven_args, 16, &count_source, 0..4)
                    .map_err(|err| js(format!("Tessellation indirect count copy: {err:?}")))?;
            } else {
                let cs = device.create_compute_shader(&modern_shader_bytes::compute_store_raw_word(count))
                    .map_err(|err| js(format!("Raw tessellation count shader: {err:?}")))?;
                context.set_compute_shader(Some(&cs)).map_err(js)?;
                context.set_compute_unordered_access_view(0, Some(&count_view)).map_err(js)?;
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
            }
            context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &proven_args, 16)
                .map_err(|err| js(format!("Tessellation indirect count {count} (copied={copied}): {err:?}")))?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Tessellation mapped a provable GPU-written indirect packet"));
            }
            context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
            for (x, expected) in [(1usize, [255, 0, 0, 0]), (6, right)] {
                let start = map.row_pitch() as usize + x * 4;
                if map.bytes().unwrap()[start..start + 4] != expected {
                    return Err(js(format!("Tessellation reused the wrong indirect revision for count {count} at x={x}")));
                }
            }
            map.unmap().map_err(js)?;
        }

        let indexed_args = indirect_args(&[0xdeadbeef, 0, 2, 1, 1, 4])?;
        let indexed_count = device.create_buffer_unordered_access_view(&indexed_args, 1..2).map_err(js)?;
        let first_patch_count = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(3)).map_err(js)?;
        let first_output = device.create_texture_2d(desc, None).map_err(js)?;
        let first_target = device.create_render_target_view(&first_output).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_vertex_buffer(0, Some(&buffer), 28, 0).map_err(js)?;
        deferred.set_index_buffer(Some(&indices), IndexWidth::U16, 0).map_err(js)?;
        deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
        deferred.set_hull_shader(Some(&hull)).map_err(js)?;
        deferred.set_domain_shader(Some(&domain)).map_err(js)?;
        deferred.set_pixel_shader(Some(&pixel)).map_err(js)?;
        deferred.set_input_layout(Some(&input)).map_err(js)?;
        deferred.set_patch_topology(Some(3)).map_err(js)?;
        deferred.set_viewport(Some(viewport)).map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        for (view, producer, geometry) in [
            (&first_target, &first_patch_count, None),
            (&target, &full_patch_count, Some(&geometry)),
        ] {
            deferred.set_geometry_shader(geometry).map_err(js)?;
            deferred.set_compute_shader(Some(producer)).map_err(js)?;
            deferred.set_compute_unordered_access_view(0, Some(&indexed_count)).map_err(js)?;
            deferred.dispatch([1, 1, 1]).map_err(js)?;
            deferred.set_compute_unordered_access_view(0, None).map_err(js)?;
            deferred.set_render_target(Some(view)).map_err(js)?;
            deferred.clear_render_target_view(view, blue).map_err(js)?;
            deferred.draw_indexed_instanced_indirect(&indexed_args, 4).map_err(js)?;
        }
        let commands = deferred.finish_command_list().map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.execute_command_list_with_readback(renderer, &commands, true).await.map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Deferred tessellation mapped its GPU-written indirect arguments"));
        }
        for (image, green) in [(&first_output, false), (&output, true)] {
            context.copy_texture_2d(renderer, &readback, image).map_err(js)?;
            let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
            let right = map.row_pitch() as usize + 6 * 4;
            let expected = if green { [0, 255, 0, 255] } else { [0, 0, 255, 255] };
            if map.bytes().unwrap()[right..right + 4] != expected {
                return Err(js(format!("Deferred tessellation consumed the wrong count: {:?}, expected {expected:?}", &map.bytes().unwrap()[right..right + 4])));
            }
            map.unmap().map_err(js)?;
        }

        let wide = device.create_domain_shader(&modern_shader_bytes::wide_tessellation_domain())
            .map_err(|error| js(format!("wide domain shader: {error:?}")))?;
        context.set_domain_shader(Some(&wide)).map_err(js)?;
        let uav_data = device.create_storage_buffer(
            BufferDesc {byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default},
            BufferLayout::Raw, None,
        ).map_err(js)?;
        let uav = device.create_buffer_unordered_access_view(&uav_data, 0..1).map_err(js)?;
        let uav_readback = device.create_buffer(
            BufferDesc {byte_width: 4, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read)},
            None,
        ).map_err(js)?;
        context.set_output_merger(
            Some((&[Some(&target)], None)),
            Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&uav)), initial_count: u32::MAX}])),
        ).map_err(js)?;
        for (varyings, red, green) in [
            (1, [255, 0, 0, 255], [0, 255, 0, 255]),
            (31, [255, 60, 30, 255], [120, 255, 30, 255]),
        ] {
            let (_, bytes) = modern_shader_bytes::varying_shader_pair(varyings, varyings == 31);
            let shader = device.create_pixel_shader(&bytes).map_err(js)?;
            context.set_pixel_shader(Some(&shader)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
            context.draw_indexed(renderer, 6, 1, 1)
                .map_err(|error| js(format!("32-register tessellation with {varyings} pixel varyings: {error:?}")))?;
            context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await.map_err(js)?;
            for (x, expected) in [(1, red), (6, green)] {
                let start = map.row_pitch() as usize + x * 4;
                let actual = &map.bytes().unwrap()[start..start + 4];
                if actual != expected {
                    return Err(js(format!("32-register tessellation at {x}, varying count {varyings}: {actual:?}, expected {expected:?}")));
                }
            }
            map.unmap().map_err(js)?;
        }
        context.copy_buffer_with_renderer(renderer, &uav_readback, &uav_data).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &uav_readback, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != 0x21u32.to_le_bytes() {
            return Err(js(format!("Tessellated pixel UAV atomic differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let auxiliary = device.create_texture_2d(desc, None).map_err(js)?;
        let auxiliary_target = device.create_render_target_view(&auxiliary).map_err(js)?;
        let shaped = device.create_domain_shader(&modern_shader_bytes::tessellation_interpolation_domain())
            .map_err(|error| js(format!("perspective domain: {error:?}")))?;
        context.set_domain_shader(Some(&shaped)).map_err(js)?;
        context.set_render_target_slots(&[Some(&target), Some(&auxiliary_target)], None).map_err(js)?;
        let samples = [(2usize, 2usize), (1, 4)];
        let mut native = None;
        for varyings in [2, 31] {
            let bytes = modern_shader_bytes::interpolation_mrt_pixel_shader(varyings);
            let shader = device.create_pixel_shader(&bytes)
                .map_err(|error| js(format!("mixed-interpolation PS {varyings}: {error:?}")))?;
            context.set_pixel_shader(Some(&shader)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
            context.clear_render_target_view(renderer, &auxiliary_target, blue).map_err(js)?;
            context.draw_indexed(renderer, 3, 1, 1)
                .map_err(|error| js(format!("MRT tessellation with {varyings} varyings: {error:?}")))?;
            context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                .await.map_err(js)?;
            let values: [[u8; 4]; 2] = samples.map(|(x, y)| {
                let start = y * map.row_pitch() as usize + x * 4;
                map.bytes().unwrap()[start..start + 4].try_into().unwrap()
            });
            map.unmap().map_err(js)?;
            if let Some(native) = native {
                for (output, expected) in values.into_iter().zip(native) {
                    if output.into_iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 1) {
                        return Err(js(format!("wide perspective and affine varyings differ: {values:?}, expected {native:?}")));
                    }
                }
                context.copy_texture_2d(renderer, &readback, &auxiliary).map_err(js)?;
                let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                    .await.map_err(js)?;
                let start = 2 * map.row_pitch() as usize + 2 * 4;
                let value = &map.bytes().unwrap()[start..start + 4];
                if value != [116, 58, 29, 255] {
                    return Err(js(format!("wide MRT second target has {value:?}")));
                }
                map.unmap().map_err(js)?;
            } else {
                if !values.iter().any(|value| value[0].abs_diff(value[1]) > 3) {
                    return Err(js(format!("test did not distinguish perspective and affine varyings: {values:?}")));
                }
                native = Some(values);
            }
        }
        context.set_render_target(Some(&target)).map_err(js)?;

        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;

        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_render_target(Some(&target)).map_err(js)?;
        deferred.set_vertex_buffer(0, Some(&buffer), 28, 0).map_err(js)?;
        deferred.set_vertex_shader(Some(&vertex)).map_err(js)?;
        deferred.set_hull_shader(Some(&culled)).map_err(js)?;
        deferred.set_domain_shader(Some(&domain)).map_err(js)?;
        deferred.set_pixel_shader(Some(&pixel)).map_err(js)?;
        deferred.set_input_layout(Some(&input)).map_err(js)?;
        deferred.set_patch_topology(Some(3)).map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        deferred.set_viewport(Some(viewport)).map_err(js)?;
        deferred.clear_render_target_view(&target, blue).map_err(js)?;
        deferred.draw(6, 1).map_err(js)?;
        deferred.set_hull_shader(Some(&hull)).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        context.execute_command_list(renderer, &commands).map_err(js)?;
        if !context.hull_shader().is_some_and(|bound| bound.same_object(&hull)) {
            return Err(js("deferred tessellation state changed the immediate binding"));
        }
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await.map_err(js)?;
        check_pixels(&map, false)?;
        map.unmap().map_err(js)?;
        let stream_geometry = device.create_geometry_shader_with_stream_output(
            &modern_shader_bytes::geometry_point_to_quad_shader(4),
            &[
                StreamOutputElement {
                    semantic: Some("SV_Position"), semantic_index: 0, first_component: 0,
                    components: 3, output_slot: 0,
                },
                StreamOutputElement {
                    semantic: Some("COLOR"), semantic_index: 0, first_component: 0,
                    components: 4, output_slot: 0,
                },
            ],
            &[28],
            false,
        ).map_err(js)?;
        let mut stream_initial = [[0f32; 7]; 9];
        stream_initial[6..].copy_from_slice(&positions[4..]);
        let stream = device.create_buffer(
            BufferDesc {
                byte_width: size_of_val(&stream_initial) as u32,
                usage: BufferUsage::Default,
                bind: BufferBind::STREAM_OUTPUT | BufferBind::VERTEX,
            },
            Some(bytemuck::bytes_of(&stream_initial)),
        ).map_err(js)?;
        context.set_hull_shader(None).map_err(js)?;
        context.set_domain_shader(None).map_err(js)?;
        context.set_geometry_shader(Some(&stream_geometry)).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &stream, offset: 0 })])
            .map_err(js)?;
        context.draw(renderer, 1, 0).map_err(js)?;
        context.set_stream_output_targets(&[]).map_err(js)?;
        context.set_geometry_shader(None).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&stream), 28, 0).map_err(js)?;
        context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
        context.draw_auto(renderer).map_err(js)?;
        context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
        let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
            .await.map_err(js)?;
        let pixel = |x: usize, y: usize| {
            let offset = y * map.row_pitch() as usize + x * 4;
            &map.bytes().unwrap()[offset..offset + 4]
        };
        if pixel(4, 4)[..3] != [128, 128, 255] || pixel(6, 1) != [0, 0, 255, 255] {
            return Err(js(format!("DrawAuto tessellation real/unused patch pixels: {:?}, {:?}", pixel(4,4), pixel(6,1))));
        }
        map.unmap().map_err(js)?;
        context.set_hull_shader(None).map_err(js)?;
        context.set_domain_shader(None).map_err(js)?;
        for points in [4u8, 32] {
            let patch_geometry = device
                .create_geometry_shader(&modern_shader_bytes::geometry_shader_for_patch(u32::from(points)))
                .map_err(|error| js(format!("untessellated patch GS: {error:?}")))?;
            let mut controls = [positions[0]; 32];
            controls[0] = positions[1];
            controls[1] = positions[2];
            controls[usize::from(points) - 1] = positions[3];
            let control_buffer = immutable(bytemuck::cast_slice(&controls[..usize::from(points)]), BufferBind::VERTEX)?;
            context.set_geometry_shader(Some(&patch_geometry)).map_err(js)?;
            context.set_vertex_buffer(0, Some(&control_buffer), 28, 0).map_err(js)?;
            context.set_patch_topology(Some(3)).map_err(js)?;
            if context.draw(renderer, u32::from(points), 0) != Err(ringdx::direct3d11::Error::UNSUPPORTED) {
                return Err(js("accepted a patch shape different from the geometry shader declaration"));
            }
            context.set_patch_topology(Some(points)).map_err(js)?;
            for (count, expected) in [(points - 1, [0, 0, 255, 255]), (points, [255, 0, 0, 0])] {
                context.clear_render_target_view(renderer, &target, blue).map_err(js)?;
                context.draw(renderer, u32::from(count), 0).map_err(js)?;
                context.copy_texture_2d(renderer, &readback, &output).map_err(js)?;
                let map = context.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                    .await.map_err(js)?;
                let offset = map.row_pitch() as usize + 4;
                let actual = &map.bytes().unwrap()[offset..offset + 4];
                if actual != expected {
                    return Err(js(format!("untessellated geometry patch with {count} of {points} control points: {actual:?}, expected {expected:?}")));
                }
                map.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_extended_stage_textures(&mut self) -> Result<(), JsValue> {
        self.verify_extended_stage_resources(StageResources::Textures).await?;
        self.verify_extended_stage_resources(StageResources::UntypedBuffers).await?;
        self.verify_extended_stage_resources(StageResources::TypedBuffers).await?;
        self.verify_extended_stage_resources(StageResources::WideBuffers).await
    }

    pub async fn verify_d3d11_extended_stage_constants(&mut self) -> Result<(), JsValue> {
        self.verify_extended_stage_resources(StageResources::Constants).await
    }

    pub async fn verify_d3d11_large_extended_stage_buffers(&mut self) -> Result<(), JsValue> {
        self.verify_extended_stage_resources(StageResources::PagedBuffers).await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StageResources {
    Constants,
    Textures,
    UntypedBuffers,
    TypedBuffers,
    WideBuffers,
    PagedBuffers,
}

// The limited renderer withholds counted queries because it cannot guarantee eight full atomic
// windows. Exercise the same physical draw/count queues by injecting only the fixture's profile.
struct CountedPagingProbe<'a>(&'a Renderer);

impl ringdx::graphics::Renderer for CountedPagingProbe<'_> {
    fn device_loss(&self) -> Option<ringdx::graphics::DeviceLoss> {
        ringdx::graphics::Renderer::device_loss(self.0)
    }

    fn device_limits(&self) -> ringdx::graphics::DeviceLimits {
        ringdx::graphics::Renderer::device_limits(self.0)
    }

    fn modern_vertex_streams(&self) -> u32 {
        ringdx::graphics::Renderer::modern_vertex_streams(self.0)
    }

    fn modern_texture_support(&self, format: PixelFormat) -> ringdx::graphics::modern::TextureSupport {
        ringdx::graphics::Renderer::modern_texture_support(self.0, format)
    }

    fn supports_modern_draw(&self) -> bool {
        ringdx::graphics::Renderer::supports_modern_draw(self.0)
    }

    fn supports_shader_buffer_views(&self) -> bool {
        ringdx::graphics::Renderer::supports_shader_buffer_views(self.0)
    }

    fn supports_counted_occlusion(&self) -> bool {
        true
    }

    fn draw(&mut self, _: ringdx::graphics::Draw<'_>) -> Result<(), ringdx::graphics::RenderError> {
        unreachable!("only used to construct the fixture's device profile")
    }

    fn clear(&mut self, _: ringdx::graphics::Clear<'_>) -> Result<(), ringdx::graphics::RenderError> {
        unreachable!("only used to construct the fixture's device profile")
    }
}

impl Probe {
    async fn verify_extended_stage_resources(&mut self, resource: StageResources) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, SamplerDesc, Texture2DDesc, TextureBind, TextureData, TextureUsage},
            dxgi::{AdapterDesc, Factory},
            graphics::{AddressMode, Cull, TypedFormat, modern::{Filter, TextureAspect, VertexFormat, Viewport}},
            shaders::dxbc::ResourceStage,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(114)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let device = if resource == StageResources::PagedBuffers {
            Device::new(adapter, &CountedPagingProbe(renderer))
        } else {
            Device::new(adapter, renderer)
        };
        let context = device.immediate_context();
        let (hull, domain) = match resource {
            StageResources::Constants => modern_shader_bytes::constant_tessellation_shaders(),
            StageResources::Textures => modern_shader_bytes::sampled_tessellation_shaders(),
            StageResources::UntypedBuffers => modern_shader_bytes::buffer_tessellation_shaders(),
            StageResources::TypedBuffers => modern_shader_bytes::typed_buffer_tessellation_shaders(),
            StageResources::WideBuffers | StageResources::PagedBuffers => modern_shader_bytes::wide_buffer_tessellation_shaders(),
        };
        let hull = device.create_hull_shader(&hull).map_err(js)?;
        let domain = device.create_domain_shader(&domain).map_err(js)?;
        let geometry = match resource {
            StageResources::Constants => modern_shader_bytes::constant_geometry_shader(),
            StageResources::Textures => modern_shader_bytes::sampled_geometry_shader(),
            StageResources::UntypedBuffers => modern_shader_bytes::buffer_geometry_shader(),
            StageResources::TypedBuffers => modern_shader_bytes::typed_buffer_geometry_shader(),
            StageResources::WideBuffers | StageResources::PagedBuffers => modern_shader_bytes::wide_buffer_geometry_shader(),
        };
        let geometry = device.create_geometry_shader(&geometry).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader()).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let input_layout = device.create_input_layout(&[
            InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                format: VertexFormat::Float3, per_instance: false },
            InputElement { semantic: "COLOR", semantic_index: 0, slot: 0, offset: 12,
                format: VertexFormat::Float4, per_instance: false },
        ], &vertex).map_err(js)?;
        let vertices: [[f32; 7]; 3] = [
            [-1., 1., 0.5, 0., 0., 0., 1.],
            [0., 1., 0.5, 0., 0., 0., 1.],
            [-1., -1., 0.5, 0., 0., 0., 1.],
        ];
        let source = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&vertices) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&vertices))).map_err(js)?;
        let mut full_paged = None;
        if resource == StageResources::Constants {
            let constant = |data: [f32; 4]| {
                device.create_buffer(
                    BufferDesc {
                        byte_width: 16,
                        bind: BufferBind::CONSTANT,
                        usage: BufferUsage::Immutable,
                    },
                    Some(bytemuck::bytes_of(&data)),
                ).map_err(js)
            };
            for slot in 0..14 {
                let amount = if slot == 13 { 3. / 64. } else { 1. / 64. };
                let hull = constant([f32::from(slot == 13), amount, 0., 0.])?;
                context.set_hull_constant_buffer(slot, Some(&hull)).map_err(js)?;
                if slot != 12 {
                    let value = if slot == 13 { 4. / 64. } else { amount };
                    let domain = constant([value, 0., 0., 0.])?;
                    context.set_domain_constant_buffer(slot, Some(&domain)).map_err(js)?;
                }
                let geom = constant([0., 0., amount, 0.])?;
                context.set_geometry_constant_buffer(slot, Some(&geom)).map_err(js)?;
            }
        } else if resource == StageResources::PagedBuffers {
            let range = 16 * 1024 * 1024;
            let mut data = vec![0u8; range * 9];
            for slot in 0..9 {
                for (offset, value) in [(0, 1f32/16.), (16, 1./32.), (32, 1./64.)] {
                    let first = range * slot + offset;
                    data[first..first+4].copy_from_slice(&value.to_le_bytes());
                }
            }
            let buffer = device.create_storage_buffer(BufferDesc {
                byte_width: data.len() as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
            }, BufferLayout::Raw, Some(&data)).map_err(js)?;
            drop(data);
            let words = range as u32 / 4;
            for (offset, stage) in [(0, ResourceStage::Hull), (4, ResourceStage::Domain), (8, ResourceStage::Geometry)] {
                for slot in 0..9 {
                    let view = device.create_buffer_shader_resource_view(&buffer, slot * words + offset..(slot + 1) * words).map_err(js)?;
                    context.set_stage_buffer_resource(stage, slot, Some(&view)).map_err(js)?;
                }
            }
            full_paged = Some((buffer, 9 * words));
        } else if resource == StageResources::WideBuffers {
            for (stage, value) in [(ResourceStage::Hull, 1f32/128.), (ResourceStage::Domain, 1./256.), (ResourceStage::Geometry, 1./512.)] {
                let data = [[value, 0., 0., 0.]; 128];
                let buffer = device.create_storage_buffer(BufferDesc {
                    byte_width: size_of_val(&data) as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
                }, BufferLayout::Raw, Some(bytemuck::bytes_of(&data))).map_err(js)?;
                for slot in 0..128 {
                    let view = device.create_buffer_shader_resource_view(&buffer, 4 * slot..4 * slot + 4).map_err(js)?;
                    context.set_stage_buffer_resource(stage, slot, Some(&view)).map_err(js)?;
                }
            }
        } else if resource == StageResources::TypedBuffers {
            let buffer = device.create_buffer(BufferDesc {
                byte_width: 16, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
            }, Some(bytemuck::bytes_of(&[7f32, 1., 1., 9.]))).map_err(js)?;
            let view = device.create_typed_buffer_shader_resource_view(&buffer, TypedFormat::R32Float, 1..3).map_err(js)?;
            for stage in [ResourceStage::Hull, ResourceStage::Domain, ResourceStage::Geometry] {
                context.set_stage_buffer_resource(stage, 4, Some(&view)).map_err(js)?;
            }
        } else if resource == StageResources::UntypedBuffers {
            let hull = [
                [1f32; 6],
                [0., 0., 1., 0., 1., 0.],
                [0., 0., 0., 0., 0., 1.],
            ];
            let domain = [0f32, 0., 0., 0., 0., 1., 0., 0., 1., 1., 1., 1., 1., 1.];
            let geometry = [[0f32; 6], [0., 0., 0., 1., 0., 0.]];
            for (stage, bytes, layout, elements) in [
                (ResourceStage::Hull, bytemuck::bytes_of(&hull), BufferLayout::Structured { stride: 24 }, 1..3),
                (ResourceStage::Domain, bytemuck::bytes_of(&domain), BufferLayout::Raw, 4..8),
                (ResourceStage::Geometry, bytemuck::bytes_of(&geometry), BufferLayout::Structured { stride: 24 }, 1..2),
            ] {
                let buffer = device.create_storage_buffer(BufferDesc {
                    byte_width: bytes.len() as u32,
                    bind: BufferBind::SHADER_RESOURCE,
                    usage: BufferUsage::Default,
                }, layout, Some(bytes)).map_err(js)?;
                let view = device.create_buffer_shader_resource_view(&buffer, elements).map_err(js)?;
                context.set_stage_buffer_resource(stage, 4, Some(&view)).map_err(js)?;
            }
        } else {
            let make_image = |base: [u8;4], mip: [u8;4]| {
                let base = base.repeat(4);
                device.create_texture_2d(Texture2DDesc {
                    width: 2, height: 2, mip_levels: 2, format: PixelFormat::Abgr8888,
                    bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Default,
                }, Some(&[TextureData { bytes: &base, row_pitch: 8 }, TextureData { bytes: &mip, row_pitch: 4 }])).map_err(js)
            };
            let hs = make_image([255, 0, 0, 255], [0, 255, 0, 255])?;
            let ds = make_image([255, 0, 0, 255], [0, 0, 0, 255])?;
            let gs = make_image([0, 0, 0, 255], [0, 0, 255, 255])?;
            let sampler = device.create_sampler_state(SamplerDesc {
                min: Filter::Point, mag: Filter::Point, mip: Filter::Point,
                u: AddressMode::Clamp, v: AddressMode::Clamp, w: AddressMode::Clamp,
                lod_min: 0., lod_max: f32::MAX,
            }).map_err(js)?;
            for (stage, texture) in [(ResourceStage::Hull, &hs), (ResourceStage::Domain, &ds),
                (ResourceStage::Geometry, &gs), (ResourceStage::Vertex, &gs)] {
                let srv = device.create_shader_resource_view(texture, 0, 2).map_err(js)?;
                context.set_stage_shader_resource(stage, 4, Some(&srv)).map_err(js)?;
                if stage != ResourceStage::Domain {
                    context.set_stage_sampler(stage, 2, Some(&sampler)).map_err(js)?;
                }
            }
        }
        let desc = Texture2DDesc { width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_viewport(Some(Viewport { x:0., y:0., width:8., height:8., near:0., far:1. })).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_input_layout(Some(&input_layout)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&source), 28, 0).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_hull_shader(Some(&hull)).map_err(js)?;
        context.set_domain_shader(Some(&domain)).map_err(js)?;
        let draws = if resource == StageResources::Constants {
            [
                (None, true, [64, 64, 0, 255]),
                (Some(&geometry), true, [64, 64, 64, 0]),
                (None, false, [48, 64, 0, 255]),
            ]
        } else if resource == StageResources::PagedBuffers {
            [
                (None, true, [72, 143, 0, 255]),
                (Some(&geometry), true, [72, 143, 36, 0]),
                (None, false, [64, 143, 0, 255]),
            ]
        } else if resource == StageResources::WideBuffers {
            [
                (None, true, [128, 255, 0, 255]),
                (Some(&geometry), true, [128, 255, 64, 0]),
                (None, false, [127, 255, 0, 255]),
            ]
        } else {
            [
                (None, true, [255, 255, 0, 255]),
                (Some(&geometry), true, [255, 255, 255, 0]),
                (None, false, [0, 255, 0, 255]),
            ]
        };
        let opaque = {
            let packet = device.create_indirect_buffer(
                BufferDesc {
                    byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            ).map_err(js)?;
            let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
            let producer = device.create_compute_shader(
                &modern_shader_bytes::compute_add_structured_word(3),
            ).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            packet
        };
        let vertex_resources = if resource == StageResources::WideBuffers {
            let shader = device.create_vertex_shader(
                &modern_shader_bytes::tessellation_vertex_resources(),
            ).map_err(js)?;
            let input = device.create_input_layout(&[
                InputElement { semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
                    format: VertexFormat::Float3, per_instance: false },
            ], &shader).map_err(js)?;
            let constants = device.create_buffer(
                BufferDesc { byte_width: 16, bind: BufferBind::CONSTANT, usage: BufferUsage::Immutable },
                Some(bytemuck::bytes_of(&[0.0f32, 0., 0.125, 0.])),
            ).map_err(js)?;
            context.set_constant_buffer(ringdx::shaders::ShaderStage::Vertex, 1, Some(&constants)).map_err(js)?;
            let data = device.create_storage_buffer(
                BufferDesc { byte_width: 4, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Immutable },
                BufferLayout::Raw, Some(bytemuck::bytes_of(&0.25f32)),
            ).map_err(js)?;
            let view = device.create_buffer_shader_resource_view(&data, 0..1).map_err(js)?;
            context.set_stage_buffer_resource(ResourceStage::Vertex, 0, Some(&view)).map_err(js)?;
            let texture = device.create_texture_2d(Texture2DDesc {
                width: 2, height: 2, mip_levels: 2, format: PixelFormat::Typed(TypedFormat::Rgba32Float),
                bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Immutable,
            }, Some(&[
                TextureData { bytes: &[0; 64], row_pitch: 32 },
                TextureData { bytes: bytemuck::bytes_of(&[0.0f32, 0., 0.125, 1.]), row_pitch: 16 },
            ])).map_err(js)?;
            let view = device.create_shader_resource_view(&texture, 0, 2).map_err(js)?;
            context.set_stage_shader_resource(ResourceStage::Vertex, 4, Some(&view)).map_err(js)?;
            let sampler = device.create_sampler_state(SamplerDesc {
                min: Filter::Point, mag: Filter::Point, mip: Filter::Point,
                u: AddressMode::Clamp, v: AddressMode::Clamp, w: AddressMode::Clamp,
                lod_min: 0., lod_max: f32::MAX,
            }).map_err(js)?;
            context.set_stage_sampler(ResourceStage::Vertex, 2, Some(&sampler)).map_err(js)?;
            Some((shader, input))
        } else {
            None
        };
        for (gs, bound, expected) in draws.into_iter().take(2 + usize::from(resource != StageResources::Textures)) {
            context.set_geometry_shader(gs).map_err(js)?;
            if !bound {
                if resource == StageResources::Constants {
                    context.set_domain_constant_buffer(13, None).map_err(js)?;
                } else {
                    context.set_stage_buffer_resource(ResourceStage::Domain, 4, None).map_err(js)?;
                }
            }
            let opaque_packet = (gs.is_none() || resource == StageResources::Textures).then_some(&opaque);
            for packet in std::iter::once(None).chain(opaque_packet.map(Some)) {
                let vertex_resources = vertex_resources.as_ref().filter(|_| packet.is_some());
                let mut expected = expected;
                if let Some((shader, input)) = vertex_resources {
                    context.set_vertex_shader(Some(shader)).map_err(js)?;
                    context.set_input_layout(Some(input)).map_err(js)?;
                    expected[2] = 128;
                }
                context.clear_render_target_view(renderer, &target, [0., 0., 0., 1.]).map_err(js)?;
                let statistics = (packet.is_some() && resource == StageResources::Textures)
                    .then(|| device.create_pipeline_statistics_query()).transpose().map_err(js)?;
                if let Some(statistics) = &statistics {
                    context.begin_pipeline_statistics(statistics).map_err(js)?;
                }
                let reads = renderer.statistics().readbacks;
                if let Some(packet) = packet {
                    context.draw_instanced_indirect(renderer, packet, 0).map_err(js)?;
                } else {
                    context.draw(renderer, 3, 0).map_err(|err| {
                        js(format!("Extended-stage {resource:?} draw, GS {} and DS bound {bound}: {err:?}", gs.is_some()))
                    })?;
                }
                if let Some(statistics) = &statistics {
                    context.end_pipeline_statistics(renderer, statistics).map_err(js)?;
                }
                if packet.is_some() && renderer.statistics().readbacks != reads {
                    return Err(js(format!("Opaque hull/domain {resource:?} draw mapped its arguments")));
                }
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                let offset = map.row_pitch() as usize + 4;
                if map.bytes().unwrap()[offset..offset+4] != expected {
                    return Err(js(format!("Extended-stage resource commands ({resource:?}, GS {}, DS bound {bound}): {:?}, expected {expected:?}", gs.is_some(), &map.bytes().unwrap()[offset..offset+4])));
                }
                map.unmap().map_err(js)?;
                if vertex_resources.is_some() {
                    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
                    context.set_input_layout(Some(&input_layout)).map_err(js)?;
                }
                if let Some(statistics) = statistics {
                    let statistics = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?;
                    if statistics.is_none_or(|statistics| statistics.hs_invocations != 1
                        || statistics.ds_invocations < 3 || statistics.ps_invocations == 0
                        || (statistics.gs_invocations != 0) != gs.is_some())
                    {
                        return Err(js(format!("Opaque sampled patch statistics: {statistics:?}")));
                    }
                }
            }
        }
        if resource == StageResources::Constants {
            context.set_hull_constant_buffer(13, None).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 0., 1.]).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &opaque, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque hull-factor culling mapped its arguments"));
            }
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let offset = map.row_pitch() as usize + 4;
            if map.bytes().unwrap()[offset..offset + 4] != [0, 0, 0, 255] {
                return Err(js("Unbound hull constant did not cull the opaque patch"));
            }
            map.unmap().map_err(js)?;
        }
        if let Some((buffer, words)) = full_paged {
            for (offset, stage) in [(0, ResourceStage::Hull), (4, ResourceStage::Domain), (8, ResourceStage::Geometry)] {
                let view = device.create_buffer_shader_resource_view(&buffer, offset..words).map_err(js)?;
                context.set_stage_buffer_resource(stage, 0, Some(&view)).map_err(js)?;
                for slot in 1..9 {
                    context.set_stage_buffer_resource(stage, slot, None).map_err(js)?;
                }
            }
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(|error| js(format!("Individual 144 MiB graphics SRVs: {error:?}")))?;
            context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let offset = map.row_pitch() as usize + 4;
            if map.bytes().unwrap()[offset..offset + 4] != [8, 16, 4, 0] {
                return Err(js(format!("Individual 144 MiB graphics SRVs returned {:?}", &map.bytes().unwrap()[offset..offset + 4])));
            }
            map.unmap().map_err(js)?;
            context.set_hull_shader(None).map_err(js)?;
            context.set_domain_shader(None).map_err(js)?;
            context.set_geometry_shader(None).map_err(js)?;
            context.set_topology(Some(ringdx::graphics::programmable::Assembly::Triangles)).map_err(js)?;
            let output_guard = [777u32; 8];
            let words_out = device.create_storage_buffer(
                BufferDesc { byte_width: 32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                BufferLayout::Raw, Some(bytemuck::bytes_of(&output_guard)),
            ).map_err(js)?;
            let staging_words = device.create_buffer(
                BufferDesc { byte_width: 32, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read) }, None,
            ).map_err(js)?;
            let writable = device.create_buffer_unordered_access_view(&words_out, 4..6).map_err(js)?;
            use ringdx::direct3d11::{OutputUav, OutputUavSlot};
            context.set_output_merger(
                Some((&[Some(&target)], None)),
                Some((1, &[OutputUavSlot { view: Some(OutputUav::Buffer(&writable)), initial_count: u32::MAX }])),
            ).map_err(js)?;
            let range = words / 9;
            for (count, store, offset, red, sum) in [
                (128, true, 0, 143, 9f32 / 16.),
                (1, true, 4, 8, 1. / 32.),
                (1, false, 8, 4, 1. / 32.),
            ] {
                let pixel = device.create_pixel_shader(&modern_shader_bytes::pixel_buffer_srv_file(count, store)).map_err(js)?;
                context.set_pixel_shader(Some(&pixel)).map_err(js)?;
                for slot in 0..9 {
                    let view = if count > 1 {
                        Some(device.create_buffer_shader_resource_view(&buffer, slot * range..(slot + 1) * range).map_err(js)?)
                    } else if slot == 0 {
                        Some(device.create_buffer_shader_resource_view(&buffer, offset..words).map_err(js)?)
                    } else {
                        None
                    };
                    context.set_stage_buffer_resource(ResourceStage::Pixel, slot, view.as_ref()).map_err(js)?;
                }
                for counted in [false, true] {
                    let query = counted.then(|| device.create_occlusion_query()).transpose().map_err(js)?;
                    if let Some(query) = &query {
                        context.begin_occlusion_query(query).map_err(js)?;
                    }
                    context.draw(renderer, 3, 0).map_err(|error| js(format!("Paged {count}-register pixel SRVs with counted={counted}: {error:?}")))?;
                    if let Some(query) = &query {
                        context.end_occlusion_query(renderer, query).map_err(js)?;
                    }
                    context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                    let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                    let at = map.row_pitch() as usize + 4;
                    if map.bytes().unwrap()[at..at + 4] != [red, 0, 0, 255] {
                        return Err(js(format!("Paged {count}-register pixel output with counted={counted}: {:?}", &map.bytes().unwrap()[at..at + 4])));
                    }
                    map.unmap().map_err(js)?;
                    context.copy_buffer_with_renderer(renderer, &staging_words, &words_out).map_err(js)?;
                    let map = context.map_buffer_with_renderer(renderer, &staging_words, MapMode::Read).await.map_err(js)?;
                    if map.bytes().unwrap() != bytemuck::bytes_of(&[777, 777, 777, 777, f32::to_bits(sum), 777, 777, 777]) {
                        return Err(js(format!("Paged {count}-register pixel UAV with counted={counted}: {:?}", map.bytes())));
                    }
                    map.unmap().map_err(js)?;
                    if let Some(query) = &query
                        && observe_query(renderer, || context.get_occlusion_query_data(query)).await? != Some(16)
                    {
                        return Err(js("Paged pixel buffer draw missed its 16 passing samples"));
                    }
                }
            }
        }
        if resource == StageResources::Constants {
            context.set_hull_constant_buffer(13, None).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 0., 1.]).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let offset = map.row_pitch() as usize + 4;
            if map.bytes().unwrap()[offset..offset + 4] != [0, 0, 0, 255] {
                return Err(js("Unbinding HS cb13 did not cull the patch via a zero edge factor"));
            }
            map.unmap().map_err(js)?;
        }
        if resource == StageResources::Textures {
            let depth = device.create_typeless_depth_texture_2d(Texture2DDesc {
                format: PixelFormat::Z32Float,
                bind: TextureBind::DEPTH_STENCIL | TextureBind::SHADER_RESOURCE,
                ..desc
            }, 4).map_err(js)?;
            let dsv = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
            context.clear_depth_stencil_view(renderer, &dsv, Some(0.5), None).map_err(js)?;
            let srv = device.create_depth_shader_resource_view(&depth, TextureAspect::Depth, 0, 1).map_err(js)?;
            context.set_stage_shader_resource(ResourceStage::Geometry, 4, Some(&srv)).map_err(js)?;
            let geometry = device.create_geometry_shader(&modern_shader_bytes::multisampled_geometry_shader(0)).map_err(js)?;
            context.set_geometry_shader(Some(&geometry)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 0., 1.]).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let offset = map.row_pitch() as usize + 4;
            let actual = &map.bytes().unwrap()[offset..offset + 4];
            if actual != [255, 255, 128, 0] {
                return Err(js(format!("Geometry wildcard LoadMS after tessellation: {actual:?}")));
            }
            map.unmap().map_err(js)?;

            let vertex = device.create_vertex_shader(
                &modern_shader_bytes::textured_vertex_shader(true),
            ).map_err(js)?;
            let input = device.create_input_layout(&[
                InputElement { semantic: "POSITION", semantic_index: 0, slot: 0,
                    offset: 0, format: VertexFormat::Float3, per_instance: false },
            ], &vertex).map_err(js)?;
            let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(2.0);
            let hull = device.create_hull_shader(&hull).map_err(js)?;
            let domain = device.create_domain_shader(&domain).map_err(js)?;
            context.set_geometry_shader(None).map_err(js)?;
            context.set_hull_shader(Some(&hull)).map_err(js)?;
            context.set_domain_shader(Some(&domain)).map_err(js)?;
            context.set_vertex_shader(Some(&vertex)).map_err(js)?;
            context.set_input_layout(Some(&input)).map_err(js)?;
            context.clear_render_target_view(renderer, &target, [0., 0., 0., 1.]).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.draw_instanced_indirect(renderer, &opaque, 0).map_err(js)?;
            context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque vertex-textured patch mapped its arguments"));
            }
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let offset = map.row_pitch() as usize + 4;
            if map.bytes().unwrap()[offset..offset + 4] != [0, 0, 255, 255] {
                return Err(js("Opaque tessellation did not sample the vertex shader's texture"));
            }
            map.unmap().map_err(js)?;

            context.set_hull_shader(None).map_err(js)?;
            context.set_domain_shader(None).map_err(js)?;
            context.set_topology(Some(ringdx::graphics::programmable::Assembly::Triangles)).map_err(js)?;
            let last_texture = device.create_texture_2d(Texture2DDesc {
                width: 1, height: 1, mip_levels: 1, format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE, usage: TextureUsage::Immutable,
            }, Some(&[TextureData { bytes: &[0, 0, 96, 255], row_pitch: 4 }])).map_err(js)?;
            let last_view = device.create_shader_resource_view(&last_texture, 0, 1).map_err(js)?;
            let wide = device.create_geometry_shader(&modern_shader_bytes::wide_geometry_texture_shader()).map_err(js)?;
            for (gs, atlas, expected) in [(&geometry, false, [0, 0, 128, 0]), (&wide, true, [0, 0, 96, 0])] {
                context.set_geometry_shader(Some(gs)).map_err(js)?;
                context.set_stage_shader_resource(ResourceStage::Geometry, 4, (!atlas).then_some(&srv)).map_err(js)?;
                context.set_stage_shader_resource(ResourceStage::Geometry, 127, atlas.then_some(&last_view)).map_err(js)?;
                context.clear_render_target_view(renderer, &target, [1., 0., 0., 1.]).map_err(js)?;
                let statistics = device.create_pipeline_statistics_query().map_err(js)?;
                context.begin_pipeline_statistics(&statistics).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                context.draw_instanced_indirect(renderer, &opaque, 0).map_err(js)?;
                context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
                context.copy_texture_2d(renderer, &staging, &output).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Opaque sampled geometry mapped its arguments"));
                }
                let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
                let offset = map.row_pitch() as usize + 4;
                let actual = &map.bytes().unwrap()[offset..offset + 4];
                if actual != expected {
                    return Err(js(format!("Standalone opaque sampled GS atlas={atlas}: {actual:?}, expected {expected:?}")));
                }
                map.unmap().map_err(js)?;
                let statistics = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?;
                if statistics.is_none_or(|value| value.gs_invocations != 1 || value.ps_invocations == 0) {
                    return Err(js(format!("Standalone opaque sampled GS statistics: {statistics:?}")));
                }
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_tessellation_statistics(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, Device,
                RasterizerDesc, RasterizerOptions, Texture2DDesc, TextureBind, TextureUsage},
            graphics::{Cull, modern::Viewport, programmable::FillMode},
        };
        let renderer = &mut self.renderer;
        let factory = ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(93)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let output = device.create_multisampled_texture_2d(Texture2DDesc {
            width: 8, height: 8, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        }, 8).map_err(js)?;
        let target = device.create_render_target_view(&output).map_err(js)?;
        let vertex = device.create_vertex_shader(
            &modern_shader_bytes::terminal_vertex_id_patch_input(0),
        ).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let producer = device.create_compute_shader(
            &modern_shader_bytes::compute_add_structured_word(3),
        ).map_err(js)?;
        context.set_render_target(Some(&target)).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_patch_topology(Some(3)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        let outline = device.create_rasterizer_state_with_options(
            RasterizerDesc { cull: Cull::None, ..Default::default() },
            RasterizerOptions { fill: FillMode::Wireframe, multisample_enable: true, ..Default::default() },
        ).map_err(js)?;
        for (factor, wireframe, (hs, ds)) in [
            (2, false, modern_shader_bytes::varying_triangle_tessellation_shaders()),
            (9, false, modern_shader_bytes::varying_large_triangle_tessellation_shaders()),
            (2, true, modern_shader_bytes::varying_triangle_tessellation_shaders()),
        ] {
            if wireframe {
                context.set_rasterizer_state(Some(&outline)).map_err(js)?;
            }
            let arguments = device.create_indirect_buffer(
                BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[u32::MAX, 3u32, 1, 17, 9])),
            ).map_err(js)?;
            let count = device.create_buffer_unordered_access_view(&arguments, 1..2).map_err(js)?;
            let hull = device.create_hull_shader(&hs).map_err(js)?;
            let domain = device.create_domain_shader(&ds).map_err(js)?;
            context.set_hull_shader(Some(&hull)).map_err(js)?;
            context.set_domain_shader(Some(&domain)).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            context.set_compute_unordered_access_view(0, None).map_err(js)?;
            let direct = device.create_pipeline_statistics_query().map_err(js)?;
            context.begin_pipeline_statistics(&direct).map_err(js)?;
            context.draw_instanced(renderer, 6, 1, 17, 9).map_err(js)?;
            context.end_pipeline_statistics(renderer, &direct).map_err(js)?;
            let indirect = device.create_pipeline_statistics_query().map_err(js)?;
            let reads = renderer.statistics().readbacks;
            context.begin_pipeline_statistics(&indirect).map_err(js)?;
            context.draw_instanced_indirect(renderer, &arguments, 4).map_err(js)?;
            context.end_pipeline_statistics(renderer, &indirect).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque tessellation statistics read the argument packet"));
            }
            let reference = observe_query(renderer, || context.get_pipeline_statistics(&direct)).await?;
            let actual = observe_query(renderer, || context.get_pipeline_statistics(&indirect)).await?;
            if actual != reference || actual.is_none_or(|stats| stats.ia_vertices != 6
                || stats.hs_invocations != 2 || stats.ds_invocations == 0 || stats.ps_invocations == 0)
            {
                return Err(js(format!("Factor {factor} opaque tessellation statistics {actual:?}, expected {reference:?}")));
            }
        }
        Ok(())
    }
}
