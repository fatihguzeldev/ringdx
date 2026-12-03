#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_ordinary_subroutines(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{Cull, modern::{VertexFormat, Viewport}, programmable::Assembly},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(290)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let staging = device.create_buffer(BufferDesc {
            byte_width: 8, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        for (bytecode, expected) in [
            (modern_shader_bytes::compute_ordinary_subroutine_shader(false, 1, 2), [11u32, 132]),
            (modern_shader_bytes::compute_ordinary_subroutine_shader(true, 1, 2), [11, 132]),
            (modern_shader_bytes::compute_subroutine_stack_limit_shader(), [32, 0]),
        ] {
            let output = device.create_storage_buffer(BufferDesc {
                byte_width: 8, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
            }, BufferLayout::Structured { stride: 4 }, None).map_err(js)?;
            let view = device.create_buffer_unordered_access_view(&output, 0..2).map_err(js)?;
            let cs = device.create_compute_shader(&bytecode).map_err(js)?;
            context.set_compute_shader(Some(&cs)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
            context.dispatch(renderer, [1,1,1]).map_err(js)?;
            context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
            let read = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Compute subroutines expected {expected:?}, got {:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
        }

        let geometry: [[f32; 4]; 3] = [[-1., 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let vertices = device.create_buffer(BufferDesc {
            byte_width: 48, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable,
        }, Some(bytemuck::bytes_of(&geometry))).map_err(js)?;
        let vs = device.create_vertex_shader(&modern_shader_bytes::position_subroutine_vertex_shader()).map_err(js)?;
        let ps = device.create_pixel_shader(&modern_shader_bytes::derivative_subroutine_pixel_shader()).map_err(js)?;
        let input = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, format: VertexFormat::Float4,
            slot: 0, offset: 0, per_instance: false,
        }], &vs).map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_pixel_shader(Some(&ps)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context.set_vertex_buffer(0, Some(&vertices), 16, 0).map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        context.set_viewport(Some(Viewport {x: 0., y: 0., width: 4., height: 2., near: 0., far: 1.})).map_err(js)?;
        let color_desc = Texture2DDesc {
            width: 4, height: 2, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let image = device.create_texture_2d(color_desc, None).map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        context.set_output_merger(Some((&[Some(&target)], None)), None).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..color_desc
        }, None).map_err(js)?;
        context.copy_texture_2d(renderer, &staging, &image).map_err(js)?;
        let read = context.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
        let expected = [[64u8, 0, 0, 255], [64, 0, 0, 255], [0, 0, 0, 255], [0, 0, 0, 255]];
        for y in 0..2 {
            let row = (y * read.row_pitch()) as usize;
            if &read.bytes().unwrap()[row..row + 16] != expected.as_flattened() {
                return Err(js(format!("Subroutine derivative row {y}: {:?}", &read.bytes().unwrap()[row..row + 16])));
            }
        }
        read.unmap().map_err(js)?;
        Ok(())
    }

    pub async fn verify_d3d11_coherent_compute_ranges(
        &mut self, mode: u32, depth: u32, maps: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
                PipelineStatistics,
            },
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(286)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let context = device.immediate_context();
        let [width, height] = [113, 19];
        let invalid = mode == 3;
        let groups = if invalid { 0 } else { width * height * depth };
        let words = groups * 2 + 1;
        let desc = BufferDesc {
            byte_width: words * 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let output = device.create_storage_buffer(desc, BufferLayout::Structured { stride: 4 }, None).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&output, 0..words).map_err(js)?;
        let staging = device.create_buffer(BufferDesc {
            bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let shader = device.create_compute_shader(&modern_shader_bytes::coherent_compute_range_shader(width, height)).map_err(js)?;
        let count_maps = || maps.call0(&JsValue::UNDEFINED);
        let before_maps = count_maps()?;
        let readbacks = renderer.statistics().readbacks;
        let opaque = mode == 2;
        let packet = if invalid {
            [u32::MAX, 65_536, 1, 1]
        } else {
            [u32::MAX, if opaque { 0 } else { width }, height, depth]
        };
        let arguments = (mode != 0).then(|| device.create_indirect_buffer(
            BufferDesc {
                byte_width: 16, bind: if opaque { BufferBind::UNORDERED_ACCESS } else { BufferBind(0) },
                usage: BufferUsage::Default,
            },
            opaque.then_some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&packet)),
        )).transpose().map_err(js)?;
        if let Some(args) = arguments.as_ref().filter(|_| opaque) {
            let producer = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(width)).map_err(js)?;
            let argument_width = device.create_buffer_unordered_access_view(args, 1..2).map_err(js)?;
            context.set_compute_shader(Some(&producer)).map_err(js)?;
            context.set_compute_unordered_access_view(0, Some(&argument_width)).map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        }
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        let scope = device.create_pipeline_statistics_query().map_err(js)?;
        context.begin_pipeline_statistics(&scope).map_err(js)?;
        if let Some(arguments) = arguments {
            context.dispatch_indirect(renderer, &arguments, 4).map_err(js)?;
        } else {
            context.dispatch(renderer, [width, height, depth]).map_err(js)?;
        }
        renderer.wait().await.map_err(js)?;
        if renderer.statistics().readbacks != readbacks || count_maps()? != before_maps {
            return Err(js("Ordered dispatch performed hidden GPU readback"));
        }
        context.end_pipeline_statistics(renderer, &scope).map_err(js)?;

        context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let actual: &[u32] = bytemuck::cast_slice(map.bytes().unwrap());
        if actual[0] != groups {
            return Err(js(format!("Ordered dispatch executed {} of {groups} groups", actual[0])));
        }
        for (i, &value) in actual[1..].iter().enumerate() {
            let i = i as u32;
            let expected = ((i / 2) << 10) | (i % (width * 2));
            if value != expected {
                return Err(js(format!("Ordered invocation {i} returned {value}, expected {expected}")));
            }
        }
        map.unmap().map_err(js)?;
        let measured = observe_query(renderer, || context.get_pipeline_statistics(&scope)).await?;
        let expected = PipelineStatistics { cs_invocations: u64::from(groups) * 2, ..Default::default() };
        if measured != Some(expected) {
            return Err(js(format!("Ordered dispatch invocations {measured:?}, wanted {expected:?}")));
        }
        Ok(())
    }

    pub async fn verify_d3d11_coherent_compute(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode, PipelineStatistics, Texture2DDesc, TextureBind, TextureUsage},
            dxgi::{AdapterDesc, Factory},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(286)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let shader = device.create_compute_shader(&modern_shader_bytes::conditional_coherent_compute_shader(false, true)).map_err(js)?;
        let exclusive = device.create_compute_shader(&modern_shader_bytes::divergent_memory_fence_shader(false)).map_err(js)?;
        let split = device.create_compute_shader(&modern_shader_bytes::divergent_memory_fence_shader(true)).map_err(js)?;
        let full_tgsm = device.create_compute_shader(&modern_shader_bytes::conditional_full_tgsm_shader()).map_err(js)?;
        let make = |words: &[u32]| device.create_storage_buffer(
            BufferDesc { byte_width: size_of_val(words) as u32, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            BufferLayout::Structured { stride: 4 }, Some(bytemuck::cast_slice(words)),
        ).map_err(js);
        let staged = device.create_buffer(BufferDesc {
            byte_width: 40, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read),
        }, None).map_err(js)?;
        let args = device.create_indirect_buffer(
            BufferDesc {byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[u32::MAX, 0, 2, 1])),
        ).map_err(js)?;
        let args_view = device.create_buffer_unordered_access_view(&args, 1..2).map_err(js)?;
        let write_args = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(2)).map_err(js)?;
        ctx.set_compute_shader(Some(&write_args)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&args_view)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        let blocked = device.create_occlusion_predicate().map_err(js)?;
        ctx.begin_occlusion_predicate(&blocked).map_err(js)?;
        ctx.end_occlusion_predicate(renderer, &blocked).map_err(js)?;

        let expect = [4u32, 101, 102, 103, 104, 105, 106, 107, 108, 836];
        let split_expected = [4u32, 108, 102, 110, 104, 112, 106, 114, 108, 864];
        for (shader, indirect, enabled, expected) in [
            (&shader, false, true, expect), (&shader, true, true, expect),
            (&shader, false, false, [0;10]), (&shader, true, false, [0;10]),
            (&exclusive, false, true, expect),
            (&full_tgsm, false, true, expect),
            (&split, false, true, split_expected),
        ] {
            let data = make(&[0;10])?;
            let view = device.create_buffer_unordered_access_view(&data, 0..10).map_err(js)?;
            let scope = device.create_pipeline_statistics_query().map_err(js)?;
            ctx.begin_pipeline_statistics(&scope).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            if indirect {
                let mut deferred = device.create_deferred_context().map_err(js)?;
                deferred.set_compute_shader(Some(shader)).map_err(js)?;
                deferred.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
                deferred.set_predication((!enabled).then_some(&blocked), false).map_err(js)?;
                deferred.dispatch_indirect(&args, 4).map_err(js)?;
                let command = deferred.finish_command_list().map_err(js)?;
                ctx.execute_command_list(renderer, &command).map_err(js)?;
            } else {
                ctx.set_compute_shader(Some(shader)).map_err(js)?;
                ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
                ctx.set_predication((!enabled).then_some(&blocked), false).map_err(js)?;
                ctx.dispatch(renderer, [2, 2, 1]).map_err(js)?;
            }
            if renderer.statistics().readbacks != reads {
                return Err(js("Coherent dispatch read back its dispatch arguments"));
            }
            ctx.end_pipeline_statistics(renderer, &scope).map_err(js)?;
            ctx.set_predication(None, false).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staged, &data).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &staged, MapMode::Read).await.map_err(js)?;
            let actual = map.bytes().unwrap();
            if actual != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Coherent dispatch indirect={indirect} enabled={enabled}: {actual:?}, expected {expected:?}")));
            }
            map.unmap().map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let measured = observe_query(renderer, || ctx.get_pipeline_statistics(&scope)).await?;
            let expected = PipelineStatistics { cs_invocations: 8 * u64::from(enabled), ..Default::default() };
            if measured != Some(expected) {
                return Err(js(format!("Coherent dispatch invocations {measured:?}, wanted {expected:?}")));
            }
        }
        for (bytecode, expected) in [
            (modern_shader_bytes::divergent_loop_fence_shader(), [42, 0]),
            (modern_shader_bytes::divergent_switch_fence_shader(), [42, 77]),
            (modern_shader_bytes::retired_lane_full_tgsm_fence_shader(), [35, 0]),
        ] {
            let mut words = [0u32; 10];
            let data = make(&words)?;
            let view = device.create_buffer_unordered_access_view(&data, 0..10).map_err(js)?;
            let shader = device.create_compute_shader(&bytecode).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staged, &data).map_err(js)?;
            let read = ctx.map_buffer_with_renderer(renderer, &staged, MapMode::Read).await.map_err(js)?;
            words[..2].copy_from_slice(&expected);
            if read.bytes().unwrap() != bytemuck::bytes_of(&words) {
                return Err(js(format!("Scheduled fence expected {expected:?}, got {:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
        }
        let selector = device.create_storage_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default },
            BufferLayout::Raw, Some(bytemuck::bytes_of(&[1u32, 0, 0, 0])),
        ).map_err(js)?;
        let selector = device.create_buffer_shader_resource_view(&selector, 0..4).map_err(js)?;
        let data = make(&[0;10])?;
        let values = device.create_buffer_unordered_access_view(&data, 0..10).map_err(js)?;
        let shader = device.create_compute_shader(&modern_shader_bytes::read_only_compute_fence_shader(false)).map_err(js)?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        ctx.set_compute_shader_resource(0, Some(&selector)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&values)).map_err(js)?;
        ctx.dispatch(renderer, [2,1,1]).map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staged, &data).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &staged, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&[77u32, 77, 0, 0, 0, 0, 0, 0, 0, 0]) {
            return Err(js(format!("SRV-selected group barrier chose the wrong groups: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        let uniform_output = [77u32,77,0,0,0,0,0,0,0,0];
        for (selector, bytecode, expected) in [
            ("shared", modern_shader_bytes::shared_selector_compute_fence(false), uniform_output),
            ("indexable temporary", modern_shader_bytes::computed_selector_compute_fence(true, false), uniform_output),
            ("integer cancellation", modern_shader_bytes::computed_selector_compute_fence(false, false), uniform_output),
            // A runtime-disagreeing rendezvous has undefined D3D output. The
            // workgroup must finish rather than stall while waiting for a retired lane.
            ("varying shared", modern_shader_bytes::shared_selector_compute_fence(true), [0;10]),
            ("varying indexable temporary", modern_shader_bytes::computed_selector_compute_fence(true, true), [0;10]),
        ] {
            let payload = make(&[0;10])?;
            let output = device.create_buffer_unordered_access_view(&payload, 0..10).map_err(js)?;
            let shader = device.create_compute_shader(&bytecode).map_err(js)?;
            ctx.set_compute_shader(Some(&shader)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&output)).map_err(js)?;
            ctx.dispatch(renderer, [1,1,1]).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staged, &payload).map_err(js)?;
            let read = ctx.map_buffer_with_renderer(renderer, &staged, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Rendezvous from {selector} expected {expected:?}: {:?}", read.bytes())));
            }
            read.unmap().map_err(js)?;
        }
        let image = device.create_texture_2d(Texture2DDesc {
            width: 10, height: 1, mip_levels: 1,
            format: PixelFormat::Typed(ringdx::graphics::TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS, usage: TextureUsage::Default,
        }, None).map_err(js)?;
        let image = device.create_texture_unordered_access_view(&image, 0).map_err(js)?;
        let data = make(&[0;10])?;
        let values = device.create_buffer_unordered_access_view(&data, 0..10).map_err(js)?;
        let shader = device.create_compute_shader(&modern_shader_bytes::coherent_compute_shader(true, true)).map_err(js)?;
        ctx.set_compute_shader(Some(&shader)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&values)).map_err(js)?;
        ctx.set_compute_texture_unordered_access_view(1, Some(&image)).map_err(js)?;
        ctx.dispatch(renderer, [2,2,1]).map_err(js)?;
        ctx.copy_buffer_with_renderer(renderer, &staged, &data).map_err(js)?;
        let map = ctx.map_buffer_with_renderer(renderer, &staged, MapMode::Read).await.map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&expect) {
            return Err(js(format!("Coherent typed texture image did not publish its writes: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}
