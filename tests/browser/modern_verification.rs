// Dedicated, opt-in workload. A phase ends before explicit query reads,
// readback validation and instrumentation (including timestamp resolve).
fn modern_phase(callback: &js_sys::Function, name: &str) -> Result<(), JsValue> {
    callback.call1(&JsValue::UNDEFINED, &name.into())?;
    Ok(())
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d11_commands(
        &mut self,
        phase: &js_sys::Function,
        scale: u32,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, StreamOutputElement, StreamOutputTarget, Texture2DDesc, TextureBind,
                TextureUsage, UavCounter,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(321)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vs = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let ps = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            slot: 0,
            offset,
            format: VertexFormat::Float4,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vs)
            .map_err(js)?;
        let input = [
            [-1f32, 1., 0.5, 1., 0., 1., 0., 1.],
            [3., 1., 0.5, 1., 0., 1., 0., 1.],
            [-1., -3., 0.5, 1., 0., 1., 0., 1.],
        ];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 96,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&input)),
            )
            .map_err(js)?;
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&[1u16, 2, 3, u16::MAX])),
            )
            .map_err(js)?;
        let image = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::RENDER_TARGET,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let target = device.create_render_target_view(&image).map_err(js)?;
        let viewport = Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        };
        ctx.set_render_target(Some(&target)).map_err(js)?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vertices), 32, 0)
            .map_err(js)?;
        ctx.set_index_buffer(Some(&indices), IndexWidth::U16, 0)
            .map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(viewport)).map_err(js)?;
        let phase = |name: &str| modern_phase(phase, name);
        renderer.wait().await.map_err(js)?;
        phase("11 setters only x10000")?;
        for _ in 0..10_000 {
            ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
            ctx.set_viewport(Some(viewport)).map_err(js)?;
            ctx.set_index_buffer(Some(&indices), IndexWidth::U16, 0)
                .map_err(js)?;
        }
        phase("")?;
        for count in [1000, 10_000, 100_000] {
            if count > scale {
                continue;
            }
            for _ in 0..3 {
                phase(&format!("11 DrawIndexed x{count}"))?;
                for _ in 0..count {
                    ctx.draw_indexed(renderer, 3, 0, -1).map_err(js)?;
                }
                ctx.flush(renderer).map_err(js)?;
                phase("11 DrawIndexed completion")?;
                renderer.wait().await.map_err(js)?;
                phase("")?;
            }
        }
        let gs = device
            .create_geometry_shader(&modern_shader_bytes::tessellated_triangle_geometry_shader())
            .map_err(js)?;
        ctx.set_geometry_shader(Some(&gs)).map_err(js)?;
        phase("11 geometry x16")?;
        for _ in 0..16 {
            ctx.draw(renderer, 3, 0).map_err(js)?;
        }
        ctx.flush(renderer).map_err(js)?;
        phase("")?;
        renderer.wait().await.map_err(js)?;
        let output = device
            .create_buffer(
                BufferDesc {
                    byte_width: 192,
                    bind: BufferBind::STREAM_OUTPUT | BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        let fields = ["SV_Position", "COLOR"].map(|semantic| StreamOutputElement {
            semantic: Some(semantic),
            semantic_index: 0,
            first_component: 0,
            components: 4,
            output_slot: 0,
        });
        let stream = device
            .create_geometry_shader_with_stream_output(
                &modern_shader_bytes::vertex_shader(),
                &fields,
                &[32],
                false,
            )
            .map_err(js)?;
        // Keep this predicate on the GPU. The rejected append must not
        // advance either the SO cursor consumed by DrawAuto below or the
        // structured UAV counter read by CopyStructureCount.
        let empty = device.create_occlusion_predicate().map_err(js)?;
        ctx.begin_occlusion_predicate(&empty).map_err(js)?;
        ctx.end_occlusion_predicate(renderer, &empty).map_err(js)?;
        let storage = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(js)?;
        let counter = device
            .create_buffer_unordered_access_view_with_counter(&storage, 0..8, UavCounter::Counter)
            .map_err(js)?;
        let stage = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let increment = device
            .create_compute_shader(&modern_shader_bytes::compute_counter_shader(true, false))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&increment)).map_err(js)?;
        ctx.set_compute_unordered_access_view_with_initial_count(0, Some(&counter), 2)
            .map_err(js)?;
        ctx.set_geometry_shader(Some(&stream)).map_err(js)?;
        ctx.set_stream_output_targets(&[Some(StreamOutputTarget {
            buffer: &output,
            offset: 0,
        })])
        .map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.set_stream_output_targets(&[Some(StreamOutputTarget {
            buffer: &output,
            offset: u32::MAX,
        })])
        .map_err(js)?;
        ctx.set_predication(Some(&empty), false).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.dispatch(renderer, [1; 3]).map_err(js)?;
        ctx.set_predication(None, false).map_err(js)?;
        ctx.copy_structure_count(renderer, &stage, 0, &counter)
            .map_err(js)?;
        ctx.dispatch(renderer, [1; 3]).map_err(js)?;
        ctx.copy_structure_count(renderer, &stage, 4, &counter)
            .map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        ctx.set_stream_output_targets(&[]).map_err(js)?;
        ctx.set_geometry_shader(None).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&output), 32, 0).map_err(js)?;
        let packet = [
            0xabad1deau32,
            0,
            1,
            0,
            0,
            0,
            1,
            0,
            u32::MAX,
            0,
            0,
            1,
            1,
            0xabad1dea,
        ];
        let args = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: size_of_val(&packet) as u32,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&packet)),
            )
            .map_err(js)?;
        let cs = device
            .create_compute_shader(&modern_shader_bytes::compute_group_statistics_shader())
            .map_err(js)?;
        for (iteration, amount) in [3, 0, 3].into_iter().enumerate() {
            let writer = device
                .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(amount))
                .map_err(js)?;
            ctx.set_compute_shader(Some(&writer)).map_err(js)?;
            for offset in [1, 5, 10] {
                let dest = device
                    .create_buffer_unordered_access_view(&args, offset..offset + 1)
                    .map_err(js)?;
                ctx.set_compute_unordered_access_view(0, Some(&dest))
                    .map_err(js)?;
                ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            }
            ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
            ctx.set_compute_shader(Some(&cs)).map_err(js)?;
            let query = device.create_pipeline_statistics_query().map_err(js)?;
            for name in [
                "DrawAuto",
                "DrawInstancedIndirect",
                "DrawIndexedInstancedIndirect",
                "DispatchIndirect",
            ] {
                ctx.begin_pipeline_statistics(&query).map_err(js)?;
                let reads = renderer.statistics().readbacks;
                phase(&format!("resident {name} {iteration}"))?;
                match name {
                    "DrawAuto" => ctx.draw_auto(renderer),
                    "DrawInstancedIndirect" => ctx.draw_instanced_indirect(renderer, &args, 4),
                    "DrawIndexedInstancedIndirect" => {
                        ctx.draw_indexed_instanced_indirect(renderer, &args, 20)
                    }
                    _ => ctx.dispatch_indirect(renderer, &args, 40),
                }
                .map_err(js)?;
                ctx.flush(renderer).map_err(js)?;
                phase("")?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("unexpected indirect readback"));
                }
                ctx.end_pipeline_statistics(renderer, &query).map_err(js)?;
                renderer.wait().await.map_err(js)?;
                let result = observe_query(renderer, || ctx.get_pipeline_statistics(&query))
                    .await?
                    .ok_or_else(|| js("missing indirect counters"))?;
                let expected = if name == "DrawAuto" {
                    3
                } else {
                    u64::from(amount)
                };
                let correct = if name == "DispatchIndirect" {
                    result.cs_invocations == expected * 60
                } else {
                    result.ia_vertices == expected
                        && result.ia_primitives == expected / 3
                        && result.ps_invocations == expected / 3 * 4
                };
                if !correct {
                    return Err(js(format!("{name} {iteration}: {result:?}")));
                }
            }
        }
        let counts = ctx
            .map_buffer_with_renderer(renderer, &stage, MapMode::Read)
            .await
            .map_err(js)?;
        if counts.bytes().unwrap() != bytemuck::bytes_of(&[2u32, 3]) {
            return Err(js(format!("predicated counter {:?}", counts.bytes())));
        }
        counts.unmap().map_err(js)?;
        if observe_query(renderer, || ctx.get_occlusion_predicate_data(&empty)).await?
            != Some(false)
        {
            return Err(js("unexpected empty predicate"));
        }
        for bytes in [256, 65_536, 4_194_304] {
            let buffer = device
                .create_buffer(
                    BufferDesc {
                        byte_width: bytes,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Default,
                    },
                    None,
                )
                .map_err(js)?;
            let mut payload = vec![0x41; bytes as usize];
            phase(&format!("11 overlapping updates {bytes}"))?;
            ctx.update_buffer_with_renderer(renderer, &buffer, &payload)
                .map_err(js)?;
            payload.fill(0x96);
            ctx.update_buffer_region(renderer, &buffer, bytes / 4, &payload[..bytes as usize / 2])
                .map_err(js)?;
            ctx.flush(renderer).map_err(js)?;
            phase("")?;
            renderer.wait().await.map_err(js)?;
            let staging = device
                .create_buffer(
                    BufferDesc {
                        byte_width: bytes,
                        bind: BufferBind(0),
                        usage: BufferUsage::Staging(ringdx::direct3d11::CpuAccess::Read),
                    },
                    None,
                )
                .map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &staging, &buffer)
                .map_err(js)?;
            let mapping = ctx
                .map_buffer_with_renderer(renderer, &staging, ringdx::direct3d11::MapMode::Read)
                .await
                .map_err(js)?;
            let bytes = bytes as usize;
            payload[..bytes / 4].fill(0x41);
            payload[bytes * 3 / 4..].fill(0x41);
            if mapping.bytes() != Some(payload.as_slice()) {
                return Err(js("overlap update corrupted a neighbor"));
            }
            mapping.unmap().map_err(js)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d12_commands(
        &mut self,
        callback: &js_sys::Function,
        draws: u32,
        batches: u32,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d::d3d12::{Devices, HeapType, QueueType, ResourceState as S, Transition},
            dxgi::{AdapterDesc, Factory},
            graphics::{
                modern::{VertexAttribute, VertexFormat},
                programmable::Assembly,
            },
        };
        if draws == 0 || !draws.is_multiple_of(2) || batches == 0 {
            return Err(js("even, nonzero draw count and positive batches required"));
        }
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(322)]).map_err(js)?;
        let device = Devices::default()
            .create(12, factory.enum_adapter(0).map_err(js)?, renderer)
            .map_err(js)?;
        let queue = device
            .create_command_queue(QueueType::Direct, 0, 0)
            .map_err(js)?;
        let fence = device.create_fence(0, 0).map_err(js)?;
        let phase = |name: &str| modern_phase(callback, name);
        let vs = modern_shader_bytes::vertex_shader();
        let ps = modern_shader_bytes::constant_pixel_shader();
        let attrs = [0, 1].map(|slot| VertexAttribute {
            location: slot,
            offset: 16 * slot,
            format: VertexFormat::Float4,
        });
        let make = || {
            device
                .create_graphics_pipeline(&vs, &ps, Assembly::Triangles, &attrs)
                .map_err(js)
        };
        let vertices = [
            [-1f32, 1., 0.5, 1., 1., 1., 1., 1.],
            [3., 1., 0.5, 1., 1., 1., 1., 1.],
            [-1., -3., 0.5, 1., 1., 1., 1., 1.],
        ];
        let vb = device
            .create_buffer(HeapType::Upload, 96, S::GENERIC_READ)
            .map_err(js)?;
        vb.write(0, bytemuck::bytes_of(&vertices)).map_err(js)?;
        let constants = device
            .create_buffer(HeapType::Upload, 512, S::GENERIC_READ)
            .map_err(js)?;
        constants
            .write(0, bytemuck::bytes_of(&[1f32, 0., 0., 1.]))
            .map_err(js)?;
        constants
            .write(256, bytemuck::bytes_of(&[0f32, 1., 0., 1.]))
            .map_err(js)?;
        renderer.wait().await.map_err(js)?;
        for batch in 0..batches {
            for changing in [batch % 2 != 0, batch % 2 == 0] {
                let kind = if changing { "alternate" } else { "fixed" };
                phase(if batch == 0 && !changing {
                    "12 PSO first"
                } else {
                    "12 PSO equivalent"
                })?;
                let pso = make()?;
                phase("")?;
                let descriptors = [
                    pso.create_table().map_err(js)?,
                    pso.create_table().map_err(js)?,
                ];
                for (i, descriptor) in descriptors.iter().enumerate() {
                    let start = i as u32 * 256;
                    descriptor
                        .pixel()
                        .write_cbv(1, Some((&constants, start..start + 256)))
                        .map_err(js)?;
                }
                let target = device
                    .create_render_target(2, 2, PixelFormat::Abgr8888, S::RENDER_TARGET)
                    .map_err(js)?;
                let allocator = device
                    .create_command_allocator(QueueType::Direct)
                    .map_err(js)?;
                let mut list = device.create_command_list(0, &allocator).map_err(js)?;
                list.set_render_target(&target);
                list.set_vertex_buffer(&vb, 0, 32);
                phase(&format!("12 record {kind} x{draws}"))?;
                for i in 0..draws {
                    list.set_graphics_table(&descriptors[usize::from(changing && i % 2 != 0)]);
                    list.draw_instanced(0..3, 0..1);
                }
                list.transition_texture(
                    &target,
                    S::RENDER_TARGET,
                    S::COPY_SOURCE,
                    Transition::Full,
                );
                list.close().map_err(js)?;
                phase(&format!("12 submit {kind} x{draws}"))?;
                queue.execute_command_lists(&[&list]).map_err(js)?;
                device.submit(renderer).map_err(js)?;
                phase(&format!("12 completion {kind} x{draws}"))?;
                renderer.wait().await.map_err(js)?;
                phase("")?;
                let bytes = target.read_pixels(renderer).await.map_err(js)?;
                let pixel = if changing {
                    [0, 255, 0, 255]
                } else {
                    [255, 0, 0, 255]
                };
                if bytes != pixel.repeat(4) {
                    return Err(js(format!("D3D12 {kind} CBV: {bytes:?}")));
                }
            }
        }
        phase("12 fence signals x10000")?;
        for value in 1..=10_000 {
            queue.signal(&fence, value).map_err(js)?;
        }
        device.submit(renderer).map_err(js)?;
        phase("12 fence completion")?;
        renderer.wait().await.map_err(js)?;
        phase("")?;
        if fence.completed_value() != 10_000 {
            return Err(js(format!("D3D12 signals: {}", fence.completed_value())));
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_11on12_d2d_present(
        &mut self,
        phase: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::abi::{Export, Interface, Process, ReturnValue},
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let renderer = &mut self.renderer;
        let mut h = FeatureLevelGuest {
            width: PointerWidth::Bits64,
            memory: [0; 2048],
            interfaces: Vec::new(),
            window: None,
        };
        let mut p = Process::new(Factory::new(vec![AdapterDesc::new(324)]).map_err(js)?);
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, renderer, $obj, $slot, $args)
                    .await
                    .map_err(|error| {
                        js(format!(
                            "11on12 D2D line {} slot {}: {error:?}",
                            line!(),
                            $slot
                        ))
                    })?
            };
        }
        macro_rules! export {
            ($method:ident,$args:expr) => {{
                let f = h.export_frame($args);
                let result = p
                    .invoke_export(&mut h, renderer, Export::$method, f)
                    .await
                    .map_err(js)?;
                if result.value != ReturnValue::HResult(0) {
                    return Err(js(format!("{}: {result:?}", stringify!($method))));
                }
            }};
        }
        p.bind_d3d12_device(&mut h, renderer, 0, 64).map_err(js)?;
        let native = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::CommandQueue12.iid());
        call!(native, 8, &[128, 80, 64]);
        let queue = h.pointer(64).map_err(js)?;
        p.bind_d3d11_on12_device(&mut h, renderer, native, &[queue], 0, 64)
            .map_err(js)?;
        let wrapper = h.pointer(64).map_err(js)?;
        call!(wrapper, 40, &[64]);
        let immediate = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::On12_2.iid());
        call!(wrapper, 0, &[80, 64]);
        let bridge = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::DxgiDevice.iid());
        call!(wrapper, 0, &[80, 64]);
        let dxgi = h.pointer(64).map_err(js)?;
        export!(D2D1CreateDevice, &[dxgi as u32, 0, 64, 0]);
        let d2d = h.pointer(64).map_err(js)?;
        call!(d2d, 4, &[0, 64]);
        let ctx = h.pointer(64).map_err(js)?;
        h.words(288, &[1f32, 0., 0., 1.].map(f32::to_bits));
        call!(ctx, 8, &[288, 0, 64]);
        let brush = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::DxgiFactory8.iid());
        export!(CreateDxgiFactory2, &[0, 80, 64, 0]);
        let factory = h.pointer(64).map_err(js)?;
        h.words(160, &[4, 4, 28, 0, 1, 0, 0x20, 2, 0, 3, 3, 0, 0]);
        call!(factory, 34, &[queue, 160, 0, 64]);
        let chain = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::Fence12.iid());
        call!(native, 36, &[0, 1, 80, 64]);
        let fence12 = h.pointer(64).map_err(js)?;
        call!(native, 31, &[fence12, 0, 0x10000000, 0, 64]);
        let token = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::Device5.iid());
        call!(wrapper, 0, &[80, 64]);
        let d5 = h.pointer(64).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::Fence.iid());
        call!(d5, 67, &[token, 80, 64]);
        let fence11 = h.pointer(64).map_err(js)?;
        p.close_shared_fence_handle(token).map_err(js)?;
        h.memory[80..96].copy_from_slice(&Interface::DeviceContext4.iid());
        call!(immediate, 0, &[80, 64]);
        let c4 = h.pointer(64).map_err(js)?;
        let phase = |name: &str| modern_phase(phase, name);
        let mut value = 0;
        for extent in [4, 6] {
            h.memory[80..96].copy_from_slice(&Interface::Resource12.iid());
            call!(chain, 9, &[0, 80, 64]);
            let backing = h.pointer(64).map_err(js)?;
            h.memory[80..96].copy_from_slice(&Interface::Texture2D.iid());
            call!(bridge, 3, &[backing, 128, 4, 0, 80, 224]);
            let wrapped = h.pointer(224).map_err(js)?;
            h.memory[80..96].copy_from_slice(&Interface::DxgiSurface.iid());
            call!(wrapped, 0, &[80, 64]);
            let surface = h.pointer(64).map_err(js)?;
            call!(ctx, 62, &[surface, 0, 64]);
            let bitmap = h.pointer(64).map_err(js)?;
            h.words(304, &[0f32, 0., 2., 4.].map(f32::to_bits));
            h.words(320, &[0f32, 1., 0., 1.].map(f32::to_bits));
            let before = renderer.statistics();
            // Flip chains rotate. Reuse this fixed DXGI image after each
            // complete rotation; only the last image is staged for validation.
            for i in 0..if extent == 4 { 22 } else { 1 } {
                value += 1;
                phase(if extent != 4 {
                    "on12 direct2d resized"
                } else if i == 0 {
                    "on12 direct2d first"
                } else {
                    "on12 direct2d warm"
                })?;
                call!(queue, 14, &[fence12, value]);
                call!(c4, 148, &[fence11, value]);
                call!(bridge, 5, &[224, 1]);
                call!(ctx, 74, &[bitmap]);
                call!(ctx, 48, &[]);
                call!(ctx, 47, &[320]);
                call!(ctx, 17, &[304, brush]);
                call!(ctx, 49, &[0, 0]);
                call!(ctx, 74, &[0]);
                call!(bridge, 4, &[224, 1]);
                call!(immediate, 111, &[]);
                phase("on12 present")?;
                call!(chain, 8, &[0, 0]);
                phase("on12 completion")?;
                renderer.wait().await.map_err(js)?;
                phase("")?;
                if call!(fence11, 8, &[]) != value {
                    return Err(js("shared frame fence did not advance"));
                }
                if extent == 4 && i < 21 {
                    // Rotate the second buffer out, not part of this measurement.
                    call!(chain, 8, &[0, 0]);
                    renderer.wait().await.map_err(js)?;
                }
            }
            if renderer.statistics().readbacks != before.readbacks {
                return Err(js("11on12 D2D hidden readback"));
            }
            // Explicit staging read follows Present and is outside the copy budget.
            call!(bridge, 5, &[224, 1]);
            h.words(352, &[extent, 4, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0]);
            call!(wrapper, 5, &[352, 0, 64]);
            let staging = h.pointer(64).map_err(js)?;
            call!(immediate, 47, &[staging, wrapped]);
            call!(immediate, 14, &[staging, 0, 1, 0, 480]);
            let bytes = h.pointer(480).map_err(js)? as usize;
            let pitch = u32::from_le_bytes(h.memory[488..492].try_into().unwrap()) as usize;
            for y in 0..4 {
                for x in 0..extent as usize {
                    let expected = if x < 2 {
                        [255, 0, 0, 255]
                    } else {
                        [0, 255, 0, 255]
                    };
                    let offset = bytes + y * pitch + 4 * x;
                    if h.memory[offset..offset + 4] != expected {
                        return Err(js(format!(
                            "11on12 D2D overlay {extent}, {x},{y}: {:?}",
                            &h.memory[offset..offset + 4]
                        )));
                    }
                }
            }
            call!(immediate, 15, &[staging, 0]);
            call!(bridge, 4, &[224, 1]);
            call!(immediate, 111, &[]);
            if p.invoke(&mut h, renderer, chain, 13, &[2, 6, 4, 0, 0])
                .await
                != Err(ringdx::direct3d11::Error::INVALID_CALL)
            {
                return Err(js("live wrapped D2D target failed to block resize"));
            }
            for object in [staging, surface, wrapped, backing, bitmap] {
                call!(object, 2, &[]);
            }
            if extent == 4 {
                phase("on12 resize")?;
                call!(chain, 13, &[2, 6, 4, 0, 0]);
                phase("")?;
            }
        }
        p.retire(&mut h);
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d12_stages(&mut self, phase: &js_sys::Function) -> Result<(), JsValue> {
        d3d12::measure_stages(&mut self.renderer, phase).await
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn measure_d3d10_geometry(
        &mut self,
        phase: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::abi::{Export, Process, ReturnValue},
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let renderer = &mut self.renderer;
        let mut h = FeatureLevelGuest {
            width: PointerWidth::Bits64,
            memory: [0; 2048],
            interfaces: vec![],
            window: None,
        };
        let mut p = Process::new(Factory::new(vec![AdapterDesc::new(322)]).map_err(js)?);
        let frame = h.export_frame(&[0, 0, 0, 0, 29, 24]);
        let status = p
            .invoke_export(&mut h, renderer, Export::D3D10CreateDevice, frame)
            .await
            .map_err(js)?;
        if status.value != ReturnValue::HResult(0) {
            return Err(js(format!("D3D10 geometry {status:?}")));
        }
        let d = h.pointer(24).map_err(js)?;
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                p.invoke(&mut h, renderer, $obj, $slot, $args)
                    .await
                    .map_err(|e| js(format!("D3D10 geometry slot {}: {e:?}", $slot)))?
            };
        }
        const PRIMITIVES: u32 = 32;
        let [vs, _] = modern_shader_bytes::draw_auto_stream_shaders(u32::MAX);
        h.memory[1024..1024 + vs.len()].copy_from_slice(&vs);
        call!(d, 79, &[1024, vs.len() as u64, 64]);
        let vertex = h.pointer(64).map_err(js)?;
        call!(d, 7, &[vertex]);
        h.memory[384..396].copy_from_slice(b"SV_Position\0");
        h.memory[400..406].copy_from_slice(b"COLOR\0");
        h.words(416, &[384, 0, 0, 4 << 8, 400, 0, 0, 4 << 8]);
        h.words(256, &[32 * 128 * PRIMITIVES, 0, 0x11, 0, 0]);
        call!(d, 71, &[256, 0, 480]);
        h.words(256, &[6, 0]);
        call!(d, 87, &[256, 64]);
        let query = h.pointer(64).map_err(js)?;
        for (input, topology, count) in [(1, 1, 1), (1, 1, 4), (1, 1, 128), (4, 10, 4), (6, 12, 4)]
        {
            let code = modern_shader_bytes::geometry_output_count(input, count);
            h.memory[1024..1024 + code.len()].copy_from_slice(&code);
            call!(d, 81, &[1024, code.len() as u64, 416, 2, 32, 64]);
            let geometry = h.pointer(64).map_err(js)?;
            call!(d, 17, &[geometry]);
            call!(d, 18, &[topology]);
            for _ in 0..2 {
                h.words(496, &[0]);
                call!(d, 27, &[1, 480, 496]);
                let before = renderer.statistics().readbacks;
                modern_phase(phase, &format!("10 GS {input} inputs x{count}"))?;
                call!(query, 7, &[]);
                call!(d, 9, &[u64::from(PRIMITIVES * input), 0]);
                call!(d, 27, &[0, 0, 0]);
                call!(d, 70, &[]);
                modern_phase(phase, "")?;
                if renderer.statistics().readbacks != before {
                    return Err(js("D3D10 GS internal readback"));
                }
                call!(query, 8, &[]);
                renderer.wait().await.map_err(js)?;
                let expected = [u64::from(PRIMITIVES * count); 2];
                let mut status = 1;
                for _ in 0..16 {
                    status = call!(query, 9, &[512, 16, 0]);
                    if status == 0 {
                        break;
                    }
                    renderer.wait().await.map_err(js)?;
                }
                if status != 0 || h.memory[512..528] != bytemuck::bytes_of(&expected)[..] {
                    return Err(js(format!(
                        "D3D10 GS {input} x{count}: {status} {:?}",
                        &h.memory[512..528]
                    )));
                }
            }
        }
        p.retire(&mut h);
        Ok(())
    }
}
