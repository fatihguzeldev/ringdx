#[wasm_bindgen]
impl Probe {
    pub async fn verify_wide_d3d11(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        let window = 75;
        self.renderer
            .register_present_window(window, canvas)
            .map_err(js)?;
        let result = async {
            for streams in [16, 32] {
                for gpu in [false, true] {
                    verify_vertex_streams(&mut self.renderer, window, capture, gpu, streams)
                        .await?;
                }
            }
            Ok(())
        }
        .await;
        let cleanup = self.renderer.unregister_present_window(window).map_err(js);
        result.and(cleanup)
    }
}

async fn verify_vertex_streams(
    renderer: &mut Renderer,
    window: u64,
    capture: &js_sys::Function,
    via_compute: bool,
    streams: usize,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage, Device, InputElement},
        dxgi,
        graphics::{
            Cull, Renderer as Render,
            modern::{VertexFormat, Viewport},
            programmable::{Assembly, IndexWidth},
        },
    };

    const SEMANTICS: [&str; 32] = [
        "POSITION", "C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9", "C10", "C11", "C12",
        "C13", "C14", "C15", "C16", "C17", "C18", "C19", "C20", "C21", "C22", "C23", "C24", "C25",
        "C26", "C27", "C28", "C29", "C30", "C31",
    ];
    if renderer.modern_vertex_streams() < streams as u32 {
        return Err(js("D3D11 cannot consume 32 logical input streams"));
    }
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).map_err(js)?;
    let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
    let mut chain = factory
        .create_swap_chain(
            device.dxgi_device(),
            renderer,
            dxgi::SwapChainDesc {
                width: 4,
                height: 4,
                format: PixelFormat::Abgr8888,
                buffer_count: 1,
                effect: dxgi::SwapEffect::Discard,
                output: dxgi::Output::Window {
                    handle: window,
                    extent: [4, 4],
                },
            },
        )
        .await
        .map_err(js)?;
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).map_err(js)?)
        .map_err(js)?;
    let target = device.create_render_target_view(&texture).map_err(js)?;
    let context = device.immediate_context();
    context.set_render_target(Some(&target)).map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 4.,
            height: 4.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
    let vertex_shader = device
        .create_vertex_shader(&modern_shader_bytes::wide_vertex_shader(
            &SEMANTICS[..streams],
        ))
        .map_err(js)?;
    let pixel_shader = device
        .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
        .map_err(js)?;
    context
        .set_vertex_shader(Some(&vertex_shader))
        .map_err(js)?;
    context.set_pixel_shader(Some(&pixel_shader)).map_err(js)?;

    let make = |bind, bytes: &[u8]| {
        device
            .create_buffer(
                BufferDesc {
                    byte_width: bytes.len() as u32,
                    bind,
                    usage: BufferUsage::Immutable,
                },
                Some(bytes),
            )
            .map_err(js)
    };
    let vertices: [[f32; 4]; 5] = [
        [0., 0., 0., 1.],
        [0., 0., 0., 1.],
        [-1., 1., 0., 1.],
        [3., 1., 0., 1.],
        [-1., -3., 0., 1.],
    ];
    let position = if via_compute {
        let position = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        let output = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                None,
            )
            .map_err(js)?;
        let uav = device
            .create_buffer_unordered_access_view(&output, 0..4)
            .map_err(js)?;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader())
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&uav))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        // Updating an unused vertex leaves the draw oracle unchanged and makes the whole buffer GPU-resident.
        context
            .copy_buffer_region_with_renderer(renderer, &position, 0, &output, 0..4)
            .map_err(js)?;
        position
    } else {
        make(BufferBind::VERTEX, bytemuck::bytes_of(&vertices))?
    };
    let indices = make(BufferBind::INDEX, bytemuck::cast_slice(&[99u16, 3, 4, 5]))?;
    context
        .set_vertex_buffer(0, Some(&position), 16, 0)
        .map_err(js)?;
    context
        .set_index_buffer(Some(&indices), IndexWidth::U16, 0)
        .map_err(js)?;
    for slot in 1..=14 {
        let color = [0., 0.5f32 / 16.0, 0.5 / 16.0, 0.25 / 16.0, 1.0 / 16.0];
        let buffer = make(BufferBind::VERTEX, bytemuck::bytes_of(&color))?;
        context
            .set_vertex_buffer(slot, Some(&buffer), 0, 4)
            .map_err(js)?;
    }
    let zero = make(BufferBind::VERTEX, &[0; 16])?;
    let last = streams - 1;
    for slot in 15..last {
        context
            .set_vertex_buffer(slot as u32, Some(&zero), 0, 0)
            .map_err(js)?;
    }
    let rows: [[f32; 5]; 5] = [
        [0.; 5],
        [0.; 5],
        [0., 0.0625, 0.0625, 0.03125, 0.125],
        [0., 0.0625, 0.0625, 0.03125, 0.125],
        [0., 0.0625, 0.0625, 0.03125, 0.125],
    ];
    let buffer = make(BufferBind::VERTEX, bytemuck::bytes_of(&rows))?;
    context
        .set_vertex_buffer(last as u32, Some(&buffer), 20, 4)
        .map_err(js)?;

    let mut elements = SEMANTICS[..streams]
        .iter()
        .enumerate()
        .map(|(slot, semantic)| InputElement {
            semantic,
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: slot as u32,
            offset: 0,
            per_instance: false,
        })
        .collect::<Vec<_>>();
    for indexed_instanced in [false, true] {
        elements[last].per_instance = indexed_instanced;
        let layout = device
            .create_input_layout(&elements, &vertex_shader)
            .map_err(js)?;
        context.set_input_layout(Some(&layout)).map_err(js)?;
        context
            .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
            .map_err(js)?;
        let draw = |renderer: &mut Renderer| {
            if indexed_instanced {
                context.draw_indexed_instanced(renderer, 3, 1, 1, -1, 2)
            } else {
                context.draw(renderer, 3, 2)
            }
        };
        draw(renderer).map_err(js)?;
        let before = renderer.statistics();
        for _ in 0..20 {
            draw(renderer).map_err(js)?;
        }
        let after = renderer.statistics();
        if after.geometry_bytes_uploaded != before.geometry_bytes_uploaded
            || after.cached_pipelines != before.cached_pipelines
        {
            return Err(js("D3D11 32-stream redraw repeated uploads or pipelines"));
        }
        chain.present(renderer, 0, 0).await.map_err(js)?;
        capture.call0(&JsValue::NULL)?;
    }
    Ok(())
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_modern_instance_steps(&mut self, paged: bool) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                Buffer, BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi,
            graphics::{
                Cull,
                modern::{PackedVertexFormat as P, VertexFormat, Viewport},
                programmable::{Assembly, IndexWidth},
            },
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(5)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let layout = [
            InputElement {
                semantic: "POSITION",
                semantic_index: 0,
                format: VertexFormat::Float4,
                slot: 0,
                offset: 0,
                per_instance: false,
            },
            InputElement {
                semantic: "COLOR",
                semantic_index: 0,
                format: VertexFormat::Float4,
                slot: 1,
                offset: 0,
                per_instance: true,
            },
        ];
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        let vertices = [[-1f32, 1., 0., 1.], [3., 1., 0., 1.], [-1., -3., 0., 1.]];
        let colors = [
            [0f32, 0., 0., 1.],
            [1., 0., 0., 1.],
            [0., 1., 0., 1.],
            [0., 0., 1., 1.],
        ];
        let make_buffer = |data: &[u8]| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: data.len() as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Default,
                    },
                    Some(data),
                )
                .map_err(js)
        };
        let vbuffer = make_buffer(bytemuck::bytes_of(&vertices))?;
        ctx.set_vertex_buffer(0, Some(&vbuffer), 16, 0)
            .map_err(js)?;
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device.create_render_target_view(&output).map_err(js)?;
        ctx.set_render_target(Some(&view)).map_err(js)?;
        let capture = device
            .create_texture_2d(
                Texture2DDesc {
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    bind: TextureBind(0),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let index = device
            .create_buffer(
                BufferDesc {
                    byte_width: 8,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&[99u16, 2, 3, 4])),
            )
            .map_err(js)?;
        let gpu_index = device.create_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind::INDEX,
                usage: BufferUsage::Default,
            },
            Some(bytemuck::bytes_of(&[99u32, 0, 3, 4])),
        ).map_err(js)?;
        let produced_index = device.create_storage_buffer(
            BufferDesc { byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            BufferLayout::Structured { stride: 4 }, None,
        ).map_err(js)?;
        let gpu_index_value = device.create_buffer_unordered_access_view(&produced_index, 0..1).map_err(js)?;
        let index_writer = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(2)).map_err(js)?;
        ctx.set_compute_shader(Some(&index_writer)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&gpu_index_value)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        ctx.copy_buffer_region_with_renderer(renderer, &gpu_index, 4, &produced_index, 0..4).map_err(js)?;
        let paged_stream_offset = 128 << 20;
        let first_instance = if paged { paged_stream_offset / 16 + 1 } else { 1 };
        let arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 44,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[
                    0xdeadbeefu32, 0, 3, 1, -2i32 as u32, first_instance, 0, 1, 1, -2i32 as u32, 2,
                ])),
            )
            .map_err(js)?;
        let writer = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(3))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&writer)).map_err(js)?;
        let submit_indirect = |renderer: &mut Renderer, offset, index: &Buffer, width| -> Result<(), JsValue> {
            let slot = offset / 4;
            let count = device.create_buffer_unordered_access_view(&arguments, slot..slot + 1).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
            ctx.set_index_buffer(Some(index), width, 0)
                .map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_indexed_instanced_indirect(renderer, &arguments, offset).map_err(js)?;
            let actual_reads = renderer.statistics().readbacks - reads;
            if actual_reads != 0 {
                return Err(js(format!("indexed draw at {offset}: {actual_reads} argument reads")));
            }
            ctx.set_index_buffer(None, IndexWidth::U16, 0).map_err(js)
        };

        if paged {
            let instances = device.create_buffer(
                BufferDesc {
                    byte_width: paged_stream_offset + size_of_val(&colors) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Default,
                },
                None,
            ).map_err(js)?;
            ctx.update_buffer_region(renderer, &instances, paged_stream_offset, bytemuck::bytes_of(&colors)).map_err(js)?;
            ctx.set_vertex_buffer(1, Some(&instances), 16, 0).map_err(js)?;
            let input = device.create_input_layout_with_step_rates(&layout, &[0, 2], &vertex).map_err(js)?;
            ctx.set_input_layout(Some(&input)).map_err(js)?;
            ctx.clear_render_target_view(renderer, &view, [0., 0., 0., 1.]).map_err(js)?;
            submit_indirect(renderer, 4, &gpu_index, IndexWidth::U32)?;
            ctx.copy_texture_2d(renderer, &capture, &output).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &capture, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != [0, 255, 0, 255] {
                return Err(js("Paged indirect input did not read the final instance rows"));
            }
            return map.unmap().map_err(js);
        }

        let portable_predicate = if paged {
            let predicate = device.create_occlusion_predicate().map_err(js)?;
            ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
            ctx.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
            Some(predicate)
        } else {
            None
        };
        for gpu_resident in [false, true] {
            let (draw_indices, width) = if gpu_resident { (&gpu_index, IndexWidth::U32) } else { (&index, IndexWidth::U16) };
            let instances = make_buffer(bytemuck::bytes_of(&colors))?;
            if gpu_resident {
                ctx.update_buffer_region(renderer, &instances, 16, bytemuck::bytes_of(&colors[1]))
                    .map_err(js)?;
            }
            ctx.set_vertex_buffer(1, Some(&instances), 16, 0)
                .map_err(js)?;
            for (step, expected) in [
                (0, [255, 0, 0, 255]),
                (1, [0, 0, 255, 255]),
                (2, [0, 255, 0, 255]),
            ] {
                let input = device
                    .create_input_layout_with_step_rates(&layout, &[0, step], &vertex)
                    .map_err(js)?;
                ctx.set_input_layout(Some(&input)).map_err(js)?;
                for indirect in [false, true] {
                    ctx.clear_render_target_view(renderer, &view, [0., 0., 0., 1.])
                        .map_err(js)?;
                    if indirect {
                        submit_indirect(renderer, 4, draw_indices, width)
                            .map_err(|error| js(format!("indirect instance step {step}: {error:?}")))?;
                    } else {
                        let reads = renderer.statistics().readbacks;
                        ctx.set_predication(portable_predicate.as_ref(), false).map_err(js)?;
                        ctx.draw_instanced(renderer, 3, 3, 0, 1).map_err(js)?;
                        ctx.set_predication(None, false).map_err(js)?;
                        if renderer.statistics().readbacks != reads {
                            return Err(js("Predicated portable instancing read the predicate on the CPU"));
                        }
                    }
                    ctx.copy_texture_2d(renderer, &capture, &output)
                        .map_err(js)?;
                    let data = ctx
                        .map_texture_2d(renderer, &capture, 0, 0, MapMode::Read)
                        .await
                        .map_err(js)?;
                    if data.bytes().unwrap()[..4] != expected {
                        return Err(js(format!(
                            "instance step {step} (GPU buffer={gpu_resident}, indirect={indirect}): {:?}",
                            &data.bytes().unwrap()[..4]
                        )));
                    }
                    data.unmap().map_err(js)?;
                }
            }
        }
        let half = [0.25f32, 0.5, 0.75, 1.]
            .map(|value| half::f16::from_f32(value).to_bits().to_le_bytes())
            .concat();
        let packed = [
            (P::Unorm8, 1, vec![128], [128, 0, 0, 255]),
            (P::Bgrx8Unorm, 3, vec![51, 102, 204, 7], [204, 102, 51, 255]),
            (P::Float16x4, 2, half, [64, 128, 191, 255]),
        ];
        for (format, offset, raw, expected) in packed {
            let mut bytes = vec![0x77; offset as usize];
            bytes.extend_from_slice(&raw.repeat(3));
            let colors = make_buffer(&bytes)?;
            let format = VertexFormat::Packed(format);
            let layout = device
                .create_input_layout(
                    &[
                        layout[0],
                        InputElement {
                            format,
                            per_instance: false,
                            ..layout[1]
                        },
                    ],
                    &vertex,
                )
                .map_err(js)?;
            ctx.set_input_layout(Some(&layout)).map_err(js)?;
            ctx.set_vertex_buffer(1, Some(&colors), raw.len() as u32, offset)
                .map_err(js)?;
            for gpu in [false, true] {
                let (draw_indices, width) = if gpu { (&gpu_index, IndexWidth::U32) } else { (&index, IndexWidth::U16) };
                if gpu {
                    ctx.update_buffer_region(renderer, &colors, 0, &bytes)
                        .map_err(js)?;
                }
                for indirect in [false, true] {
                    ctx.clear_render_target_view(renderer, &view, [0., 0., 0., 1.])
                        .map_err(js)?;
                    if indirect {
                        submit_indirect(renderer, 24, draw_indices, width)
                            .map_err(|error| js(format!("indirect packed IA {format:?}: {error:?}")))?;
                    } else {
                        ctx.draw(renderer, 3, 0).map_err(js)?;
                    }
                    ctx.copy_texture_2d(renderer, &capture, &output)
                        .map_err(js)?;
                    let data = ctx
                        .map_texture_2d(renderer, &capture, 0, 0, MapMode::Read)
                        .await
                        .map_err(js)?;
                    if data.bytes().unwrap()[..4] != expected {
                        return Err(js(format!(
                            "packed IA {format:?} (GPU buffer={gpu}, indirect={indirect}): {:?}",
                            &data.bytes().unwrap()[..4]
                        )));
                    }
                    data.unmap().map_err(js)?;
                }
            }
        }
        let mut cut_indices = vec![u32::MAX, 2, u32::MAX];
        cut_indices.extend(std::iter::repeat_n(2, 260));
        cut_indices.extend([u32::MAX, 2, 3, 4]);
        let cut_count = cut_indices.len() as u32 - 1;
        let cut_writer = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(cut_count)).map_err(js)?;
        let short_writer = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(cut_count - 1)).map_err(js)?;
        let instance_colors = make_buffer(bytemuck::bytes_of(&colors))?;
        ctx.set_vertex_buffer(1, Some(&instance_colors), 16, 0).map_err(js)?;
        let stepped = device.create_input_layout_with_step_rates(&layout, &[0, 2], &vertex).map_err(js)?;
        ctx.set_input_layout(Some(&stepped)).map_err(js)?;
        let narrow_cut_indices = cut_indices.iter().map(|&index| index as u16).collect::<Vec<_>>();
        for (bytes, width) in [
            (bytemuck::cast_slice(&narrow_cut_indices), IndexWidth::U16),
            (bytemuck::cast_slice(&cut_indices), IndexWidth::U32),
        ] {
            let cut_buffer = device.create_buffer(
                BufferDesc { byte_width: bytes.len() as u32, bind: BufferBind::INDEX, usage: BufferUsage::Default },
                Some(bytes),
            ).map_err(js)?;
            ctx.update_buffer_region(renderer, &cut_buffer, 0, &bytes[..4]).map_err(js)?;
            for (writer, expected) in [(&cut_writer, [0, 255, 0, 255]), (&short_writer, [0, 0, 0, 255])] {
                ctx.set_compute_shader(Some(writer)).map_err(js)?;
                ctx.clear_render_target_view(renderer, &view, [0., 0., 0., 1.]).map_err(js)?;
                submit_indirect(renderer, 4, &cut_buffer, width)?;
                ctx.copy_texture_2d(renderer, &capture, &output).map_err(js)?;
                let data = ctx.map_texture_2d(renderer, &capture, 0, 0, MapMode::Read).await.map_err(js)?;
                if data.bytes().unwrap()[..4] != expected {
                    return Err(js(format!("Indirect list cuts ({width:?}): {:?}, expected {expected:?}", &data.bytes().unwrap()[..4])));
                }
                data.unmap().map_err(js)?;
            }
        }

        ctx.set_topology(Some(Assembly::TriangleStrip)).map_err(js)?;
        let strip = [u32::MAX, 2, 3, 4, u32::MAX, 2, 3, 4];
        let narrow_strip = strip.map(|index| index as u16);
        for (bytes, width) in [
            (bytemuck::bytes_of(&narrow_strip), IndexWidth::U16),
            (bytemuck::bytes_of(&strip), IndexWidth::U32),
        ] {
            let first_word = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            let make_indices = |usage| device.create_buffer(
                BufferDesc { byte_width: bytes.len() as u32, bind: BufferBind::INDEX, usage },
                Some(bytes),
            ).map_err(js);
            let host_indices = make_indices(BufferUsage::Immutable)?;
            let gpu_indices = make_indices(BufferUsage::Default)?;
            let index_word = device.create_storage_buffer(
                BufferDesc { byte_width: 4, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                BufferLayout::Structured { stride: 4 }, None,
            ).map_err(js)?;
            let first_index = device.create_buffer_unordered_access_view(&index_word, 0..1).map_err(js)?;
            let produce_index = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(first_word)).map_err(js)?;
            ctx.set_compute_shader(Some(&produce_index)).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&first_index)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
            ctx.copy_buffer_region_with_renderer(renderer, &gpu_indices, 0, &index_word, 0..4).map_err(js)?;
            for (resident, indices) in [(false, &host_indices), (true, &gpu_indices)] {
                ctx.set_index_buffer(Some(indices), width, 0).map_err(js)?;
                let packet = device.create_indirect_buffer(
                    BufferDesc { byte_width: 24, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
                    Some(BufferLayout::Structured { stride: 4 }),
                    Some(bytemuck::bytes_of(&[0x7654_3210u32, 0, 3, 1, (-2i32) as u32, 1])),
                ).map_err(js)?;
                let count = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
                // Eight indices reach the robust-zero tail after both complete strips. Two
                // leave an incomplete triangle even though the backing still holds more indices.
                for (delta, expected) in [(8, [0, 255, 0, 255]), (0u32.wrapping_sub(6), [0, 0, 0, 255])] {
                    let produce = device.create_compute_shader(&modern_shader_bytes::compute_add_structured_word(delta)).map_err(js)?;
                    ctx.set_compute_shader(Some(&produce)).map_err(js)?;
                    ctx.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
                    ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
                    ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
                    ctx.clear_render_target_view(renderer, &view, [0., 0., 0., 1.]).map_err(js)?;
                    let reads = renderer.statistics().readbacks;
                    ctx.draw_indexed_instanced_indirect(renderer, &packet, 4).map_err(js)?;
                    if renderer.statistics().readbacks != reads {
                        return Err(js("Opaque stepped indexed strip mapped the GPU packet"));
                    }
                    ctx.copy_texture_2d(renderer, &capture, &output).map_err(js)?;
                    let data = ctx.map_texture_2d(renderer, &capture, 0, 0, MapMode::Read).await.map_err(js)?;
                    if data.bytes().unwrap()[..4] != expected {
                        return Err(js(format!("Opaque stepped indexed strip ({width:?}, GPU indices={resident}): {:?}, expected {expected:?}", &data.bytes().unwrap()[..4])));
                    }
                    data.unmap().map_err(js)?;
                }
            }
        }
        Ok(())
    }
}
