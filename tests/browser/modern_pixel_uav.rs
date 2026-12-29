#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_fenced_pixel_uav(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, TypedFormat, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(289)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let geometry: [[f32; 4]; 3] = [[-1., 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vertex = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&geometry))).map_err(js)?;
        let vs = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader()).map_err(js)?;
        let input = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4,
            slot: 0, offset: 0, per_instance: false,
        }], &vs).map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertex), 16, 0).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        let initial = [777u32, 777, 777, 777, 0, 0, 777, 777];
        let buffer = device.create_storage_buffer(BufferDesc {
            byte_width: 32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, BufferLayout::Raw, Some(bytemuck::bytes_of(&initial))).map_err(js)?;
        let raw = device.create_buffer_unordered_access_view(&buffer, 4..6).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 32, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        // This raster spans two serial tiles. The last arrival reads one producer from
        // each tile through the native typed UAV, then publishes their sum to a raw UAV.
        let height = 1025;
        let desc = Texture2DDesc {
            width: 4, height, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(desc, None).map_err(js)?;
        let image = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
        let stage_image = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let color_desc = Texture2DDesc {
            format: PixelFormat::Abgr8888, bind: TextureBind::RENDER_TARGET, ..desc
        };
        let color = device.create_texture_2d(color_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let stage_color = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..color_desc
        }, None).map_err(js)?;
        let shader = device.create_pixel_shader(&modern_shader_bytes::fenced_pixel_uav_shader(0x4000, height)).map_err(js)?;
        context.set_pixel_shader(Some(&shader)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 4., height: height as f32, near: 0., far: 1.})).map_err(js)?;
        context.set_output_merger(Some((&[Some(&target)], None)), Some((1, &[
            OutputUavSlot {view: Some(OutputUav::Buffer(&raw)), initial_count: u32::MAX},
            OutputUavSlot {view: Some(OutputUav::Texture(&image)), initial_count: u32::MAX},
        ]))).map_err(js)?;
        let packet_desc = BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let indirect = device.create_indirect_buffer(
            packet_desc, Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&indirect, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [3, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let repeated = geometry.repeat(3);
        let rov_vertices = device.create_buffer(BufferDesc {
            byte_width: (repeated.len() * size_of::<[f32; 4]>()) as u32,
            bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::cast_slice(&repeated))).map_err(js)?;
        let rov = device.create_pixel_shader(&modern_shader_bytes::rasterizer_ordered_uav_shader()).map_err(js)?;
        context.set_vertex_buffer(0, Some(&rov_vertices), 16, 0).map_err(js)?;
        context.set_pixel_shader(Some(&rov)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 1., height: 1., near: 0., far: 1.})).map_err(js)?;
        context.clear_texture_unordered_access_view_uint(renderer, &image, [0; 4]).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect(renderer, &indirect, 0).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &buffer).map_err(js)?;
        context.copy_texture_2d(renderer, &stage_image, &texture).map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js("ROV indirect draw or copy issued an internal readback"));
        }
        let raw_result = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let typed_result = context.map_texture_2d(renderer, &stage_image, 0, 0, MapMode::Read).await.map_err(js)?;
        let expected = 7u32.to_le_bytes();
        if raw_result.bytes().unwrap()[16..20] != expected || typed_result.bytes().unwrap()[..4] != expected {
            return Err(js("Three overlapping ROV fragments did not observe their ordered predecessors"));
        }
        raw_result.unmap().map_err(js)?;
        typed_result.unmap().map_err(js)?;
        context.update_buffer(&buffer, bytemuck::bytes_of(&initial)).map_err(js)?;
        context.update_buffer(&indirect, bytemuck::bytes_of(&[0u32, 1, 0, 0])).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertex), 16, 0).map_err(js)?;
        context.set_pixel_shader(Some(&shader)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 4., height: height as f32, near: 0., far: 1.})).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        for (opaque, stage) in [
            (false, "vertex"),
            (true, "vertex"),
            (true, "geometry"),
            (true, "tessellation"),
        ] {
            if stage != "vertex" {
                let vertex = if stage == "geometry" {
                    modern_shader_bytes::geometry_vertex_shader()
                } else {
                    modern_shader_bytes::textured_vertex_shader(false)
                };
                let vs = device.create_vertex_shader(&vertex).map_err(js)?;
                let position = InputElement {
                    semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4,
                    slot: 0, offset: 0, per_instance: false,
                };
                let elements = [position, InputElement { semantic: "COLOR", ..position }];
                let input = device.create_input_layout(&elements[..if stage == "geometry" { 2 } else { 1 }], &vs).map_err(js)?;
                context.set_vertex_shader(Some(&vs)).map_err(js)?;
                context.set_input_layout(Some(&input)).map_err(js)?;
                if stage == "geometry" {
                    let geometry = device.create_geometry_shader(&modern_shader_bytes::tessellated_triangle_geometry_shader()).map_err(js)?;
                    context.set_geometry_shader(Some(&geometry)).map_err(js)?;
                } else {
                    context.set_geometry_shader(None).map_err(js)?;
                    let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(2.);
                    let hull = device.create_hull_shader(&hull).map_err(js)?;
                    let domain = device.create_domain_shader(&domain).map_err(js)?;
                    context.set_hull_shader(Some(&hull)).map_err(js)?;
                    context.set_domain_shader(Some(&domain)).map_err(js)?;
                    context.set_patch_topology(Some(3)).map_err(js)?;
                }
            }
            let reads = renderer.statistics().readbacks;
            if opaque {
                context.update_buffer(&buffer, bytemuck::bytes_of(&initial)).map_err(js)?;
                context.clear_render_target_view(renderer, &target, [0.; 4]).map_err(js)?;
                context.clear_texture_unordered_access_view_uint(renderer, &image, [0; 4]).map_err(js)?;
                context.draw_instanced_indirect(renderer, &indirect, 0)
                    .map_err(|error| js(format!("Opaque fenced {stage} draw: {error:?}")))?;
            } else {
                context.draw(renderer, 3, 0).map_err(js)?;
            }
            if renderer.statistics().readbacks != reads {
                return Err(js("Fenced pixel raster read opaque GPU inputs"));
            }
            context.copy_buffer_with_renderer(renderer, &staging, &buffer).map_err(js)?;
            let read = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let expected = [777u32, 777, 777, 777, 4 * height, 4 * height + 33, 777, 777];
            if read.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Fenced pixel last arrival, opaque={opaque}, stage={stage}: {:?}, wanted {expected:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
            context.copy_texture_2d(renderer, &stage_image, &texture).map_err(js)?;
            let data = context.map_texture_2d(renderer, &stage_image, 0, 0, MapMode::Read).await.map_err(js)?;
            for y in 0..height {
                let row = (y * data.row_pitch()) as usize;
                let expected: [u32; 4] = std::array::from_fn(|x| 4 * y + x as u32 + 17);
                if &data.bytes().unwrap()[row..row + 16] != bytemuck::bytes_of(&expected) {
                    return Err(js(format!("Fenced pixel typed output, opaque={opaque}, stage={stage}, row {y}: {:?}", &data.bytes().unwrap()[row..row + 16])));
                }
            }
            data.unmap().map_err(js)?;
            context.copy_texture_2d(renderer, &stage_color, &color).map_err(js)?;
            let result = context.map_texture_2d(renderer, &stage_color, 0, 0, MapMode::Read).await.map_err(js)?;
            for y in 0..height {
                let row = (y * result.row_pitch()) as usize;
                if &result.bytes().unwrap()[row..row + 16] != [[0, 255, 0, 255]; 4].as_flattened() {
                    return Err(js(format!("Fenced pixel color output, opaque={opaque}, stage={stage}, row {y}: {:?}", &result.bytes().unwrap()[row..row + 16])));
                }
            }
            result.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_d3d11_pixel_uav(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, RasterizerDesc, Texture2DDesc, TextureBind, TextureData,
                TextureUsage, UavCounter,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, SignedRect, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::dxbc::ResourceStage,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(98)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let device = if ringdx::graphics::Renderer::supports_counted_occlusion(renderer) {
            Device::new(adapter, renderer)
        } else {
            Device::new(adapter, &CountedOcclusionProbe(renderer))
        };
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
        let stage_buf = device.create_buffer(
            BufferDesc {byte_width: 64, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read)},
            None,
        ).map_err(js)?;
        let many = device.create_pixel_shader(&modern_shader_bytes::pixel_buffer_arena_shader()).map_err(js)?;
        let buffer_desc = BufferDesc {byte_width: 64, bind: BufferBind::SHADER_RESOURCE | BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default};
        let guarded = [777u32; 16];
        let make_buffer = |layout| device.create_storage_buffer(buffer_desc, layout, Some(bytemuck::bytes_of(&guarded)));
        let input = make_buffer(BufferLayout::Raw).map_err(js)?;
        let input_srv = device.create_buffer_shader_resource_view(&input, 4..8).map_err(js)?;
        let input_uav = device.create_buffer_unordered_access_view(&input, 4..8).map_err(js)?;
        let raw_view = || device.create_buffer_unordered_access_view(&make_buffer(BufferLayout::Raw)?, 4..8);
        let first = raw_view().map_err(js)?;
        let structured = make_buffer(BufferLayout::Structured {stride: 4}).map_err(js)?;
        let append = device.create_buffer_unordered_access_view_with_counter(&structured, 1..5, UavCounter::Append).map_err(js)?;
        let typed = device.create_buffer(buffer_desc, Some(bytemuck::bytes_of(&guarded))).map_err(js)?;
        let wide = device.create_typed_buffer_unordered_access_view(&typed, TypedFormat::Rgba32Uint, 1..3).map_err(js)?;
        let fourth = raw_view().map_err(js)?;
        let fifth = raw_view().map_err(js)?;
        let slots = [&first, &append, &wide, &fourth, &fifth];
        let views = std::array::from_fn::<_, 5, _>(|index| OutputUavSlot {
            view: Some(OutputUav::Buffer(slots[index])),
            initial_count: if index == 1 {1} else {u32::MAX},
        });
        context.clear_unordered_access_view_uint(renderer, &input_uav, [7, 0, 0, 0]).map_err(js)?;
        context.set_stage_buffer_resource(ResourceStage::Pixel, 7, Some(&input_srv)).map_err(js)?;
        context.set_pixel_shader(Some(&many)).map_err(js)?;
        context.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &views))).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(|err| js(format!("native 5 UAV: {err:?}")))?;
        let query = device.create_occlusion_query().map_err(js)?;
        context.begin_occlusion_query(&query).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(|err| js(format!("counted 5 UAV: {err:?}")))?;
        context.clear_unordered_access_view_uint(renderer, &input_uav, [9, 0, 0, 0]).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(|err| js(format!("repeated counted 5 UAV: {err:?}")))?;
        context.end_occlusion_query(renderer, &query).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let count = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
        if count != Some(2) {
            return Err(js(format!("counted 5 UAV actual {count:?}")));
        }
        for (view, (start, values)) in slots.into_iter().zip([
            (4, &[800u32][..]), (2, &[7, 7, 9]), (8, &[9, 16, 2, 23]), (5, &[9]), (6, &[9]),
        ]) {
            let mut expected = guarded;
            expected[start..start + values.len()].copy_from_slice(values);
            context.copy_buffer_with_renderer(renderer, &stage_buf, &view.resource()).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Pixel buffer arena corrupted view output or guard: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        let count = make_buffer(BufferLayout::Raw).map_err(js)?;
        context.copy_structure_count(renderer, &count, 12, &append).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &count).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        let mut expected = guarded;
        expected[3] = 4;
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js("Pixel buffer arena did not write back the hidden append counter"));
        }
        map.unmap().map_err(js)?;
        let bytes = [0x5au8; 64];
        let narrow = device.create_buffer(buffer_desc, Some(&bytes)).map_err(js)?;
        let narrow_view = device.create_typed_buffer_unordered_access_view(&narrow, TypedFormat::R8Uint, 1..3).map_err(js)?;
        let mut narrow_views = views;
        narrow_views[2].view = Some(OutputUav::Buffer(&narrow_view));
        for counted in [false, true] {
            context.update_buffer(&narrow, &bytes).map_err(js)?;
            context.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &narrow_views))).map_err(js)?;
            if counted {
                context.begin_occlusion_query(&query).map_err(js)?;
            }
            context.draw(renderer, 3, 0).map_err(js)?;
            if counted {
                context.end_occlusion_query(renderer, &query).map_err(js)?;
            }
            context.copy_buffer_with_renderer(renderer, &stage_buf, &narrow).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            let mut expected = bytes;
            expected[2] = 9;
            if map.bytes().unwrap() != expected {
                return Err(js(format!("Pixel narrow Buffer UAV counted={counted}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            if counted && observe_query(renderer, || context.get_occlusion_query_data(&query)).await? != Some(1) {
                return Err(js("Packed pixel Buffer UAV lost its passing sample"));
            }
        }
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        context.set_stage_buffer_resource(ResourceStage::Pixel, 7, None).map_err(js)?;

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
            if observe_query(renderer, || context.get_occlusion_predicate_data(&predicate)).await? != Some(visible)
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
        let masked_query = device.create_occlusion_query().map_err(js)?;
        context.begin_occlusion_query(&masked_query).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.end_occlusion_query(renderer, &masked_query).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &memory).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        expected[5] = 33;
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Masked RTV-less draw lost its viewport/scissor UAV writes: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        if observe_query(renderer, || context.get_occlusion_query_data(&masked_query)).await? != Some(0) {
            return Err(js("Masked RTV-less UAV draw counted an occlusion sample"));
        }

        let args = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&args, 0..1).map_err(js)?;
        let producer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3))
            .map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED).map(|count| count.as_f64().unwrap());
        for (origin, extent, clip, pixels) in [
            (1., 3., 1, 9),
            (0.75, 3.75, 1, 9),
            (-0.25, 3.75, 0, 9),
            (0.75, 3.75, 3, 1),
        ] {
            context
                .set_viewport(Some(Viewport {
                    x: origin, y: origin, width: extent, height: extent, near: 0., far: 1.,
                }))
                .map_err(js)?;
            context.set_scissor_rect(Some(SignedRect::new(clip, clip, 5, 5))).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            let requested = map_count()?;
            context.draw_instanced_indirect_with_readback(renderer, &args, 0).await.map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != reads || map_count()? != requested {
                return Err(js("RTV-less fractional viewport mapped opaque draw arguments"));
            }
            context.copy_buffer_with_renderer(renderer, &stage_buf, &memory).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            expected[5] += 7 * pixels;
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("RTV-less viewport origin={origin}, extent={extent}, scissor={clip}: wanted {pixels} fragments, got {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            if renderer.statistics().readbacks != reads + 1 || map_count()? != requested + 1. {
                return Err(js("Explicit fractional viewport observation did not map once"));
            }
        }
        let structured = device.create_storage_buffer(
            BufferDesc {byte_width: 64, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default},
            BufferLayout::Structured {stride: 4}, None,
        ).map_err(js)?;
        let append_view = device.create_buffer_unordered_access_view_with_counter(
            &structured, 1..7, UavCounter::Append,
        ).map_err(js)?;
        let append = device.create_pixel_shader(&modern_shader_bytes::pixel_buffer_counter_shader(false)).map_err(js)?;
        let consume = device.create_pixel_shader(&modern_shader_bytes::pixel_buffer_counter_shader(true)).map_err(js)?;
        context.set_rasterizer_state(None).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_blend_state(None, None, u32::MAX).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 1., height: 1., near: 0., far: 1.})).map_err(js)?;
        for (pixel, target, initial, offset) in [
            (&append, Some(&rtv), 2, 0),
            (&consume, None, u32::MAX, 4),
        ] {
            context.set_pixel_shader(Some(pixel)).map_err(js)?;
            let targets = [target];
            context.set_output_merger(
                Some((&targets[..usize::from(target.is_some())], None)),
                Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&append_view)), initial_count: initial}])),
            ).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_structure_count(renderer, &stage_buf, offset, &append_view).map_err(js)?;
        }
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap()[..8] != *bytemuck::bytes_of(&[3u32, 2]) {
            return Err(js(format!("Native append and targetless consume counts differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &structured).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        let mut words = [0u32; 16];
        words[1] = 0x1234_5678;
        words[3] = 0x1234_5678;
        if map.bytes().unwrap() != bytemuck::bytes_of(&words) {
            return Err(js(format!("Pixel append/consume structured data differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let typed_readback = device.create_storage_buffer(
            BufferDesc {byte_width: 64, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default},
            BufferLayout::Structured {stride: 16}, None,
        ).map_err(js)?;
        let typed_result = device.create_buffer_unordered_access_view(&typed_readback, 0..4).map_err(js)?;
        let raw_readback = make_buffer(BufferLayout::Raw).map_err(js)?;
        let raw_result = device.create_buffer_unordered_access_view(&raw_readback, 4..8).map_err(js)?;
        for (array, target, written, changed_layer) in [
            (false, Some(&rtv), 99u32, 0u32),
            (true, None, 7u32, 2u32),
        ] {
            let typed_desc = Texture2DDesc {
                width: 2, height: 1, mip_levels: 1,
                format: PixelFormat::Typed(TypedFormat::R32Uint),
                bind: TextureBind::UNORDERED_ACCESS,
                usage: TextureUsage::Default,
            };
            let create = |desc, data| {
                if array {device.create_texture_2d_array(desc, 3, data)}
                else {device.create_texture_2d(desc, data)}
            };
            let guard = [0xabc1_2345u32, 0];
            let data = [TextureData { bytes: bytemuck::bytes_of(&guard), row_pitch: 8 }; 3];
            let texture = create(typed_desc, Some(&data[..if array { 3 } else { 1 }])).map_err(js)?;
            let staging = create(Texture2DDesc {
                bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..typed_desc
            }, None).map_err(js)?;
            let view = device.create_texture_unordered_access_view_at_layers(
                &texture, 0, if array {1..3} else {0..1}
            ).map_err(js)?;
            let shader = device.create_pixel_shader(&modern_shader_bytes::pixel_typed_texture_uav_shader(array)).map_err(js)?;
            context.set_pixel_shader(Some(&shader)).map_err(js)?;
            let targets = [target];
            context.set_output_merger(
                Some((&targets[..usize::from(target.is_some())], None)),
                Some((1, &[
                    OutputUavSlot {view: Some(OutputUav::Buffer(&typed_result)), initial_count: u32::MAX},
                    OutputUavSlot {view: Some(OutputUav::Buffer(&raw_result)), initial_count: u32::MAX},
                    OutputUavSlot {view: Some(OutputUav::Texture(&view)), initial_count: u32::MAX},
                ])),
            ).map_err(js)?;
            let count = array.then(|| device.create_occlusion_query()).transpose().map_err(js)?;
            if let Some(query) = &count {
                context.begin_occlusion_query(query).map_err(js)?;
            }
            context.draw(renderer, 3, 0).map_err(js)?;
            if let Some(query) = &count {
                context.end_occlusion_query(renderer, query).map_err(js)?;
            }
            context.copy_buffer_with_renderer(renderer, &stage_buf, &typed_readback).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            if &map.bytes().unwrap()[..16] != bytemuck::bytes_of(&[written, 0, 0, 1u32]) {
                return Err(js(format!("Pixel typed UAV load disagreed with store/atomic: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &stage_buf, &raw_readback).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            let mut expected = guarded;
            expected[4] = written;
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js("Mixed pixel texture UAV and structured/raw views lost data or shifted the raw range"));
            }
            map.unmap().map_err(js)?;
            if let Some(query) = &count
                && observe_query(renderer, || context.get_occlusion_query_data(query)).await? != Some(1)
            {
                return Err(js("Targetless mixed texture UAV and raw/structured output lost a passing sample"));
            }
            context.copy_texture_2d(renderer, &staging, &texture).map_err(js)?;
            for layer in 0..texture.array_size() {
                let map = context.map_texture_2d(renderer, &staging, 0, layer, MapMode::Read).await.map_err(js)?;
                let expected = if layer == changed_layer {written} else {0};
                if &map.bytes().unwrap()[..8] != bytemuck::bytes_of(&[guard[0], expected]) {
                    return Err(js(format!("Pixel typed UAV mutated wrong texel or slice {layer}: {:?}", map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            context.set_output_merger(
                Some((&targets[..usize::from(target.is_some())], None)),
                Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&typed_result)), initial_count: u32::MAX}])),
            ).map_err(js)?;
            context.draw(renderer, 3, 0).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &stage_buf, &typed_readback).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..16] != [0; 16] {
                return Err(js(format!("Unbinding a pixel texture UAV left its cached view active: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        let packed_desc = Texture2DDesc {
            width: 3, format: PixelFormat::Typed(TypedFormat::R8Uint),
            bind: TextureBind::UNORDERED_ACCESS, ..desc
        };
        let texture = device.create_texture_2d(packed_desc, Some(&[TextureData {
            bytes: &[37, 19, 199], row_pitch: 3,
        }])).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..packed_desc
        }, None).map_err(js)?;
        let uav = device.create_texture_unordered_access_view(&texture, 0).map_err(js)?;
        context.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &[OutputUavSlot {
            view: Some(OutputUav::Texture(&uav)), initial_count: u32::MAX,
        }]))).map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        for (counted, value, expected) in [(false, 999, 255), (true, 17, 17)] {
            let shader = device.create_pixel_shader(&modern_shader_bytes::pixel_store_narrow_texture(value)).map_err(js)?;
            context.set_pixel_shader(Some(&shader)).map_err(js)?;
            if counted { context.begin_occlusion_query(&query).map_err(js)?; }
            context.draw(renderer, 3, 0).map_err(|error| js(format!("Packed pixel UAV counted={counted}: {error:?}")))?;
            if counted { context.end_occlusion_query(renderer, &query).map_err(js)?; }
            context.copy_texture_2d(renderer, &staging, &texture).map_err(js)?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..3] != [37, expected, 199] {
                return Err(js(format!("Packed pixel UAV counted={counted}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
            if counted && observe_query(renderer, || context.get_occlusion_query_data(&query)).await? != Some(1) {
                return Err(js("Packed pixel UAV omitted passing sample"));
            }
        }
        let plain_desc = BufferDesc {
            byte_width: 64,
            bind: BufferBind::SHADER_RESOURCE | BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let typed_src = device.create_buffer(
            plain_desc, Some(bytemuck::bytes_of(&[11u32, 22, 33, 44, 55, 66, 77, 88, 0, 0, 0, 0, 0, 0, 0, 0])),
        ).map_err(js)?;
        let typed_dst = device.create_buffer(plain_desc, Some(bytemuck::bytes_of(&[77u32; 16]))).map_err(js)?;
        let srv = device.create_typed_buffer_shader_resource_view(&typed_src, TypedFormat::R32Uint, 1..3).map_err(js)?;
        let uav = device.create_typed_buffer_unordered_access_view(&typed_dst, TypedFormat::R32Uint, 3..5).map_err(js)?;
        let compute = device.create_compute_shader(&modern_shader_bytes::compute_typed_buffer_shader()).map_err(js)?;
        context.set_compute_shader(Some(&compute)).map_err(js)?;
        context.set_compute_shader_resource(4, Some(&srv)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&uav)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::pixel_typed_buffer_atomic_shader()).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_output_merger(
            Some((&[Some(&rtv)], None)),
            Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&uav)), initial_count: u32::MAX}])),
        ).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &typed_dst).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        let mut words = [77u32; 16];
        words[3..5].copy_from_slice(&[1, 40]);
        if map.bytes().unwrap() != bytemuck::bytes_of(&words) {
            return Err(js(format!("Typed buffer SRV load, UAV store or pixel atomic differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let cs_wide_src = device.create_buffer(plain_desc, Some(bytemuck::bytes_of(&[
            [0u32; 4], [1, 2, 3, 4], [11, 22, 33, 44], [99; 4],
        ]))).map_err(js)?;
        let cs_wide_dst = device.create_buffer(plain_desc, Some(bytemuck::bytes_of(&[77u32; 16]))).map_err(js)?;
        let wide_srv = device.create_typed_buffer_shader_resource_view(
            &cs_wide_src, TypedFormat::Rgba32Uint, 1..3,
        ).map_err(js)?;
        let wide_uav = device.create_typed_buffer_unordered_access_view(
            &cs_wide_dst, TypedFormat::Rgba32Uint, 1..3,
        ).map_err(js)?;
        context.clear_unordered_access_view_uint(renderer, &wide_uav, [9, 8, 7, 6]).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &stage_buf, &cs_wide_dst).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        let clear = [[77u32; 4], [9, 8, 7, 6], [9, 8, 7, 6], [77; 4]];
        if map.bytes().unwrap() != bytemuck::bytes_of(&clear) {
            return Err(js(format!("Four-lane UAV clear changed the pattern or guard elements: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        context.set_compute_shader_resource(4, Some(&wide_srv)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&wide_uav)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_output_merger(
            Some((&[Some(&rtv)], None)),
            Some((1, &[OutputUavSlot {view: Some(OutputUav::Buffer(&wide_uav)), initial_count: u32::MAX}])),
        ).map_err(js)?;
        if context.draw(renderer, 3, 0) != Err(ringdx::direct3d11::Error::INVALID_CALL) {
            return Err(js("Pixel atomic accepted four-lane storage"));
        }
        context.copy_buffer_with_renderer(renderer, &stage_buf, &cs_wide_dst).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &stage_buf, MapMode::Read).await.map_err(js)?;
        let after_shader = [[77u32; 4], [0; 4], [11, 22, 33, 44], [77; 4]];
        if map.bytes().unwrap() != bytemuck::bytes_of(&after_shader) {
            return Err(js(format!("Four-lane buffer load, store, or bound OOB differed: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;

        for (format, (vertex, pixel)) in [
            (Some(TypedFormat::R32Float), modern_shader_bytes::typed_buffer_raster_shaders()),
            (Some(TypedFormat::R16Float), modern_shader_bytes::typed_buffer_raster_shaders()),
            (Some(TypedFormat::R8Unorm), modern_shader_bytes::typed_buffer_raster_shaders()),
            (None, modern_shader_bytes::raw_structured_raster_shaders()),
        ] {
            let raw_structured = format.is_none();
            let vertex = device.create_vertex_shader(&vertex).map_err(js)?;
            let pixel = device.create_pixel_shader(&pixel).map_err(js)?;
            context.set_vertex_shader(Some(&vertex)).map_err(js)?;
            context.set_pixel_shader(Some(&pixel)).map_err(js)?;
            let make_srv = |layout: BufferLayout, bytes: &[u8]| {
                let desc = BufferDesc {
                    byte_width: bytes.len() as u32,
                    bind: BufferBind::SHADER_RESOURCE | BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                };
                if let Some(format) = format {
                    let storage = device.create_buffer(desc, Some(bytes)).map_err(js)?;
                    device.create_typed_buffer_shader_resource_view(&storage, format, 1..3).map_err(js)
                } else {
                    let storage = device.create_storage_buffer(desc, layout, Some(bytes)).map_err(js)?;
                    let range = if layout == BufferLayout::Raw { 4..6 } else { 1..3 };
                    device.create_buffer_shader_resource_view(&storage, range).map_err(js)
                }
            };
            let (vs_bytes, ps_bytes) = match format {
                None => (
                    bytemuck::cast_slice(&[7f32, 8., 9., 7., 0., 0.25, 9., 9.]),
                    bytemuck::cast_slice(&[7f32, 9., 0., 3., 0., 0.5, 8., 9.]),
                ),
                Some(TypedFormat::R16Float) => (
                    bytemuck::cast_slice(&[0x3c00u16, 0, 0x3400, 0x4000]),
                    bytemuck::cast_slice(&[0x3c00u16, 0, 0x3800, 0x4000]),
                ),
                Some(TypedFormat::R8Unorm) => (&[147, 0, 64, 164][..], &[163, 0, 128, 156][..]),
                _ => (
                    bytemuck::cast_slice(&[7f32, 0., 0.25, 9.]),
                    bytemuck::cast_slice(&[7f32, 0., 0.5, 9.]),
                ),
            };
            let vs_data = make_srv(BufferLayout::Raw, vs_bytes)?;
            let ps_data = make_srv(BufferLayout::Structured {stride: 8}, ps_bytes)?;
            context.set_stage_buffer_resource(ResourceStage::Pixel, 0, Some(&ps_data)).map_err(js)?;
            for (msaa, vertex, red) in [
                (false, Some(&vs_data), 64u8),
                (true, Some(&vs_data), 64),
                (true, None, 0),
            ] {
                let view = if msaa { &multisample_rtv } else { &rtv };
                context.set_render_target(Some(view)).map_err(js)?;
                context.set_stage_buffer_resource(ResourceStage::Vertex, 0, vertex).map_err(js)?;
                context.clear_render_target_view(renderer, view, [0., 0., 1., 1.]).map_err(js)?;
                context.draw(renderer, 3, 0).map_err(js)?;
                if msaa {
                    context.resolve_texture_2d(renderer, (&target, 0, 0), (&multisample, 0, 0)).map_err(js)?;
                }
                context.copy_texture_2d(renderer, &stage_tex, &target).map_err(js)?;
                let map = context.map_texture_2d(renderer, &stage_tex, 0, 0, MapMode::Read).await.map_err(js)?;
                if map.bytes().unwrap()[..4] != [red, 128, 0, 255] {
                    return Err(js(format!("VS/PS buffer t0, format={format:?}, 8x={msaa}, VS bound {}: {:?}", vertex.is_some(), map.bytes())));
                }
                map.unmap().map_err(js)?;
            }
            if format.is_some_and(|format| format != TypedFormat::R32Float) {
                continue;
            }
            let view = if raw_structured {
                device.create_buffer_unordered_access_view(&vs_data.resource(), 4..5)
            } else {
                device.create_typed_buffer_unordered_access_view(&vs_data.resource(), TypedFormat::R32Float, 1..2)
            }.map_err(js)?;
            context.set_stage_buffer_resource(ResourceStage::Vertex, 0, Some(&vs_data)).map_err(js)?;
            context.set_output_merger(None, Some((1, &[OutputUavSlot {
                view: Some(OutputUav::Buffer(&view)), initial_count: u32::MAX,
            }]))).map_err(js)?;
            if context.stage_buffer_resource(ResourceStage::Vertex, 0).is_some()
                || context.stage_buffer_resource(ResourceStage::Pixel, 0).is_none()
            {
                return Err(js("Binding a buffer output did not evict just its aliased SRV"));
            }
            context.set_stage_buffer_resource(ResourceStage::Vertex, 0, Some(&vs_data)).map_err(js)?;
            if context.stage_buffer_resource(ResourceStage::Vertex, 0).is_some() {
                return Err(js("Buffer SRV displaced an aliased output"));
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_opaque_layered_pixel_fences(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(289)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertices = [
            [0f32, 0., 0.5, 0., 0., 0., 1.],
            [0., 0., 0.5, 0., 0., 0., 0.],
        ];
        let vertex = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        let vs = device
            .create_vertex_shader(&modern_shader_bytes::geometry_vertex_shader())
            .map_err(js)?;
        let input = device
            .create_input_layout(
                &[
                    InputElement {
                        semantic: "POSITION",
                        semantic_index: 0,
                        format: VertexFormat::Float3,
                        slot: 0,
                        offset: 0,
                        per_instance: false,
                    },
                    InputElement {
                        semantic: "COLOR",
                        semantic_index: 0,
                        format: VertexFormat::Float4,
                        slot: 0,
                        offset: 12,
                        per_instance: false,
                    },
                ],
                &vs,
            )
            .map_err(js)?;
        let gs = device
            .create_geometry_shader(&modern_shader_bytes::geometry_render_target_index_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::layered_fenced_pixel_uav_shader())
            .map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&vertex), 28, 0)
            .map_err(js)?;
        context.set_geometry_shader(Some(&gs)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_topology(Some(Assembly::Points)).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 1.,
                height: 1.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;

        let buffer = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                Some(bytemuck::bytes_of(&[0u32; 2])),
            )
            .map_err(js)?;
        let raw = device
            .create_buffer_unordered_access_view(&buffer, 0..2)
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let color_desc = Texture2DDesc {
            width: 1,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let color = device
            .create_texture_2d_array(color_desc, 3, None)
            .map_err(js)?;
        let target = device
            .create_render_target_view_at_layers(&color, 0, 1..3)
            .map_err(js)?;
        let color_stage = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..color_desc
                },
                None,
            )
            .map_err(js)?;
        let typed_desc = Texture2DDesc {
            width: 2,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            ..color_desc
        };
        let typed = device.create_texture_2d(typed_desc, None).map_err(js)?;
        let typed_view = device
            .create_texture_unordered_access_view(&typed, 0)
            .map_err(js)?;
        let typed_stage = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..typed_desc
                },
                None,
            )
            .map_err(js)?;
        context
            .set_output_merger(
                Some((&[Some(&target)], None)),
                Some((
                    1,
                    &[
                        OutputUavSlot {
                            view: Some(OutputUav::Buffer(&raw)),
                            initial_count: u32::MAX,
                        },
                        OutputUavSlot {
                            view: Some(OutputUav::Texture(&typed_view)),
                            initial_count: u32::MAX,
                        },
                    ],
                )),
            )
            .map_err(js)?;
        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let count = device
            .create_buffer_unordered_access_view(&packet, 0..1)
            .map_err(js)?;
        let producer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(2))
            .map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&count))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;

        let map_count = || {
            maps.call0(&JsValue::UNDEFINED)
                .map(|count| count.as_f64().unwrap())
        };
        let requested = map_count()?;
        let reads = renderer.statistics().readbacks;
        context
            .draw_instanced_indirect_with_readback(renderer, &packet, 0)
            .await
            .map_err(|err| js(format!("Layered fenced pixel draw: {err:?}")))?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != reads || map_count()? != requested {
            return Err(js(
                "Layered pixel fence mapped opaque arguments or UAV data",
            ));
        }
        context
            .copy_buffer_with_renderer(renderer, &staging, &buffer)
            .map_err(js)?;
        let mapped = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        if mapped.bytes().unwrap() != bytemuck::bytes_of(&[2u32, 35]) {
            return Err(js(format!(
                "Layered pixel fence missed an arrival or publication: {:?}",
                mapped.bytes()
            )));
        }
        mapped.unmap().map_err(js)?;
        context
            .copy_texture_2d(renderer, &typed_stage, &typed)
            .map_err(js)?;
        let mapped = context
            .map_texture_2d(renderer, &typed_stage, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if mapped.bytes().unwrap()[..8] != *bytemuck::bytes_of(&[17u32, 18]) {
            return Err(js(format!(
                "Layered pixel fence missed typed writes: {:?}",
                mapped.bytes()
            )));
        }
        mapped.unmap().map_err(js)?;
        for (layer, expected) in [[0; 4], [0, 255, 0, 255], [0, 255, 0, 255]]
            .into_iter()
            .enumerate()
        {
            context
                .copy_texture_region_at_layer(
                    renderer,
                    (&color_stage, 0, 0, [0, 0]),
                    (&color, 0, layer as u32, None),
                )
                .map_err(js)?;
            let mapped = context
                .map_texture_2d(renderer, &color_stage, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if mapped.bytes().unwrap()[..4] != expected {
                return Err(js(format!(
                    "Layered pixel fence misrouted color layer {layer}: {:?}",
                    mapped.bytes()
                )));
            }
            mapped.unmap().map_err(js)?;
        }
        if renderer.statistics().readbacks != reads + 5 || map_count()? != requested + 5. {
            return Err(js(
                "Explicit layered pixel observations did not map exactly once per resource",
            ));
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_wide_raw_pixel_uavs(
        &mut self,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, FeatureLevel,
                InputElement, MapMode, OutputUav, OutputUavSlot,
                creation::{DeviceOutputs, DeviceRequest, create_device},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(289)]).map_err(js)?;
        let created = create_device(
            &factory,
            renderer,
            DeviceRequest {
                feature_levels: Some(&[0xb000]),
                ..DeviceRequest::default()
            },
            DeviceOutputs {
                device: true,
                immediate_context: true,
            },
        )
        .map_err(js)?;
        if created.feature_level != FeatureLevel::Level11_0 {
            return Err(js("Wide pixel UAV test did not create a FL11_0 device"));
        }
        let device = created.device.unwrap();
        let context = device.immediate_context();
        let vs = device
            .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
            .map_err(js)?;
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
        let vertices = [
            [-1.0f32, 1., 0.5, 1.],
            [3., 1., 0.5, 1.],
            [-1., -3., 0.5, 1.],
        ];
        let vertex = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&vertex), 16, 0)
            .map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 1.,
                height: 1.,
                near: 0.,
                far: 1.,
            }))
            .map_err(js)?;
        let ps = device
            .create_pixel_shader(&modern_shader_bytes::eight_pixel_raw_atomic_views(false, false))
            .map_err(js)?;
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let count = device
            .create_buffer_unordered_access_view(&packet, 0..1)
            .map_err(js)?;
        let producer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3))
            .map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&count))
            .map_err(js)?;
        let occlusion = device.create_occlusion_query().map_err(js)?;
        let statistics = device.create_pipeline_statistics_query().map_err(js)?;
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
        let create_uav = |byte_width| {
            let buffer = device
                .create_storage_buffer(
                    BufferDesc {
                        byte_width,
                        bind: BufferBind::UNORDERED_ACCESS,
                        usage: BufferUsage::Default,
                    },
                    BufferLayout::Raw,
                    None,
                )
                .map_err(js)?;
            let view = device
                .create_buffer_unordered_access_view(&buffer, 0..byte_width / 4)
                .map_err(js)?;
            Ok::<_, JsValue>((buffer, view))
        };
        let small = (0..8)
            .map(|_| create_uav(16))
            .collect::<Result<Vec<_>, _>>()?;
        let map_count = || {
            maps.call0(&JsValue::UNDEFINED)
                .map(|count| count.as_f64().unwrap())
        };
        for width in [16, 1 << 30] {
            let wide = (width > 16).then(|| create_uav(width)).transpose()?;
            let output = |slot: usize| {
                if slot == 0 {
                    wide.as_ref().unwrap_or(&small[slot])
                } else {
                    &small[slot]
                }
            };
            let views = std::array::from_fn::<_, 8, _>(|slot| OutputUavSlot {
                view: Some(OutputUav::Buffer(&output(slot).1)),
                initial_count: u32::MAX,
            });
            context
                .set_output_merger(Some((&[], None)), Some((0, &views)))
                .map_err(js)?;
            let requested = map_count()?;
            let reads = renderer.statistics().readbacks;
            // Produce a three-vertex draw from a GPU-owned zero-count packet.
            if width == 16 {
                context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                context
                    .set_compute_unordered_access_view(0, None)
                    .map_err(js)?;
            }
            context.begin_occlusion_query(&occlusion).map_err(js)?;
            context.begin_pipeline_statistics(&statistics).map_err(js)?;
            context
                .draw_instanced_indirect_with_readback(renderer, &packet, 0)
                .await
                .map_err(|error| {
                    js(format!(
                        "Targetless RAW UAVs with a {width}-byte view: {error:?}"
                    ))
                })?;
            context
                .end_occlusion_query(renderer, &occlusion)
                .map_err(js)?;
            context
                .end_pipeline_statistics(renderer, &statistics)
                .map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if renderer.statistics().readbacks != reads || map_count()? != requested {
                return Err(js("Targetless RAW UAV draw mapped opaque data"));
            }
            let samples =
                observe_query(renderer, || context.get_occlusion_query_data(&occlusion)).await?;
            let stages =
                observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?;
            if samples != Some(1)
                || !stages.is_some_and(|stats| {
                    stats.ia_vertices == 3 && stats.ia_primitives == 1 && stats.ps_invocations == 1
                })
            {
                return Err(js(format!(
                    "Targetless RAW UAV queries for {width}: {samples:?}, {stages:?}"
                )));
            }
            let explicit_maps = map_count()?;
            for slot in 0..8 {
                context
                    .copy_buffer_region_with_renderer(
                        renderer,
                        &staging,
                        slot as u32 * 4,
                        &output(slot).0,
                        4..8,
                    )
                    .map_err(js)?;
            }
            let mapped = context
                .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
                .await
                .map_err(js)?;
            let expected =
                std::array::from_fn::<_, 8, _>(
                    |slot| {
                        if width > 16 && slot != 0 { 14u32 } else { 7 }
                    },
                );
            if mapped.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!(
                    "Targetless RAW UAV results for {width}: {:?}",
                    mapped.bytes()
                )));
            }
            mapped.unmap().map_err(js)?;
            if renderer.statistics().readbacks != reads + 1 || map_count()? != explicit_maps + 1. {
                return Err(js("Explicit RAW UAV observation did not map exactly once"));
            }
        }
        Ok(())
    }

    pub async fn verify_opaque_color_depth_and_uavs(
        &mut self, attributes: bool, first_buffer_size: u32, maps: &js_sys::Function, shared: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, DepthStencilDesc,
                FeatureLevel, InputElement, MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureUsage,
                creation::{DeviceOutputs, DeviceRequest, create_device},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(290)]).map_err(js)?;
        let request = DeviceRequest { feature_levels: Some(&[0xb000]), ..DeviceRequest::default() };
        let outputs = DeviceOutputs { device: true, immediate_context: true };
        let created = create_device(&factory, renderer, request, outputs).map_err(|error| js(format!("CreateDevice: {error:?}")))?;
        if created.feature_level != FeatureLevel::Level11_0 {
            return Err(js("Expected qualified 11_0 device"));
        }
        let device = created.device.unwrap();
        let context = created.immediate_context.unwrap();
        let vertex_code = if attributes {
            modern_shader_bytes::position_only_vertex_shader()
        } else {
            modern_shader_bytes::terminal_vertex_id_patch_input(0)
        };
        let vertex_shader = device.create_vertex_shader(&vertex_code).map_err(js)?;
        context.set_vertex_shader(Some(&vertex_shader)).map_err(js)?;
        if attributes {
            let input = device.create_input_layout(&[InputElement {
                semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4, slot: 0, offset: 0, per_instance: false,
            }], &vertex_shader).map_err(js)?;
            let vertices = [[-1.0f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
            let vertex = device.create_buffer(BufferDesc {
                byte_width: 48, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
            }, Some(bytemuck::bytes_of(&vertices))).map_err(js)?;
            context.set_input_layout(Some(&input)).map_err(js)?;
            context.set_vertex_buffer(0, Some(&vertex), 16, 0).map_err(js)?;
        }
        let pixel = device.create_pixel_shader(&modern_shader_bytes::color_and_seven_raw_atomic_views()).map_err(|error| js(format!("shader: {error:?}")))?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        let (x, y, extent) = if attributes { (0., 0., 1.) } else { (-0.25, -0.75, 2.) };
        context.set_viewport(Some(Viewport { x, y, width: extent, height: extent, near: 0., far: 1. })).map_err(js)?;
        let desc = Texture2DDesc { width: 1, height: 1, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let color = device.create_texture_2d(desc, None).map_err(|error| js(format!("CreateColor: {error:?}")))?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let depth_desc = Texture2DDesc { format: PixelFormat::Z32Float, bind: TextureBind::DEPTH_STENCIL, ..desc };
        let depth = device.create_texture_2d(depth_desc, None).map_err(|error| js(format!("CreateDepth: {error:?}")))?;
        let depth_target = device.create_depth_stencil_view(&depth, 0).map_err(|error| js(format!("depth view: {error:?}")))?;
        let depth_state = device.create_depth_stencil_state(DepthStencilDesc::default()).map_err(js)?;
        context.set_depth_stencil_state(Some(&depth_state), 0).map_err(js)?;
        context.clear_render_target_view(renderer, &target, [0., 0., 1., 1.]).map_err(js)?;
        context.clear_depth_stencil_view(renderer, &depth_target, Some(1.), None).map_err(js)?;
        let app = device.create_indirect_buffer(BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0]))).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&app, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let mut outputs = Vec::new();
        for index in 0..7 {
            let bytes = if index == 0 { first_buffer_size } else { 16 };
            let output = device.create_storage_buffer(BufferDesc {
                byte_width: bytes, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, BufferLayout::Raw, None).map_err(js)?;
            let view = device.create_buffer_unordered_access_view(&output, 0..bytes / 4).map_err(js)?;
            outputs.push((output, view));
        }
        let views: Vec<_> = outputs.iter().map(|(_, view)| OutputUavSlot {
            view: Some(OutputUav::Buffer(view)), initial_count: u32::MAX,
        }).collect();
        context.set_output_merger(Some((&[Some(&target)], Some(&depth_target))), Some((1, &views))).map_err(|error| js(format!("bind RTV/DSV/UAV: {error:?}")))?;
        let first_query = device.create_occlusion_query().map_err(js)?;
        context.begin_occlusion_query(&first_query).map_err(js)?;
        let before = maps.call0(&JsValue::UNDEFINED)?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect_with_readback(renderer, &app, 0).await.map_err(|error| js(format!("opaque draw: {error:?}")))?;
        context.end_occlusion_query(renderer, &first_query).map_err(|error| js(format!("first query end: {error:?}")))?;
        renderer.wait().await.map_err(|error| js(format!("opaque draw completion: {error:?}")))?;
        if shared.call0(&JsValue::UNDEFINED)?.as_f64() != Some(1.) {
            return Err(js("The draw did not select the shared attachment representation"));
        }
        if renderer.statistics().readbacks != reads || maps.call0(&JsValue::UNDEFINED)? != before {
            return Err(js("Color and depth with seven UAVs mapped indirect state"));
        }
        if observe_query(renderer, || context.get_occlusion_query_data(&first_query)).await? != Some(1) {
            return Err(js("The shared attachment draw did not produce one covered sample"));
        }
        context.set_output_merger(Some((&[], None)), Some((1, &[OutputUavSlot {
            view: None, initial_count: u32::MAX,
        }; 7]))).map_err(js)?;
        let red = device.create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([1., 0., 0., 1.])).map_err(js)?;
        context.set_pixel_shader(Some(&red)).map_err(js)?;
        context.set_render_targets(Some(&target), Some(&depth_target)).map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        context.begin_occlusion_query(&query).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context.end_occlusion_query(renderer, &query).map_err(js)?;
        if observe_query(renderer, || context.get_occlusion_query_data(&query)).await? != Some(0) {
            return Err(js("The shared depth write did not occlude the second draw"));
        }
        let staging = device.create_texture_2d(Texture2DDesc { bind: TextureBind(0),
            usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
        context.copy_texture_2d(renderer, &staging, &color).map_err(js)?;
        let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap()[..4] != [0, 255, 0, 255] {
            return Err(js(format!("Shared color/depth expected green, got {:?}", &map.bytes().unwrap()[..4])));
        }
        map.unmap().map_err(js)?;
        let staging = device.create_buffer(BufferDesc { byte_width: 4, bind: BufferBind(0),
            usage: BufferUsage::Staging(CpuAccess::Read) }, None).map_err(js)?;
        for (index, (output, _)) in outputs.iter().enumerate() {
            context.copy_buffer_region_with_renderer(renderer, &staging, 0, output, 4..8).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap() != (index as u32 + 1).to_le_bytes() {
                return Err(js(format!("Raw UAV {} received {:?}", index + 1, map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_dependent_typed_uav_graphics(
        &mut self,
        over_capacity: bool,
        float_exchange: bool,
        exercise_layer_reuse: bool,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                InputElement, MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind,
                TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, Rect, TypedFormat, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(312)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &CountedOcclusionProbe(renderer));
        let context = device.immediate_context();
        let color_desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let color = device.create_texture_2d(color_desc, None).map_err(js)?;
        let rtv = device.create_render_target_view(&color).map_err(js)?;
        // Three 341.375 MiB views exceed eight 128 MiB buffer bindings in aggregate.
        let (width, height) = if over_capacity { (8192, 5462) } else { (8, 8) };
        let typed_desc = Texture2DDesc {
            width,
            height,
            bind: TextureBind::UNORDERED_ACCESS | TextureBind::SHADER_RESOURCE,
            ..color_desc
        };
        let images = (0..3).map(|slot| device.create_texture_2d_array(Texture2DDesc {
            format: if slot == 2 && float_exchange { PixelFormat::Typed(TypedFormat::R32Float) } else { typed_desc.format },
            ..typed_desc
        }, 2, None))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        let views = images.iter().map(|image| device.create_texture_unordered_access_view(image, 0))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        let slots = views.iter().map(|view| OutputUavSlot {
            view: Some(OutputUav::Texture(view)), initial_count: u32::MAX,
        }).collect::<Vec<_>>();
        context.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &slots))).map_err(js)?;
        context.clear_render_target_view(renderer, &rtv, [99., 0., 0., 0.]).map_err(js)?;

        let vertex_shader = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
            .map_err(js)?;
        let input = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4,
            slot: 0, offset: 0, per_instance: false,
        }], &vertex_shader).map_err(js)?;
        let vertices = [[-1.0f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vertex = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&vertices))).map_err(js)?;
        let pixel_bytecode = modern_shader_bytes::dependent_typed_atomics_pixel_shader(height - 1, float_exchange);
        let pixel_shader = device.create_pixel_shader(&pixel_bytecode)
            .map_err(|error| js(format!("Dependent pixel atomic shader: {error:?}")))?;
        context.set_vertex_shader(Some(&vertex_shader)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertex), 16, 0).map_err(js)?;
        context.set_pixel_shader(Some(&pixel_shader)).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport {
            x: 0., y: 0., width: 2., height: 2., near: 0., far: 1.,
        })).map_err(js)?;

        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3))
            .map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        let gpu_maps = || maps.call0(&JsValue::UNDEFINED);
        let before_maps = gpu_maps()?;
        let before_reads = renderer.statistics().readbacks;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;

        let query = device.create_occlusion_query().map_err(js)?;
        context.begin_occlusion_query(&query).map_err(js)?;
        context.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Dependent typed UAV draw: {error:?}")))?;
        let empty = [OutputUavSlot { view: None, initial_count: u32::MAX }; 3];
        if exercise_layer_reuse {
            context.draw_instanced_indirect(renderer, &packet, 0).map_err(js)?;
            context.set_output_merger(Some((&[], None)), Some((1, &empty))).map_err(js)?;
            let replacement = device.create_texture_2d(Texture2DDesc {
                width: 1, height: 1, bind: TextureBind::SHADER_RESOURCE, ..typed_desc
            }, Some(&[TextureData { bytes: &101u32.to_le_bytes(), row_pitch: 4 }])).map_err(js)?;
            context.copy_texture_region_at_layer(renderer, (&images[0], 0, 1, [0, 0]),
                (&replacement, 0, 0, None)).map_err(js)?;
            context.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &slots))).map_err(js)?;
            let second_shader = device.create_pixel_shader(&pixel_bytecode).map_err(js)?;
            context.set_pixel_shader(Some(&second_shader)).map_err(js)?;
            context.draw_instanced_indirect(renderer, &packet, 0).map_err(js)?;
        }
        context.end_occlusion_query(renderer, &query).map_err(js)?;
        context.set_output_merger(Some((&[], None)), Some((1, &empty))).map_err(js)?;

        let result_desc = BufferDesc {
            byte_width: 44, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let result = device.create_storage_buffer(
            result_desc, BufferLayout::Structured { stride: 4 }, None,
        ).map_err(js)?;
        let result_view = device.create_buffer_unordered_access_view(&result, 0..11).map_err(js)?;
        let observer = device.create_compute_shader(&modern_shader_bytes::observe_dependent_typed_atomics(height - 1, float_exchange))
            .map_err(|error| js(format!("Dependent typed UAV observer: {error:?}")))?;
        let inputs = images.iter().chain(std::iter::once(&color))
            .map(|image| device.create_shader_resource_view(image, 0, 1))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        for (slot, resource) in inputs.iter().enumerate() {
            context.set_compute_texture_resource(slot as u32, Some(resource)).map_err(js)?;
        }
        context.set_compute_shader(Some(&observer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&result_view)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..result_desc
        }, None).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &result).map_err(js)?;
        let float_staging = if float_exchange {
            let staging = device.create_texture_2d(Texture2DDesc {
                width: 1, height: 1, format: PixelFormat::Typed(TypedFormat::R32Float),
                bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..typed_desc
            }, None).map_err(js)?;
            context.copy_texture_region_at_layer(renderer, (&staging, 0, 0, [0, 0]),
                (&images[2], 0, 1, Some(Rect { left: 0, top: height - 1, right: 1, bottom: height })))
                .map_err(js)?;
            Some(staging)
        } else {
            None
        };
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != before_reads || gpu_maps()? != before_maps {
            return Err(js("Dependent typed UAV producer, indirect draw, or GPU consumer read GPU state"));
        }

        let samples = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
        if samples != Some(if exercise_layer_reuse { 12 } else { 4 }) {
            return Err(js(format!("Dependent typed UAV draws counted the wrong number of samples: {samples:?}")));
        }
        let mapped = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let mut actual = mapped.bytes().unwrap().chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap())).collect::<Vec<_>>();
        // The four PS invocations may finish in any order.
        actual[7..].sort_unstable();
        let exact = if float_exchange {
            // An ordinary float texture load must still see NaNs. The UAV result
            // returned to the integer RTV and the byte copy below preserve payloads.
            actual[..3] == [4, 10, 10]
                && actual[3..5].iter().all(|bits| f32::from_bits(*bits).is_nan())
                && actual[5..] == [0, 0, 0, 0, 0x7fc1_2345, 0x7fc1_2345]
        } else if exercise_layer_reuse {
            actual == [105, 30, 30, 14, 14, 0, 0, 0, 0, 7, 7]
        } else {
            actual == [4, 10, 10, 14, 14, 0, 0, 0, 0, 7, 7]
        };
        if !exact {
            return Err(js(format!("Dependent typed atomics or untouched layer differed: {actual:?}")));
        }
        mapped.unmap().map_err(js)?;
        if let Some(staging) = float_staging {
            let pixels = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if pixels.bytes().unwrap()[..4] != 0x7fc1_2345u32.to_le_bytes() {
                return Err(js(format!("Float typed atomic changed the NaN bits: {:?}", pixels.bytes())));
            }
            pixels.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_typed_uav_pressure_pixel(&mut self, maps: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, Rect, TypedFormat, modern::Viewport, programmable::Assembly},
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(313)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 2, height: 1, mip_levels: 1, format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        };
        let color = device.create_texture_2d(Texture2DDesc {
            width: 1, bind: TextureBind::RENDER_TARGET, ..desc
        }, None).map_err(|error| js(format!("Mixed typed UAV render target: {error:?}")))?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let last_row = 5461;
        let mut images = Vec::new();
        // The three atomic arrays take nine 128 MiB buffer bindings. The four
        // ordinary UAVs consume the device's four storage texture bindings.
        for _ in 0..3 {
            images.push(device.create_texture_2d_array(Texture2DDesc {
                width: 8192, height: last_row + 1, ..desc
            }, 2, None).map_err(|error| js(format!("Mixed typed UAV array: {error:?}")))?);
        }
        for slot in 4..=7 {
            let initial = [10u32, 90 + slot];
            images.push(device.create_texture_2d(desc, Some(&[TextureData {
                bytes: bytemuck::bytes_of(&initial), row_pitch: 8,
            }])).map_err(|error| js(format!("Mixed typed UAV texture {slot}: {error:?}")))?);
        }
        let views = images.iter().map(|texture| device.create_texture_unordered_access_view(texture, 0))
            .collect::<Result<Vec<_>, _>>().map_err(|error| js(format!("Mixed typed UAV views: {error:?}")))?;
        let slots = views.iter().map(|view| OutputUavSlot {
            view: Some(OutputUav::Texture(view)), initial_count: u32::MAX,
        }).collect::<Vec<_>>();
        context.set_output_merger(Some((&[Some(&target)], None)), Some((1, &slots)))
            .map_err(|error| js(format!("Mixed typed UAV output state: {error:?}")))?;
        context.clear_render_target_view(renderer, &target, [99., 0., 0., 0.]).map_err(js)?;
        let vertex = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::typed_uav_pressure_pixel_shader(last_row))
            .map_err(|error| js(format!("Mixed typed UAV pixel shader: {error:?}")))?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: -0.25, y: -0.75, width: 2., height: 2., near: 0., far: 1. })).map_err(js)?;
        let packet = device.create_indirect_buffer(BufferDesc {
            byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, Some(BufferLayout::Structured { stride: 4 }), Some(bytemuck::bytes_of(&[99u32, 0, 1, 0, 0]))).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
        let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&produce)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED);
        let before_maps = map_count()?;
        let before_reads = renderer.statistics().readbacks;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        context.draw_instanced_indirect(renderer, &packet, 4)
            .map_err(|error| js(format!("Mixed typed UAV pixel draw: {error:?}")))?;

        let staging = device.create_texture_2d(Texture2DDesc {
            width: 15, bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        for (index, texture) in images.iter().enumerate() {
            let (layer, row) = if index < 3 { (1, last_row) } else { (0, 0) };
            context.copy_texture_region_at_layer(renderer, (&staging, 0, 0, [index as u32 * 2, 0]),
                (texture, 0, layer, Some(Rect { left: 0, top: row, right: 2, bottom: row + 1 })))
                .map_err(js)?;
        }
        context.copy_texture_region(renderer, (&staging, 0, [14, 0]), (&color, 0, None)).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != before_reads || map_count()? != before_maps {
            return Err(js("Mixed typed UAV pixel draw used an implicit readback"));
        }
        let observed = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        let expected = [1u32, 0, 2, 0, 3, 0, 14, 94, 15, 95, 16, 96, 17, 97, 0];
        if observed.bytes().unwrap()[..60] != *bytemuck::bytes_of(&expected) {
            return Err(js(format!("Mixed typed UAV pixel draw wrote {:?}", observed.bytes())));
        }
        observed.unmap().map_err(js)
    }

    pub async fn verify_opaque_shared_attachments_with_paged_pixel_srvs(
        &mut self,
        check_known_packet: bool,
        maps: &js_sys::Function,
        resources: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, DepthStencilDesc,
                Device, MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind,
                TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, Rect, TypedFormat, modern::Viewport, programmable::Assembly},
            shaders::{ShaderStage, dxbc::ResourceStage},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(306)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let device = Device::new(adapter, &CountedOcclusionProbe(renderer));
        let context = device.immediate_context();
        let desc = Texture2DDesc {
            width: 1, height: 1, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let color = device.create_texture_2d(desc, None).map_err(js)?;
        let rtv = device.create_render_target_view(&color).map_err(js)?;
        let depth = device.create_texture_2d(Texture2DDesc {
            format: PixelFormat::Z32Float, bind: TextureBind::DEPTH_STENCIL, ..desc
        }, None).map_err(js)?;
        let dsv = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let depth_state = device.create_depth_stencil_state(DepthStencilDesc::default()).map_err(js)?;
        context.set_depth_stencil_state(Some(&depth_state), 0).map_err(js)?;
        // Two live atomic textures cannot fit one 128 MiB backing binding.
        let typed = Texture2DDesc {
            width: 4096, height: 4097,
            format: PixelFormat::Typed(TypedFormat::R32Uint), bind: TextureBind::UNORDERED_ACCESS, ..desc
        };
        let outputs = (0..7).map(|_| device.create_texture_2d(typed, None))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        let views = outputs.iter().map(|texture| device.create_texture_unordered_access_view(texture, 0))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        let slots = views.iter().map(|view| OutputUavSlot {
            view: Some(OutputUav::Texture(view)), initial_count: u32::MAX,
        }).collect::<Vec<_>>();
        context.set_output_merger(Some((&[Some(&rtv)], Some(&dsv))), Some((1, &slots))).map_err(js)?;
        context.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.]).map_err(js)?;
        context.clear_depth_stencil_view(renderer, &dsv, Some(1.), None).map_err(js)?;
        let vs = device.create_vertex_shader(&modern_shader_bytes::terminal_vertex_id_patch_input(0)).map_err(js)?;
        let ps = device.create_pixel_shader(&modern_shader_bytes::constant_shader_paged_pixel_atomics()).map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: -0.25, y: -0.75, width: 2., height: 2., near: 0., far: 1. })).map_err(js)?;
        let constants = device.create_buffer(BufferDesc {
            byte_width: 32, bind: BufferBind::CONSTANT, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&[0.25f32, 0., 0., 0., 0.125, 0., 0., 0.]))).map_err(js)?;
        context.set_constant_buffer(ShaderStage::Pixel, 13, Some(&constants)).map_err(js)?;
        let byte_width = 65 << 20;
        for (slot, value) in [0.125f32, 0.375].into_iter().enumerate() {
            let buffer = device.create_storage_buffer(BufferDesc {
                byte_width, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
            }, BufferLayout::Raw, None).map_err(js)?;
            let source = device.create_buffer(BufferDesc {
                byte_width: 4, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
            }, Some(bytemuck::bytes_of(&value))).map_err(js)?;
            context.copy_buffer_region_with_renderer(renderer, &buffer, 0, &source, 0..4).map_err(js)?;
            let view = device.create_buffer_shader_resource_view(&buffer, 0..byte_width / 4).map_err(js)?;
            context.set_stage_buffer_resource(ResourceStage::Pixel, slot as u32, Some(&view)).map_err(js)?;
        }
        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        context.begin_occlusion_query(&query).map_err(js)?;
        let before_maps = maps.call0(&JsValue::UNDEFINED)?;
        let reads = renderer.statistics().readbacks;
        context.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Paged pixel SRVs with shared attachments: {error:?}")))?;
        if check_known_packet {
            let packet = device.create_indirect_buffer(
                BufferDesc { byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Default },
                None, Some(bytemuck::bytes_of(&[3u32, 1, 0, 0])),
            ).map_err(js)?;
            context.clear_depth_stencil_view(renderer, &dsv, Some(1.), None).map_err(js)?;
            context.draw_instanced_indirect(renderer, &packet, 0)
                .map_err(|error| js(format!("Known arguments with shared attachments and paged pixel SRVs: {error:?}")))?;
        }
        context.end_occlusion_query(renderer, &query).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != reads || maps.call0(&JsValue::UNDEFINED)? != before_maps {
            return Err(js("Shared attachments with paged pixel SRVs mapped GPU state"));
        }
        let draw_count = 1 + u32::from(check_known_packet);
        let counts = js_sys::Array::from(&resources.call0(&JsValue::UNDEFINED)?);
        if counts.get(0).as_f64() != Some(1.) || counts.get(1).as_f64() != Some(1.)
            || counts.get(2).as_f64() != Some(f64::from(7 * draw_count))
        {
            return Err(js(format!("Expected one paged pixel SRV, one shared depth and seven typed atomic allocations per draw: {counts:?}")));
        }
        let samples = observe_query(renderer, || context.get_occlusion_query_data(&query)).await?;
        if samples != Some(u64::from(draw_count)) {
            return Err(js(format!("The paged draw expected {draw_count} covered samples, got {samples:?}")));
        }
        context.set_output_merger(Some((&[], None)), Some((1, &[OutputUavSlot {
            view: None, initial_count: u32::MAX,
        }; 7]))).map_err(js)?;
        for (source, format, expected) in std::iter::once((&color, desc.format, [96, 128, 0, 255]))
            .chain(outputs.iter().enumerate().map(|(slot, texture)|
                (texture, typed.format, ((slot as u32 + 2) * draw_count).to_le_bytes())))
        {
            let staging = device.create_texture_2d(Texture2DDesc { format, bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read), ..desc }, None).map_err(js)?;
            context.copy_texture_region(renderer, (&staging, 0, [0, 0]), (source, 0,
                Some(Rect { left: 0, top: 0, right: 1, bottom: 1 }))).map_err(js)?;
            let read = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap()[..4] != expected {
                return Err(js(format!("Shared color or typed UAV expected {expected:?}, got {:?}", &read.bytes().unwrap()[..4])));
            }
            read.unmap().map_err(js)?;
        }
        Ok(())
    }

    pub async fn verify_opaque_eight_uav_depth(
        &mut self,
        paged: bool,
        maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                MapMode, OutputUav, OutputUavSlot, StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::Viewport, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(291)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let device = if ringdx::graphics::Renderer::supports_counted_occlusion(renderer) {
            Device::new(adapter, renderer)
        } else {
            Device::new(adapter, &CountedOcclusionProbe(renderer))
        };
        let context = device.immediate_context();
        let depth = device.create_multisampled_texture_2d(Texture2DDesc {
            width: 1, height: 1, mip_levels: 1, format: if paged { PixelFormat::Z24S8 } else { PixelFormat::Z32Float },
            bind: TextureBind::DEPTH_STENCIL, usage: TextureUsage::Default,
        }, 8).map_err(js)?;
        let depth = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let bytecode = modern_shader_bytes::terminal_vertex_id_patch_input(0);
        let vs = device.create_vertex_shader(&bytecode).map_err(js)?;
        let make_capture = |raster| device.create_geometry_shader_with_stream_output(&bytecode, &[
            StreamOutputElement {
                semantic: Some("SV_Position"), semantic_index: 0, first_component: 0,
                components: 4, output_slot: 0,
            },
        ], &[16], raster).map_err(js);
        let capture = make_capture(false)?;
        let ps = device.create_pixel_shader(&modern_shader_bytes::eight_pixel_raw_atomic_views(true, paged)).map_err(js)?;
        let mut outputs = Vec::new();
        let mut storage = Vec::new();
        let guard = [77u32; 16];
        // Just two vertices fit past the sentinel. A complete triangle must
        // overflow without writing even a prefix. The pixel draw consumes that
        // GPU predicate before the application ever observes a query result.
        let feedback = device.create_buffer(BufferDesc {
            byte_width: 64, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        }, Some(bytemuck::bytes_of(&guard))).map_err(js)?;
        let overflow = device.create_stream_output_overflow_predicate(None).map_err(js)?;
        let so = device.create_stream_output_statistics(None).map_err(js)?;
        for _ in 0..8 {
            let buffer = device.create_storage_buffer(BufferDesc {
                byte_width: 64, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, BufferLayout::Raw, Some(bytemuck::bytes_of(&guard))).map_err(js)?;
            outputs.push(device.create_buffer_unordered_access_view(&buffer, 4..8).map_err(js)?);
            storage.push(buffer);
        }
        let outputs = outputs.iter().map(|output| OutputUavSlot {
            view: Some(OutputUav::Buffer(output)), initial_count: u32::MAX,
        }).collect::<Vec<_>>();
        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 0..1).map_err(js)?;
        let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3)).map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.set_compute_unordered_access_view(0, None).map_err(js)?;
        let never_visible = device.create_occlusion_predicate().map_err(js)?;
        context.begin_occlusion_predicate(&never_visible).map_err(js)?;
        context.end_occlusion_predicate(renderer, &never_visible).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_vertex_shader(Some(&vs)).map_err(js)?;
        deferred.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        deferred.set_geometry_shader(Some(&capture)).map_err(js)?;
        deferred.set_stream_output_targets(&[Some(StreamOutputTarget {
            buffer: &feedback, offset: 32,
        })]).map_err(js)?;
        deferred.begin_occlusion_predicate(&overflow).map_err(js)?;
        deferred.draw_instanced_indirect(&packet, 0).map_err(js)?;
        deferred.end_occlusion_predicate(&overflow).map_err(js)?;
        deferred.set_stream_output_targets(&[]).map_err(js)?;
        if paged {
            use ringdx::{
                direct3d11::DepthStencilDesc,
                graphics::{Compare, StencilOp, StencilState},
                shaders::dxbc::ResourceStage,
            };
            let state = device.create_depth_stencil_state(DepthStencilDesc {
                stencil: Some([StencilState {
                    test: Compare::Equal, fail: StencilOp::Keep, depth_fail: StencilOp::Keep,
                    pass: StencilOp::Replace, read_mask: 255, write_mask: 255,
                }; 2]),
                ..Default::default()
            }).map_err(js)?;
            deferred.set_depth_stencil_state(Some(&state), 13).map_err(js)?;
            deferred.set_geometry_shader(Some(&make_capture(true)?)).map_err(js)?;
            deferred.set_stream_output_targets(&[Some(StreamOutputTarget {
                buffer: &feedback, offset: 32,
            })]).map_err(js)?;
            // The two views cannot share a single 128 MiB binding.
            for (slot, value) in [(0, 5u32), (127, 9u32)] {
                let byte_width = 65 << 20;
                let buffer = device.create_storage_buffer(BufferDesc {
                    byte_width, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
                }, BufferLayout::Raw, None).map_err(js)?;
                let source = device.create_buffer(BufferDesc {
                    byte_width: 4, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
                }, Some(bytemuck::bytes_of(&value))).map_err(js)?;
                context.copy_buffer_region_with_renderer(renderer, &buffer, 0, &source, 0..4).map_err(js)?;
                let view = device.create_buffer_shader_resource_view(&buffer, 0..byte_width / 4).map_err(js)?;
                deferred.set_stage_buffer_resource(ResourceStage::Pixel, slot, Some(&view)).map_err(js)?;
            }
        } else {
            deferred.set_geometry_shader(None).map_err(js)?;
        }
        deferred.set_pixel_shader(Some(&ps)).map_err(js)?;
        deferred.set_cull_mode(Cull::None).map_err(js)?;
        deferred.set_viewport(Some(Viewport { x: -2., y: -2., width: 8., height: 8., near: 0., far: 1. })).map_err(js)?;
        deferred.set_output_merger(Some((&[], Some(&depth))), Some((0, &outputs))).map_err(js)?;
        deferred.clear_depth_stencil_view(&depth, Some(1.), paged.then_some(13)).map_err(js)?;
        deferred.set_predication(Some(&overflow), true).map_err(js)?;
        deferred.draw_instanced_indirect(&packet, 0).map_err(js)?;
        deferred.clear_depth_stencil_view(&depth, Some(1.), paged.then_some(13)).map_err(js)?;
        deferred.set_predication(Some(&never_visible), true).map_err(js)?;
        deferred.draw_instanced_indirect(&packet, 0).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        let map_count = || maps.call0(&JsValue::UNDEFINED).map(|count| count.as_f64().unwrap());
        let before_maps = map_count()?;
        let reads = renderer.statistics().readbacks;
        // The first packet comes from a dispatch. Rewrite its vertex count through
        // a second UAV's hidden counter while reusing the same recorded draws.
        let counter = device.create_buffer_unordered_access_view_with_counter(
            &packet, 0..4, ringdx::direct3d11::UavCounter::Counter,
        ).map_err(js)?;
        let statistics = device.create_pipeline_statistics_query().map_err(js)?;
        context.begin_pipeline_statistics(&statistics).map_err(js)?;
        context.begin_stream_output_statistics(&so).map_err(js)?;
        for vertices in [None, Some(0), Some(3)] {
            if let Some(value) = vertices {
                context.set_compute_unordered_access_view_with_initial_count(0, Some(&counter), value).map_err(js)?;
                context.set_compute_unordered_access_view(0, None).map_err(js)?;
                context.copy_structure_count(renderer, &packet, 0, &counter).map_err(js)?;
            }
            context.execute_command_list_with_readback(renderer, &commands, true).await.map_err(js)?;
        }
        context.end_stream_output_statistics(renderer, &so).map_err(js)?;
        context.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != reads || map_count()? != before_maps {
            return Err(js("Predicated 8x raster replay mapped GPU control state"));
        }
        let result = observe_query(renderer, || context.get_pipeline_statistics(&statistics)).await?
            .ok_or_else(|| js("missing replay statistics"))?;
        let measured = observe_query(renderer, || context.get_stream_output_statistics_data(&so)).await?
            .ok_or_else(|| js("missing stream output statistics"))?;
        if measured.primitives_written != 0 || measured.primitives_storage_needed != if paged { 4 } else { 2 } {
            return Err(js(format!("unexpected overflow counts {measured:?}")));
        }
        if result.ia_vertices != 12 || result.ia_primitives != 4 {
            return Err(js(format!("unexpected predicated replay counts {result:?}")));
        }
        let staging = device.create_buffer(BufferDesc {
            byte_width: 64, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &feedback).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&guard) {
            return Err(js("SO overflow wrote a partial triangle"));
        }
        map.unmap().map_err(js)?;
        for (slot, buffer) in storage.iter().enumerate() {
            context.copy_buffer_with_renderer(renderer, &staging, buffer).map_err(js)?;
            let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            let mut expected = guard;
            expected[5] += if paged { 28 } else { 2 * (slot as u32 + 1) };
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Predicated 8x replay wrote the wrong data in UAV {slot}: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_opaque_vertex_uav(&mut self) -> Result<(), JsValue> {
        self.verify_preraster_uavs(false).await?;
        self.verify_preraster_uavs(true).await
    }
}

impl Probe {
    async fn verify_preraster_uavs(&mut self, counted: bool) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(301)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let geometry: [[f32; 4]; 3] = [[-1., 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&geometry)),
            )
            .map_err(js)?;
        let vs = device
            .create_vertex_shader(&if counted {
                modern_shader_bytes::counted_vertex_shader()
            } else {
                modern_shader_bytes::atomic_vertex_shader()
            })
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let input = device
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
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_input_layout(Some(&input)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vertices), 16, 0)
            .map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 96.,
            height: 96.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;

        let packet = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(js)?;
        let length = device
            .create_buffer_unordered_access_view(&packet, 0..1)
            .map_err(js)?;
        let producer = device
            .create_compute_shader(&modern_shader_bytes::compute_add_structured_word(3))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&producer)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&length))
            .map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;

        let counter = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                if counted {
                    BufferLayout::Structured { stride: 4 }
                } else {
                    BufferLayout::Raw
                },
                None,
            )
            .map_err(js)?;
        let view = if counted {
            device.create_buffer_unordered_access_view_with_counter(
                &counter,
                0..2,
                ringdx::shaders::dxbc::CounterMode::Counter,
            )
        } else {
            device.create_buffer_unordered_access_view(&counter, 0..2)
        }
        .map_err(js)?;
        let targets = Texture2DDesc {
            width: 96,
            height: 96,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let color = device.create_texture_2d(targets, None).map_err(js)?;
        let target = device.create_render_target_view(&color).map_err(js)?;
        let stage_color = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..targets
                },
                None,
            )
            .map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let uav = [OutputUavSlot {
            view: Some(OutputUav::Buffer(&view)),
            initial_count: u32::MAX,
        }];
        ctx.set_output_merger(Some((&[Some(&target)], None)), Some((1, &uav)))
            .map_err(js)?;
        let reads = renderer.statistics().readbacks;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Ordered vertex raster: {error:?}")))?;
        ctx.copy_texture_2d(renderer, &stage_color, &color)
            .map_err(js)?;
        ctx.set_output_merger(Some((&[], None)), Some((1, &uav)))
            .map_err(js)?;
        ctx.set_pixel_shader(None).map_err(js)?;
        ctx.set_viewport(None).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Ordered vertex without raster: {error:?}")))?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
            .map_err(js)?;
        let gs = device
            .create_geometry_shader(&if counted {
                modern_shader_bytes::counted_geometry_shader()
            } else {
                modern_shader_bytes::atomic_geometry_shader()
            })
            .map_err(js)?;
        let input = device
            .create_input_layout(
                &[InputElement {
                    semantic: "POSITION",
                    semantic_index: 0,
                    format: VertexFormat::Float4,
                    slot: 0,
                    offset: 0,
                    per_instance: false,
                }],
                &vertex,
            )
            .map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_input_layout(Some(&input)).map_err(js)?;
        ctx.set_geometry_shader(Some(&gs)).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Ordered geometry without raster: {error:?}")))?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Ordered combined vertex and geometry: {error:?}")))?;
        ctx.set_geometry_shader(None).map_err(js)?;
        let (hs, ds) = if counted {
            modern_shader_bytes::counted_tessellation_shaders()
        } else {
            modern_shader_bytes::atomic_tessellation_shaders()
        };
        let hs = device.create_hull_shader(&hs).map_err(js)?;
        let ds = device.create_domain_shader(&ds).map_err(js)?;
        ctx.set_hull_shader(Some(&hs)).map_err(js)?;
        ctx.set_domain_shader(Some(&ds)).map_err(js)?;
        ctx.set_patch_topology(Some(3)).map_err(js)?;
        ctx.clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        ctx.set_output_merger(Some((&[Some(&target)], None)), Some((1, &uav)))
            .map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 96.,
            height: 96.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Ordered tessellation raster: {error:?}")))?;
        let stage_tessellation = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..targets
                },
                None,
            )
            .map_err(js)?;
        ctx.copy_texture_2d(renderer, &stage_tessellation, &color)
            .map_err(js)?;
        ctx.set_output_merger(Some((&[], None)), Some((1, &uav)))
            .map_err(js)?;
        ctx.set_viewport(None).map_err(js)?;
        ctx.set_pixel_shader(None).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("Ordered tessellation without raster: {error:?}")))?;
        let expected: [u32; 2] = if counted {
            ctx.copy_structure_count(renderer, &staging, 0, &view)
                .map_err(|error| js(format!("Ordered graphics counter copy: {error:?}")))?;
            [33, 0]
        } else {
            ctx.copy_buffer_with_renderer(renderer, &staging, &counter)
                .map_err(js)?;
            [19, 14]
        };
        if renderer.statistics().readbacks != reads {
            return Err(js(
                "Opaque vertex UAV producer read GPU arguments on the CPU",
            ));
        }
        let observed = ctx
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(|error| js(format!("Ordered graphics counter observation, counted={counted}: {error:?}")))?;
        if observed.bytes() != Some(bytemuck::bytes_of(&expected)) {
            return Err(js(format!(
                "Pre-raster UAV atomics executed an unexpected number of times, counted={counted}: {:?}",
                observed.bytes()
            )));
        }
        observed.unmap().map_err(js)?;
        let map = ctx
            .map_texture_2d(renderer, &stage_color, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let sample = 70 * map.row_pitch() as usize + 5 * 4;
        if map.bytes().unwrap()[sample..sample + 4] != [0, 255, 0, 255] {
            return Err(js(format!(
                "Rasterizer did not use the stored VS atomic return: {:?}",
                &map.bytes().unwrap()[sample..sample + 4]
            )));
        }
        map.unmap().map_err(js)?;
        let map = ctx
            .map_texture_2d(renderer, &stage_tessellation, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let sample = 70 * map.row_pitch() as usize + 5 * 4;
        if map.bytes().unwrap()[sample..sample + 4] != [0, 255, 0, 255] {
            return Err(js(format!(
                "Rasterizer did not use the retained DS output: {:?}",
                &map.bytes().unwrap()[sample..sample + 4]
            )));
        }
        map.unmap().map_err(js)
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_ordered_attachment_layers(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let failure = |phase| move |error: ringdx::direct3d11::Error| {
            js(format!("Ordered attachment {phase}: {error:?}"))
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(302)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let vertex = device.create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader()).map_err(failure("vertex shader creation"))?;
        let bytecode = modern_shader_bytes::layered_atomic_geometry_shader();
        let output = [StreamOutputElement {
            semantic: Some("SV_Position"), semantic_index: 0, first_component: 0,
            components: 4, output_slot: 0,
        }];
        let geometry = device.create_geometry_shader_with_stream_output(&bytecode, &output, &[16], true).map_err(failure("rasterizing geometry shader creation"))?;
        let capture_only = device.create_geometry_shader_with_stream_output(&bytecode, &output, &[16], false).map_err(failure("capture-only geometry shader creation"))?;
        let capture_vertex = device.create_vertex_shader(&modern_shader_bytes::atomic_vertex_shader()).map_err(failure("atomic vertex shader creation"))?;
        let passthrough = device.create_geometry_shader_with_stream_output(
            &modern_shader_bytes::position_only_vertex_shader(), &output, &[16], false,
        ).map_err(failure("passthrough stage creation"))?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::flat_pixel_shader()).map_err(js)?;
        let input = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4,
            slot: 0, offset: 0, per_instance: false,
        }], &vertex).map_err(js)?;
        let points = [[-1f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vertices = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&points))).map_err(js)?;
        let streamed = device.create_buffer(BufferDesc {
            byte_width: 144, bind: BufferBind::STREAM_OUTPUT, usage: BufferUsage::Default,
        }, None).map_err(js)?;
        context.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &streamed, offset: 0 })]).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertices), 16, 0).map_err(js)?;
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&geometry)).map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_viewport(Some(Viewport { x: 0., y: 0., width: 96., height: 96., near: 0., far: 1. })).map_err(js)?;

        let desc = Texture2DDesc { width: 96, height: 96, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default };
        let layered = device.create_texture_2d_array(desc, 3, None).map_err(failure("array texture creation"))?;
        let full = device.create_render_target_view_at_layers(&layered, 0, 0..3).map_err(failure("full array view creation"))?;
        context.clear_render_target_view(renderer, &full, [0., 0., 1., 1.]).map_err(failure("full array clear"))?;
        let target = device.create_render_target_view_at_layers(&layered, 0, 1..3).map_err(failure("subset view creation"))?;
        let counter = device.create_storage_buffer(BufferDesc {
            byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        }, BufferLayout::Raw, None).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&counter, 0..1).map_err(failure("counter view creation"))?;
        context.set_output_merger(Some((&[Some(&target)], None)), Some((1, &[OutputUavSlot {
            view: Some(OutputUav::Buffer(&view)), initial_count: u32::MAX,
        }]))).map_err(failure("output-merger setup"))?;
        let statistics = device.create_pipeline_statistics_query().map_err(failure("statistics creation"))?;
        let before = renderer.statistics().readbacks;
        context.begin_pipeline_statistics(&statistics).map_err(failure("statistics begin"))?;
        context.draw(renderer, 3, 0).map_err(failure("geometry raster and capture draw"))?;
        context.end_pipeline_statistics(renderer, &statistics).map_err(failure("statistics end"))?;
        context.set_geometry_shader(Some(&capture_only)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(failure("geometry capture-only draw"))?;
        context.set_vertex_shader(Some(&capture_vertex)).map_err(js)?;
        context.set_geometry_shader(Some(&passthrough)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(failure("vertex passthrough capture draw"))?;
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != before {
            return Err(js("Ordered array attachment draw mapped its producer packet"));
        }
        let result = observe_query(renderer, || context.get_pipeline_statistics(&statistics))
            .await?
            .ok_or_else(|| js("Ordered geometry statistics did not publish"))?;
        if result.ia_vertices != 3 || result.ia_primitives != 1 || result.vs_invocations != 3
            || result.gs_invocations != 1 || result.gs_primitives != 1 || result.ps_invocations == 0
        {
            return Err(js(format!("Ordered geometry statistics duplicated retained work: {result:?}")));
        }
        let staging = device.create_buffer(BufferDesc {
            byte_width: 4, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &counter).map_err(failure("counter copy"))?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        if map.bytes() != Some(&5u32.to_le_bytes()) {
            return Err(js(format!("Layered output repeated the geometry producer: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            byte_width: 144, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        context.set_stream_output_targets(&[]).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &streamed).map_err(failure("stream-output copy"))?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        for copy in map.bytes().unwrap().chunks_exact(48) {
            if copy != bytemuck::bytes_of(&points) {
                return Err(js(format!("Ordered stream output did not retain the geometry packet: {copy:?}")));
            }
        }
        map.unmap().map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read),
            ..desc
        }, None).map_err(js)?;
        for (layer, expected) in [[0, 0, 255, 255], [0, 0, 255, 255], [0, 255, 0, 255]].into_iter().enumerate() {
            context.copy_texture_region_at_layer(renderer,
                (&staging, 0, 0, [0, 0]), (&layered, 0, layer as u32, None),
            ).map_err(failure("staging layer copy"))?;
            let map = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(failure("staging layer read"))?;
            let sample = 70 * map.row_pitch() as usize + 5 * 4;
            if map.bytes().unwrap()[sample..sample + 4] != expected {
                return Err(js(format!("Ordered attachment layer {layer} has wrong pixels: {:?}", &map.bytes().unwrap()[sample..sample + 4])));
            }
            map.unmap().map_err(js)?;
        }
        Ok(())
    }
}
