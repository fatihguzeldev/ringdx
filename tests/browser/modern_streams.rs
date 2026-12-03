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
    pub async fn verify_modern_instance_steps(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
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
        let arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 44,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                Some(BufferLayout::Structured { stride: 4 }),
                Some(bytemuck::bytes_of(&[
                    0xdeadbeefu32, 0, 3, 1, -2i32 as u32, 1, 0, 1, 1, -2i32 as u32, 2,
                ])),
            )
            .map_err(js)?;
        let writer = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(3))
            .map_err(js)?;
        ctx.set_compute_shader(Some(&writer)).map_err(js)?;
        for slot in [1, 6] {
            let count = device
                .create_buffer_unordered_access_view(&arguments, slot..slot + 1)
                .map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&count))
                .map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        }
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        let submit_indirect = async |renderer: &mut Renderer, offset, expected_reads| -> Result<(), JsValue> {
            ctx.set_index_buffer(Some(&index), IndexWidth::U16, 0)
                .map_err(js)?;
            let reads = renderer.statistics().readbacks;
            if expected_reads != 0 {
                ctx.draw_indexed_instanced_indirect_with_readback(renderer, &arguments, offset).await
            } else {
                ctx.draw_indexed_instanced_indirect(renderer, &arguments, offset)
            }.map_err(js)?;
            let actual_reads = renderer.statistics().readbacks - reads;
            if actual_reads != expected_reads {
                return Err(js(format!("indexed draw at {offset}: {actual_reads} argument reads, expected {expected_reads}")));
            }
            ctx.set_index_buffer(None, IndexWidth::U16, 0).map_err(js)
        };

        let mut step_reads = 1;
        for gpu_resident in [false, true] {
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
                        submit_indirect(renderer, 4, step_reads).await
                            .map_err(|error| js(format!("indirect instance step {step}: {error:?}")))?;
                        step_reads = 0;
                    } else {
                        ctx.draw_instanced(renderer, 3, 3, 0, 1).map_err(js)?;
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
        let mut packed_reads = 1;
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
                if gpu {
                    ctx.update_buffer_region(renderer, &colors, 0, &bytes)
                        .map_err(js)?;
                }
                for indirect in [false, true] {
                    ctx.clear_render_target_view(renderer, &view, [0., 0., 0., 1.])
                        .map_err(js)?;
                    if indirect {
                        submit_indirect(renderer, 24, packed_reads).await
                            .map_err(|error| js(format!("indirect packed IA {format:?}: {error:?}")))?;
                        packed_reads = 0;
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
        Ok(())
    }
}
