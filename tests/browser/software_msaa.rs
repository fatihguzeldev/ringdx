struct CountedOcclusionProbe<'a>(&'a Renderer);

impl ringdx::graphics::Renderer for CountedOcclusionProbe<'_> {
    fn device_loss(&self) -> Option<ringdx::graphics::DeviceLoss> {
        self.0.device_loss()
    }

    fn supports_counted_occlusion(&self) -> bool {
        true
    }

    fn supports_occlusion_predicates(&self) -> bool {
        self.0.supports_occlusion_predicates()
    }

    fn supports_pipeline_statistics(&self) -> bool {
        // Isolated reduced-binding fixtures exercise counters below the public profile.
        true
    }

    fn supports_modern_draw(&self) -> bool {
        self.0.supports_modern_draw()
    }

    fn d3d11_3_raster_capabilities(&self) -> ringdx::graphics::modern::RasterCapabilities {
        self.0.d3d11_3_raster_capabilities()
    }

    fn device_limits(&self) -> ringdx::graphics::DeviceLimits {
        self.0.device_limits()
    }

    fn modern_vertex_streams(&self) -> u32 {
        self.0.modern_vertex_streams()
    }

    fn modern_texture_support(
        &self,
        format: PixelFormat,
    ) -> ringdx::graphics::modern::TextureSupport {
        self.0.modern_texture_support(format)
    }

    fn draw(&mut self, _: ringdx::graphics::Draw<'_>) -> Result<(), ringdx::graphics::RenderError> {
        unreachable!("the probe only supplies device creation capabilities")
    }

    fn clear(&mut self, _: Clear<'_>) -> Result<(), ringdx::graphics::RenderError> {
        unreachable!("the probe only supplies device creation capabilities")
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_software_msaa(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, ConservativeRasterizationMode,
                CpuAccess, DepthStencilDesc, Device, InputElement, MapMode, OutputUav, OutputUavSlot, RasterizerDesc,
                RasterizerOptions, SamplerDesc, StreamOutputElement, StreamOutputTarget,
                Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi,
            graphics::{
                AddressMode, Compare, Cull, StencilOp, StencilState, TypedFormat,
                modern::{Filter, VertexFormat, Viewport},
                programmable::{Assembly, FillMode, IndexWidth},
            },
            shaders::{ShaderStage, dxbc::ResourceStage},
        };
        let renderer = &mut self.renderer;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).map_err(js)?;
        let device = Device::new(
            factory.enum_adapter(0).map_err(js)?,
            &CountedOcclusionProbe(renderer),
        );
        let ctx = device.immediate_context();
        for format in [28, 45] {
            if device
                .check_multisample_quality_levels(format, 8)
                .map_err(js)?
                != 1
            {
                return Err(js("D3D11 8x allocation support was not reported"));
            }
        }
        let desc = Texture2DDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let multisample = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let copy = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let snapshot = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                8,
            )
            .map_err(js)?;
        let resolved = device.create_texture_2d(desc, None).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let depth = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z24S8,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                8,
            )
            .map_err(js)?;
        let dsv = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
        let rtv = device.create_render_target_view(&multisample).map_err(js)?;
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_shader())
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::flat_pixel_shader())
            .map_err(js)?;
        let element = |semantic, offset| InputElement {
            semantic,
            semantic_index: 0,
            format: VertexFormat::Float4,
            slot: 0,
            offset,
            per_instance: false,
        };
        let layout = device
            .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
            .map_err(js)?;
        let vertices: [[f32; 8]; 3] = [
            [-1., -1., 0.5, 1., 0., 1., 0., 1.],
            [-1., 3., 0.5, 1., 0., 1., 0., 1.],
            [3., -1., 0.5, 1., 0., 1., 0., 1.],
        ];
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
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

        macro_rules! raster_error {
            () => {
                |error| js(format!("{}:{}: {error:?}", file!(), line!()))
            };
        }
        let shader_stencil = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_enable: false,
                stencil: Some(
                    [StencilState {
                        test: Compare::Equal,
                        fail: StencilOp::Keep,
                        depth_fail: StencilOp::Keep,
                        pass: StencilOp::Keep,
                        read_mask: 255,
                        write_mask: 255,
                    }; 2],
                ),
                ..Default::default()
            })
            .map_err(raster_error!())?;
        let stencil_arguments = device
            .create_indirect_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                None,
                Some(bytemuck::bytes_of(&[0u32, 1, 0, 0])),
            )
            .map_err(raster_error!())?;
        let vertex_count = device
            .create_typed_buffer_unordered_access_view(
                &stencil_arguments,
                TypedFormat::R32Uint,
                0..1,
            )
            .map_err(raster_error!())?;
        ctx.set_render_targets(Some(&rtv), Some(&dsv)).map_err(raster_error!())?;
        ctx.set_depth_stencil_state(Some(&shader_stencil), 1)
            .map_err(raster_error!())?;
        for (per_sample, early, red) in [(false, false, 255u8), (true, false, 32), (false, true, 0)]
        {
            let shader = device
                .create_pixel_shader(&modern_shader_bytes::stencil_reference_pixel_shader(
                    per_sample, early,
                ))
                .map_err(raster_error!())?;
            ctx.set_pixel_shader(Some(&shader)).map_err(raster_error!())?;
            ctx.clear_render_target_view(renderer, &rtv, [0., 0., 0., 1.])
                .map_err(raster_error!())?;
            ctx.clear_depth_stencil_view(renderer, &dsv, None, Some(3))
                .map_err(raster_error!())?;
            let readbacks = renderer.statistics().readbacks;
            ctx.clear_unordered_access_view_uint(renderer, &vertex_count, [3; 4])
                .map_err(raster_error!())?;
            ctx.draw_instanced_indirect(renderer, &stencil_arguments, 0)
                .map_err(raster_error!())?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(raster_error!())?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(raster_error!())?;
            if renderer.statistics().readbacks != readbacks {
                return Err(js("shader stencil reference read GPU-derived arguments"));
            }
            let map = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(raster_error!())?;
            let color = &map.bytes().unwrap()[..4];
            if color[0].abs_diff(red) > 1 || color[1..] != [0, 0, 255] {
                return Err(js(format!(
                    "shader stencil reference {per_sample}/{early}: {color:?}, expected red {red}"
                )));
            }
            map.unmap().map_err(raster_error!())?;
        }
        ctx.set_depth_stencil_state(None, 0).map_err(raster_error!())?;
        ctx.set_render_targets(Some(&rtv), None).map_err(raster_error!())?;
        let conservative_desc = RasterizerDesc { cull: Cull::None, ..Default::default() };
        let conservative = device
            .create_rasterizer_state2(
                conservative_desc,
                RasterizerOptions::default(),
                0,
                ConservativeRasterizationMode::On,
            )
            .map_err(raster_error!())?;
        let inner = device
            .create_pixel_shader(&modern_shader_bytes::inner_coverage_pixel_shader())
            .map_err(raster_error!())?;
        ctx.set_rasterizer_state(Some(&conservative)).map_err(raster_error!())?;
        type CoverageCase = ([f32; 3], [f32; 3], bool, bool, [u8; 4]);
        let tests: [CoverageCase; 4] = [
            // No standard 8x sample falls in this sliver.
            ([-0.984375, -0.953125, -0.984375], [1., 1., -1.], false, false, [0, 0, 0, 255]),
            ([-0.984375, -0.953125, -0.984375], [1., 1., -1.], true, true, [0, 255, 0, 255]),
            // All three vertices snap to a line, so the shader uses vertex zero's color.
            ([-0.45, -0.45, -0.45], [1., -1., 0.], true, false, [255, 0, 0, 255]),
            // A partial pixel was green above. This pixel is wholly inside the larger viewport.
            ([-1., -1., 3.], [-1., 3., -1.], true, true, [255, 255, 0, 255]),
        ];
        for (index, (x, y, enabled, reads_inner, expected)) in tests.into_iter().enumerate() {
            let primitive: [[f32; 8]; 3] = std::array::from_fn(|i| {
                [x[i], y[i], 0.5, 1., if i == 0 { 1. } else { 0. }, if i == 0 { 0. } else { 1. }, 0., 1.]
            });
            let stream = device
                .create_buffer(
                    BufferDesc {
                        byte_width: size_of_val(&primitive) as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Immutable,
                    },
                    Some(bytemuck::bytes_of(&primitive)),
                )
                .map_err(raster_error!())?;
            let (origin, extent) = if index == 3 { (-1., 4.) } else { (0., 2.) };
            ctx.set_viewport(Some(Viewport { x: origin, y: origin, width: extent, height: extent, near: 0., far: 1. })).map_err(raster_error!())?;
            ctx.set_vertex_buffer(0, Some(&stream), 32, 0).map_err(raster_error!())?;
            ctx.set_rasterizer_state(enabled.then_some(&conservative)).map_err(raster_error!())?;
            if !enabled { ctx.set_cull_mode(Cull::None).map_err(raster_error!())?; }
            ctx.set_pixel_shader(Some(if reads_inner { &inner } else { &pixel })).map_err(raster_error!())?;
            ctx.clear_render_target_view(renderer, &rtv, [0., 0., 0., 1.]).map_err(raster_error!())?;
            let readbacks = renderer.statistics().readbacks;
            ctx.clear_unordered_access_view_uint(renderer, &vertex_count, [3; 4]).map_err(raster_error!())?;
            ctx.draw_instanced_indirect(renderer, &stencil_arguments, 0).map_err(raster_error!())?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(raster_error!())?;
            ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(raster_error!())?;
            if renderer.statistics().readbacks != readbacks {
                return Err(js("conservative raster read GPU-derived arguments"));
            }
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(raster_error!())?;
            let color = &map.bytes().unwrap()[..4];
            if color != expected {
                return Err(js(format!("conservative raster case {index}: {color:?}, expected {expected:?}")));
            }
            map.unmap().map_err(raster_error!())?;
        }
        let distance_vertex = device.create_vertex_shader(&modern_shader_bytes::distance_vertex_shader()).map_err(raster_error!())?;
        let distance_layout = device.create_input_layout(
            &[element("POSITION", 0), element("DISTANCE", 16)], &distance_vertex,
        ).map_err(raster_error!())?;
        let planes = vertices.map(|[x, y, z, w, ..]| [x, y, z, w, x, 1., 1., 1.]);
        let plane_stream = device.create_buffer(
            BufferDesc { byte_width: size_of_val(&planes) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable },
            Some(bytemuck::bytes_of(&planes)),
        ).map_err(raster_error!())?;
        ctx.set_input_layout(Some(&distance_layout)).map_err(raster_error!())?;
        ctx.set_vertex_shader(Some(&distance_vertex)).map_err(raster_error!())?;
        ctx.set_vertex_buffer(0, Some(&plane_stream), 32, 0).map_err(raster_error!())?;
        ctx.set_pixel_shader(Some(&inner)).map_err(raster_error!())?;
        ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 1., height: 1., near: 0., far: 1. })).map_err(raster_error!())?;
        ctx.clear_render_target_view(renderer, &rtv, [0., 0., 0., 1.]).map_err(raster_error!())?;
        let reads = renderer.statistics().readbacks;
        ctx.draw_instanced_indirect(renderer, &stencil_arguments, 0).map_err(raster_error!())?;
        ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(raster_error!())?;
        ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(raster_error!())?;
        if renderer.statistics().readbacks != reads { return Err(js("conservative user clipping read GPU arguments")); }
        let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(raster_error!())?;
        let clipped = &map.bytes().unwrap()[..4];
        if clipped[0] != 0 || clipped[1].abs_diff(128) > 1 || clipped[2..] != [0, 255] {
            return Err(js(format!("conservative user clipping should leave four of eight samples: {clipped:?}")));
        }
        map.unmap().map_err(raster_error!())?;

        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(raster_error!())?;
        ctx.set_rasterizer_state(None).map_err(raster_error!())?;
        ctx.set_cull_mode(Cull::None).map_err(raster_error!())?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(raster_error!())?;

        let routed_layers = device.create_texture_2d_array(desc, 2, None).map_err(raster_error!())?;
        let routed_target = device.create_render_target_view_at_layers(&routed_layers, 0, 0..2).map_err(raster_error!())?;
        let routed_vertex = device.create_vertex_shader(&modern_shader_bytes::routed_vertex_shader(1, 1)).map_err(raster_error!())?;
        let routed_layout = device.create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &routed_vertex).map_err(raster_error!())?;
        let (hull, domain) = modern_shader_bytes::routed_domain_shaders(1, 1);
        let hull = device.create_hull_shader(&hull).map_err(raster_error!())?;
        let domain = device.create_domain_shader(&domain).map_err(raster_error!())?;
        ctx.set_viewports(&[
            Viewport { x: 0., y: 0., width: 0., height: 2., near: 0., far: 1. },
            Viewport { x: 1., y: 0., width: 1., height: 2., near: 0., far: 1. },
        ]).map_err(raster_error!())?;
        ctx.set_render_targets(Some(&routed_target), None).map_err(raster_error!())?;
        for tessellated in [false, true] {
            if tessellated {
                ctx.set_input_layout(Some(&layout)).map_err(raster_error!())?;
                ctx.set_vertex_shader(Some(&vertex)).map_err(raster_error!())?;
                ctx.set_hull_shader(Some(&hull)).map_err(raster_error!())?;
                ctx.set_domain_shader(Some(&domain)).map_err(raster_error!())?;
                ctx.set_patch_topology(Some(3)).map_err(raster_error!())?;
            } else {
                ctx.set_input_layout(Some(&routed_layout)).map_err(raster_error!())?;
                ctx.set_vertex_shader(Some(&routed_vertex)).map_err(raster_error!())?;
            }
            for opaque in [false, true] {
                ctx.clear_render_target_view(renderer, &routed_target, [0., 0., 1., 1.]).map_err(raster_error!())?;
                let reads = renderer.statistics().readbacks;
                if opaque {
                    ctx.clear_unordered_access_view_uint(renderer, &vertex_count, [3; 4]).map_err(raster_error!())?;
                    ctx.draw_instanced_indirect(renderer, &stencil_arguments, 0)
                        .map_err(|error| js(format!("VS/DS viewport indirect, tessellated={tessellated}: {error:?}")))?;
                } else {
                    ctx.draw(renderer, 3, 0)
                        .map_err(|error| js(format!("VS/DS viewport direct, tessellated={tessellated}: {error:?}")))?;
                }
                if renderer.statistics().readbacks != reads {
                    return Err(js("VS/DS viewport and layer routing read GPU-derived arguments"));
                }
                for layer in 0..2 {
                    ctx.copy_texture_region_at_layer(renderer, (&staging, 0, 0, [0, 0]), (&routed_layers, 0, layer, None)).map_err(raster_error!())?;
                    let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(raster_error!())?;
                    let bytes = map.bytes().unwrap();
                    let expected = if layer == 0 { [0, 0, 255, 255] } else { [0, 255, 0, 255] };
                    if bytes[..4] != [0, 0, 255, 255] || bytes[4..8] != expected {
                        return Err(js(format!("VS/DS routing tessellated={tessellated} opaque={opaque}, layer {layer}: {:?}", &bytes[..8])));
                    }
                    map.unmap().map_err(raster_error!())?;
                }
            }
        }
        ctx.set_hull_shader(None).map_err(raster_error!())?;
        ctx.set_domain_shader(None).map_err(raster_error!())?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(raster_error!())?;

        let layer_vertex = device.create_vertex_shader(&modern_shader_bytes::routed_vertex_shader_with_color_layer()).map_err(raster_error!())?;
        let layer_pixel = device.create_pixel_shader(&modern_shader_bytes::layered_rasterizer_ordered_uav_shader()).map_err(raster_error!())?;
        let layer_layout = device.create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &layer_vertex).map_err(raster_error!())?;
        let mut layer_input = vertices.repeat(2);
        for vertex in &mut layer_input[..3] { vertex[4] = 1.; }
        let layer_stream = device.create_buffer(
            BufferDesc { byte_width: 192, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable },
            Some(bytemuck::cast_slice(&layer_input)),
        ).map_err(raster_error!())?;
        let layer_buffer = device.create_storage_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            BufferLayout::Raw,
            Some(bytemuck::bytes_of(&[0u32; 4])),
        ).map_err(raster_error!())?;
        let layer_uav = device.create_buffer_unordered_access_view(&layer_buffer, 0..4).map_err(raster_error!())?;
        let layer_readback = device.create_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read) },
            None,
        ).map_err(raster_error!())?;
        ctx.set_input_layout(Some(&layer_layout)).map_err(raster_error!())?;
        ctx.set_vertex_shader(Some(&layer_vertex)).map_err(raster_error!())?;
        ctx.set_pixel_shader(Some(&layer_pixel)).map_err(raster_error!())?;
        ctx.set_vertex_buffer(0, Some(&layer_stream), 32, 0).map_err(raster_error!())?;
        ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 1., height: 1., near: 0., far: 1. })).map_err(raster_error!())?;
        ctx.set_output_merger(Some((&[Some(&routed_target)], None)), Some((1, &[
            OutputUavSlot { view: Some(OutputUav::Buffer(&layer_uav)), initial_count: u32::MAX },
        ]))).map_err(raster_error!())?;
        let reads = renderer.statistics().readbacks;
        ctx.clear_unordered_access_view_uint(renderer, &vertex_count, [6; 4]).map_err(raster_error!())?;
        ctx.draw_instanced_indirect(renderer, &stencil_arguments, 0).map_err(raster_error!())?;
        ctx.copy_buffer_with_renderer(renderer, &layer_readback, &layer_buffer).map_err(raster_error!())?;
        if renderer.statistics().readbacks != reads { return Err(js("layered ROV read GPU-derived arguments")); }
        let map = ctx.map_buffer_with_renderer(renderer, &layer_readback, MapMode::Read).await.map_err(raster_error!())?;
        let ordered = &map.bytes().unwrap()[..4];
        if ordered != 2u32.to_le_bytes() {
            return Err(js(format!("layered ROV submission order: {ordered:?}")));
        }
        map.unmap().map_err(raster_error!())?;
        ctx.set_output_merger(Some((&[Some(&rtv)], Some(&dsv))), Some((1, &[
            OutputUavSlot { view: None, initial_count: u32::MAX },
        ]))).map_err(raster_error!())?;
        ctx.set_input_layout(Some(&layout)).map_err(raster_error!())?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(raster_error!())?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(raster_error!())?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(raster_error!())?;
        ctx.set_viewport(Some(Viewport { x: 0., y: 0., width: 2., height: 2., near: 0., far: 1. })).map_err(raster_error!())?;

        let mut indirect_vertices = [[2., 2., 0.5, 1., 1., 1., 1., 1.]; 3].to_vec();
        indirect_vertices.extend(vertices.repeat(129));
        let last = indirect_vertices.len() - 3;
        for vertex in &mut indirect_vertices[last..] {
            vertex[4..].copy_from_slice(&[1., 0., 0., 1.]);
        }
        let indirect_stream = device.create_buffer(
            BufferDesc {
                byte_width: (indirect_vertices.len() * size_of::<[f32; 8]>()) as u32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::cast_slice(&indirect_vertices)),
        ).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&indirect_stream), 32, 0).map_err(js)?;
        let arguments = device.create_indirect_buffer(
            BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            None,
            Some(bytemuck::bytes_of(&[0u32, 0, 2, 3, 5])),
        ).map_err(js)?;
        let aligned_arguments = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Default },
            None,
            None,
        ).map_err(js)?;
        let wrapping_starts = device.create_indirect_buffer(
            BufferDesc { byte_width: 8, bind: BufferBind(0), usage: BufferUsage::Default },
            None,
            Some(bytemuck::bytes_of(&[u32::MAX - 2, u32::MAX])),
        ).map_err(|error| js(format!("Software wrapping indirect arguments: {error:?}")))?;
        let count_source = device.create_buffer(
            BufferDesc { byte_width: 8, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default },
            None,
        ).map_err(js)?;
        let counts = device.create_typed_buffer_unordered_access_view(&arguments, TypedFormat::R32Uint, 0..2).map_err(js)?;
        let source = device.create_typed_buffer_shader_resource_view(&count_source, TypedFormat::R32Uint, 0..2).map_err(js)?;
        let compute = device.create_compute_shader(&modern_shader_bytes::compute_typed_buffer_shader()).map_err(js)?;
        ctx.set_compute_shader(Some(&compute)).map_err(js)?;
        ctx.set_compute_shader_resource(4, Some(&source)).map_err(js)?;
        let constant_pixel = device.create_pixel_shader(&modern_shader_bytes::constant_pixel_shader()).map_err(js)?;
        let packed_pixel = device.create_pixel_shader(&modern_shader_bytes::full_constant_shader(true, 0)).map_err(js)?;
        let sampled_pixel = device.create_pixel_shader(&modern_shader_bytes::sample_pixel_shader(3)).map_err(js)?;
        let constant_bytes = [0.0f32, 0., 0., 1.];
        let constant = device.create_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::CONSTANT, usage: BufferUsage::Immutable },
            Some(bytemuck::bytes_of(&constant_bytes)),
        ).map_err(js)?;
        let packed_bytes = [0.0f32, 0., 0., 0., 0.25, 0., 0.5, 0.];
        let packed = device.create_buffer(
            BufferDesc { byte_width: 32, bind: BufferBind::CONSTANT, usage: BufferUsage::Immutable },
            Some(bytemuck::bytes_of(&packed_bytes)),
        ).map_err(js)?;
        let color_source = device.create_texture_2d(
            Texture2DDesc {
                width: 1,
                height: 1,
                bind: TextureBind::SHADER_RESOURCE,
                ..desc
            },
            Some(&[TextureData { bytes: &[23, 67, 181, 255], row_pitch: 4 }]),
        ).map_err(js)?;
        let color_view = device.create_shader_resource_view(&color_source, 0, 1).map_err(js)?;
        let sampler = device.create_sampler_state(SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Point,
            u: AddressMode::Clamp,
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: f32::MAX,
        }).map_err(js)?;
        ctx.set_constant_buffer(ShaderStage::Pixel, 1, Some(&constant)).map_err(js)?;
        ctx.set_constant_buffer(ShaderStage::Pixel, 13, Some(&packed)).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&color_view)).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler)).map_err(js)?;
        let one_sample = device.create_render_target_view(&resolved).map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        for (shader, target, samples, vertices, expected, expected_pixel, suppress) in [
            (&pixel, &one_sample, 1, 3, 8, [0, 255, 0, 255], false),
            (&pixel, &rtv, 8, 129 * 3, 8256, [255, 0, 0, 255], false),
            (&pixel, &rtv, 8, 0, 0, [0, 0, 255, 255], false),
            (&pixel, &rtv, 8, 3, 0, [0, 0, 255, 255], true),
            (&constant_pixel, &rtv, 8, 3, 64, [0, 0, 0, 255], false),
            (&packed_pixel, &rtv, 8, 3, 64, [64, 255, 128, 255], false),
            (&sampled_pixel, &rtv, 8, 3, 64, [181, 67, 23, 255], false),
            (&pixel, &rtv, 8, 9, 64, [0, 255, 0, 255], false),
        ] {
            // The shader copies a resource value, so the destination count cannot be inferred from DXBC literals.
            ctx.update_buffer(&count_source, bytemuck::bytes_of(&[0u32, vertices])).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&counts)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
            ctx.set_pixel_shader(Some(shader)).map_err(js)?;
            ctx.set_render_target(Some(target)).map_err(js)?;
            ctx.set_blend_state(None, None, u32::MAX).map_err(js)?;
            ctx.clear_render_target_view(renderer, target, [0., 0., 1., 1.]).map_err(js)?;
            if vertices == 9 {
                ctx.copy_buffer_region_with_renderer(renderer, &arguments, 12, &wrapping_starts, 0..8).map_err(js)?;
            }
            let (args, offset) = if vertices > 3 {
                ctx.copy_buffer_region_with_renderer(renderer, &aligned_arguments, 0, &arguments, 4..20).map_err(js)?;
                (&aligned_arguments, 0)
            } else {
                (&arguments, 4)
            };
            if suppress {
                let predicate = device.create_occlusion_predicate().map_err(js)?;
                ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
                ctx.end_occlusion_predicate(renderer, &predicate).map_err(js)?;
                ctx.set_predication(Some(&predicate), false).map_err(js)?;
            }
            ctx.begin_occlusion_query(&query).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_instanced_indirect(renderer, args, offset)
                .map_err(|err| js(format!("Software indirect {vertices} vertices at {samples}x: {err:?}")))?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Software indirect draw read its GPU packet back"));
            }
            ctx.set_predication(None, false).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let actual = observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?;
            if actual != Some(expected) {
                return Err(js(format!("Numeric software indirect samples: {actual:?}, expected {expected}")));
            }
            if samples != 1 {
                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(js)?;
            }
            ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != expected_pixel {
                return Err(js(format!("Software indirect color {:?}, expected {expected_pixel:?}", &map.bytes().unwrap()[..4])));
            }
            map.unmap().map_err(js)?;
        }
        let indexed_positions = [
            [-1.0f32, 1., 0.5, 1.],
            [-1., -1., 0.5, 1.],
            [1., 1., 0.5, 1.],
            [1., -1., 0.5, 1.],
        ];
        let separate_positions = device.create_buffer(
            BufferDesc { byte_width: size_of_val(&indexed_positions) as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable },
            Some(bytemuck::bytes_of(&indexed_positions)),
        ).map_err(js)?;
        let colors = [99u8, 0, 0, 0, 255, 99, 0, 255, 0, 255, 99, 255, 0, 0, 255];
        let separate_colors = device.create_buffer(
            BufferDesc { byte_width: colors.len() as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable },
            Some(&colors),
        ).map_err(js)?;
        let indexed_layout = device.create_input_layout_with_step_rates(
            &[
                element("POSITION", 0),
                InputElement { slot: 1, format: VertexFormat::Unorm8x4, per_instance: true, ..element("COLOR", 0) },
            ],
            &[0, 2],
            &vertex,
        ).map_err(js)?;
        let create_indices = |bytes: &[u8]| device.create_buffer(
            BufferDesc { byte_width: bytes.len() as u32, bind: BufferBind::INDEX, usage: BufferUsage::Immutable },
            Some(bytes),
        ).map_err(js);
        let strip_indices = create_indices(bytemuck::bytes_of(&[99u16, 99, 1, 2, 3, 4, u16::MAX, 1, 2, 3, 4, u16::MAX, 1]))?;
        let list_indices = create_indices(bytemuck::bytes_of(&[99u32, 99, 1, 2, 3, u32::MAX, 1, 2, 3, 1]))?;
        let indexed_args = device.create_indirect_buffer(
            BufferDesc { byte_width: 24, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            None,
            Some(bytemuck::bytes_of(&[0u32, 0, 3, 1, (-1i32) as u32, 1])),
        ).map_err(js)?;
        let indexed_counts = device.create_typed_buffer_unordered_access_view(&indexed_args, TypedFormat::R32Uint, 0..2).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_input_layout(Some(&indexed_layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&separate_positions), 16, 0).map_err(js)?;
        ctx.set_vertex_buffer(1, Some(&separate_colors), 5, 1).map_err(js)?;
        ctx.set_render_target(Some(&rtv)).map_err(js)?;
        let pipeline_stats = device.create_pipeline_statistics_query()
            .map_err(|error| js(format!("Software indexed pipeline statistics query creation: {error:?}")))?;
        for (topology, input, width, index_offset, count, samples) in [
            (Assembly::TriangleStrip, &strip_indices, IndexWidth::U16, 2, 4, 96),
            (Assembly::TriangleStrip, &strip_indices, IndexWidth::U16, 2, 11, 192),
            // Four samples lie on the excluded top-left triangle diagonal, leaving 14 out of 32.
            (Assembly::Triangles, &list_indices, IndexWidth::U32, 4, 8, 2 * 3 * 14),
        ] {
            ctx.update_buffer(&count_source, bytemuck::bytes_of(&[0u32, count])).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, Some(&indexed_counts)).map_err(js)?;
            ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
            ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
            ctx.set_topology(Some(topology)).map_err(js)?;
            ctx.set_index_buffer(Some(input), width, index_offset).map_err(js)?;
            ctx.begin_pipeline_statistics(&pipeline_stats).map_err(js)?;
            ctx.draw_indexed_instanced(renderer, count, 3, 1, -1, 1)
                .map_err(|error| js(format!("Direct indexed software {topology:?} count {count}: {error:?}")))?;
            ctx.end_pipeline_statistics(renderer, &pipeline_stats).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let direct_stats = observe_query(renderer, || ctx.get_pipeline_statistics(&pipeline_stats))
                .await.map_err(|error| js(format!("Direct indexed software statistics: {error:?}")))?;
            ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.]).map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.begin_pipeline_statistics(&pipeline_stats).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_indexed_instanced_indirect(renderer, &indexed_args, 4)
                .map_err(|error| js(format!("Opaque indexed software {topology:?} count {count}: {error:?}")))?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Indexed software raster read GPU argument bytes"));
            }
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.end_pipeline_statistics(renderer, &pipeline_stats).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            let actual = observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?;
            if actual != Some(samples) {
                return Err(js(format!("Indexed software {topology:?} count {count}: {actual:?}, expected {samples} samples")));
            }
            let stats = observe_query(renderer, || ctx.get_pipeline_statistics(&pipeline_stats))
                .await.map_err(|error| js(format!("Opaque indexed software statistics: {error:?}")))?;
            if stats.is_none() || stats != direct_stats {
                return Err(js(format!("Opaque indexed software {topology:?} statistics: {stats:?}, direct {direct_stats:?}")));
            }
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != [255, 0, 0, 255] {
                return Err(js(format!("Indexed software {topology:?} color: {:?}", &map.bytes().unwrap()[..4])));
            }
            map.unmap().map_err(js)?;
        }
        ctx.set_index_buffer(None, IndexWidth::U16, 0).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(1, None, 0, 0).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        let wide_names: Vec<_> = ["POSITION".to_owned(), "COLOR".to_owned()].into_iter()
            .chain((2..32).map(|slot| format!("EXTRA{slot}"))).collect();
        let wide_names: Vec<_> = wide_names.iter().map(String::as_str).collect();
        let wide_shader = device.create_vertex_shader(&modern_shader_bytes::wide_vertex_shader(&wide_names)).map_err(js)?;
        let wide_attributes: Vec<_> = wide_names.iter().enumerate().map(|(slot, semantic)| InputElement {
            slot: slot as u32, per_instance: slot != 0, ..element(semantic, 0)
        }).collect();
        let wide_layout = device.create_input_layout(&wide_attributes, &wide_shader).map_err(js)?;
        let packed_test_positions = vertices.map(|[x, y, z, w, _, _, _, _]| [x, y, z, w]);
        let make_vertex_data = |bytes: &[u8]| device.create_buffer(
            BufferDesc { byte_width: bytes.len() as u32, bind: BufferBind::VERTEX, usage: BufferUsage::Immutable },
            Some(bytes),
        ).map_err(js);
        let wide_positions = make_vertex_data(bytemuck::bytes_of(&packed_test_positions))?;
        let wide_color = make_vertex_data(bytemuck::bytes_of(&[1.0f32, 0., 0., 1.]))?;
        let wide_empty = make_vertex_data(&[0; 16])?;
        let vertex_constant = device.create_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind::CONSTANT, usage: BufferUsage::Immutable },
            Some(bytemuck::bytes_of(&[1.0f32, 0.25, 1., 1.])),
        ).map_err(js)?;
        let constant_vertex = device.create_vertex_shader(&modern_shader_bytes::constant_vertex_shader()).map_err(js)?;
        let raster_args = device.create_indirect_buffer(
            BufferDesc { byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Default },
            None, None,
        ).map_err(js)?;
        ctx.update_buffer(&count_source, bytemuck::bytes_of(&[0u32, 3])).map_err(js)?;
        let raster_writer_args = device.create_indirect_buffer(
            BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            None, Some(bytemuck::bytes_of(&[0u32, 0, 1, 0, 0])),
        ).map_err(js)?;
        let raster_writer = device.create_typed_buffer_unordered_access_view(&raster_writer_args, TypedFormat::R32Uint, 0..2).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&raster_writer)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        ctx.copy_buffer_region_with_renderer(renderer, &raster_args, 0, &raster_writer_args, 4..20).map_err(js)?;

        ctx.set_vertex_buffer(0, Some(&wide_positions), 16, 0).map_err(js)?;
        ctx.set_vertex_buffer(1, Some(&wide_color), 16, 0).map_err(js)?;
        for slot in 2..32 {
            ctx.set_vertex_buffer(slot, Some(&wide_empty), 16, 0).map_err(js)?;
        }
        for (shader, input, expected, wide) in [
            (&wide_shader, &wide_layout, [255, 0, 0, 255], true),
            (&constant_vertex, &layout, [0, 64, 0, 255], false),
        ] {
            if !wide {
                ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
                ctx.set_constant_buffer(ShaderStage::Vertex, 1, Some(&vertex_constant)).map_err(js)?;
            }
            ctx.set_vertex_shader(Some(shader)).map_err(js)?;
            ctx.set_input_layout(Some(input)).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.]).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_instanced_indirect(renderer, &raster_args, 0)
                .map_err(|error| js(format!("Opaque software input test, 32 streams={wide}: {error:?}")))?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Software raster vertex input test read GPU argument bytes"));
            }
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != expected {
                return Err(js(format!("Opaque software input test, 32 streams={wide}: {:?}", &map.bytes().unwrap()[..4])));
            }
            map.unmap().map_err(js)?;
        }
        ctx.set_constant_buffer(ShaderStage::Vertex, 1, None).map_err(js)?;
        for slot in 1..32 {
            ctx.set_vertex_buffer(slot, None, 0, 0).map_err(js)?;
        }
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 2, None).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, None).map_err(js)?;
        ctx.set_constant_buffer(ShaderStage::Pixel, 13, None).map_err(js)?;
        ctx.set_constant_buffer(ShaderStage::Pixel, 1, None).map_err(js)?;
        ctx.set_compute_shader_resource(4, None).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;

        let raw_argument_desc = BufferDesc {
            byte_width: 16, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
        };
        let raw_arguments = device.create_indirect_buffer(raw_argument_desc, Some(BufferLayout::Raw), None).map_err(js)?;
        let argument_uav = device.create_buffer_unordered_access_view(&raw_arguments, 0..1).map_err(js)?;
        let raw_input = device.create_storage_buffer(
            BufferDesc { byte_width: 4, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Immutable },
            BufferLayout::Raw, Some(bytemuck::bytes_of(&0.5f32)),
        ).map_err(js)?;
        let raw_srv = device.create_buffer_shader_resource_view(&raw_input, 0..1).map_err(js)?;
        let argument_staging = device.create_buffer(
            BufferDesc { bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..raw_argument_desc },
            None,
        ).map_err(js)?;
        ctx.set_stage_buffer_resource(ResourceStage::Pixel, 0, Some(&raw_srv)).map_err(js)?;
        for slots in [1, 32] {
            let resource_pixel = device.create_pixel_shader(&modern_shader_bytes::pixel_buffer_srv_file(slots, true)).map_err(js)?;
            ctx.set_pixel_shader(Some(&resource_pixel)).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &raw_arguments, &raster_args).map_err(js)?;
            let slot = OutputUavSlot { view: Some(OutputUav::Buffer(&argument_uav)), initial_count: u32::MAX };
            ctx.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &[slot]))).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.]).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_instanced_indirect(renderer, &raw_arguments, 0)
                .map_err(|error| js(format!("Software pixel indirect with {slots} SRVs: {error:?}")))?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Software pixel resources read opaque GPU arguments"));
            }
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(js)?;
            let map = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if map.bytes().unwrap()[..4] != [128, 0, 0, 255] {
                return Err(js(format!("Software pixel indirect with {slots} SRVs color: {:?}", &map.bytes().unwrap()[..4])));
            }
            map.unmap().map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &argument_staging, &raw_arguments).map_err(js)?;
            let map = ctx.map_buffer_with_renderer(renderer, &argument_staging, MapMode::Read).await.map_err(js)?;
            let expected = [0.5f32.to_bits(), 1, 0, 0];
            if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
                return Err(js(format!("Software pixel indirect with {slots} SRVs arguments: {:?}", map.bytes())));
            }
            map.unmap().map_err(js)?;
        }
        ctx.set_output_merger(None, Some((1, &[OutputUavSlot { view: None, initial_count: u32::MAX }]))).map_err(js)?;
        ctx.set_stage_buffer_resource(ResourceStage::Pixel, 0, None).map_err(js)?;
        ctx.set_pixel_shader(None).map_err(js)?;
        ctx.set_render_targets(None, Some(&dsv)).map_err(js)?;
        ctx.clear_depth_stencil_view(renderer, &dsv, Some(1.), None).map_err(js)?;
        for expected in [32, 0] {
            let depth_query = device.create_occlusion_query().map_err(js)?;
            ctx.begin_occlusion_query(&depth_query).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_instanced_indirect(renderer, &raster_args, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &depth_query).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque depth-only draw read GPU arguments or query results"));
            }
            let passed = observe_query(renderer, || ctx.get_occlusion_query_data(&depth_query)).await?;
            if passed != Some(expected) {
                return Err(js(format!("Opaque depth-only raster count: {passed:?}, expected {expected}")));
            }
        }
        ctx.set_render_targets(None, None).map_err(js)?;

        let vertex_texture = device.create_texture_2d(Texture2DDesc {
            width: 1, height: 1, bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET, ..desc
        }, None).map_err(js)?;
        let vertex_view = device.create_shader_resource_view(&vertex_texture, 0, 1).map_err(js)?;
        let clear_vertex = device.create_render_target_view(&vertex_texture).map_err(js)?;
        ctx.clear_render_target_view(renderer, &clear_vertex, [0.5, 0.25, 0., 1.]).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Vertex, 4, Some(&vertex_view)).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&color_view)).map_err(js)?;
        ctx.set_sampler(ShaderStage::Vertex, 2, Some(&sampler)).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 2, Some(&sampler)).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 0, Some(&sampler)).map_err(js)?;
        let conditional = device.create_pixel_shader(&modern_shader_bytes::conditional_sample_pixel_shader(false)).map_err(js)?;
        let atlas_pixel = device.create_pixel_shader(&modern_shader_bytes::wide_sampled_atlas_shader()).map_err(js)?;
        for (sample, shader, expected) in [
            (false, &pixel, [0, 0, 0, 0]),
            (true, &pixel, [128, 64, 0, 255]),
            (true, &conditional, [23, 67, 181, 255]),
            (true, &atlas_pixel, [115, 0, 0, 255]),
        ] {
            let textured = device.create_vertex_shader(&modern_shader_bytes::textured_vertex_shader(sample)).map_err(js)?;
            let position_layout = device.create_input_layout(&[element("POSITION", 0)], &textured).map_err(js)?;
            ctx.set_vertex_shader(Some(&textured)).map_err(js)?;
            ctx.set_input_layout(Some(&position_layout)).map_err(js)?;
            ctx.set_render_target(Some(&rtv)).map_err(js)?;
            ctx.set_pixel_shader(Some(shader)).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.]).map_err(js)?;
            let statistics = device.create_pipeline_statistics_query().map_err(js)?;
            ctx.begin_pipeline_statistics(&statistics).map_err(js)?;
            let reads = renderer.statistics().readbacks;
            ctx.draw_instanced_indirect(renderer, &raster_args, 0)
                .map_err(|error| js(format!("Opaque textured VS sample={sample}, expected {expected:?}: {error:?}")))?;
            ctx.end_pipeline_statistics(renderer, &statistics).map_err(js)?;
            if renderer.statistics().readbacks != reads {
                return Err(js("Opaque textured VS read GPU arguments or statistics"));
            }
            let counters = observe_query(renderer, || ctx.get_pipeline_statistics(&statistics)).await?;
            if counters.is_none_or(|result| result.ia_vertices != 3 || result.vs_invocations != 3) {
                return Err(js(format!("Opaque textured VS statistics: {counters:?}")));
            }
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0)).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved).map_err(js)?;
            let read = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap()[..4] != expected {
                return Err(js(format!("Opaque textured VS expected {expected:?}, got {:?}", &read.bytes().unwrap()[..4])));
            }
            read.unmap().map_err(js)?;
        }
        ctx.set_shader_resource(ShaderStage::Vertex, 4, None).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, None).map_err(js)?;
        ctx.set_sampler(ShaderStage::Vertex, 2, None).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 2, None).map_err(js)?;
        ctx.set_sampler(ShaderStage::Pixel, 0, None).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;

        let bytes = bytemuck::bytes_of(&vertices).repeat(129);
        let feedback = device.create_buffer(
            BufferDesc {
                byte_width: bytes.len() as u32, bind: BufferBind::VERTEX | BufferBind::STREAM_OUTPUT,
                usage: BufferUsage::Default,
            },
            Some(&bytes),
        ).map_err(js)?;
        let fields = ["SV_Position", "COLOR"].map(|semantic| StreamOutputElement {
            semantic: Some(semantic), semantic_index: 0, first_component: 0, components: 4, output_slot: 0,
        });
        let stream = device.create_geometry_shader_with_stream_output(
            &modern_shader_bytes::vertex_shader(), &fields, &[32], false,
        ).map_err(js)?;
        ctx.set_render_target(None).map_err(js)?;
        ctx.set_geometry_shader(Some(&stream)).map_err(js)?;
        ctx.set_stream_output_targets(&[Some(StreamOutputTarget { buffer: &feedback, offset: 0 })]).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.set_stream_output_targets(&[]).map_err(js)?;
        ctx.set_geometry_shader(None).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&feedback), 32, 0).map_err(js)?;
        ctx.set_render_target(Some(&rtv)).map_err(js)?;
        ctx.begin_occlusion_query(&query).map_err(js)?;
        let reads = renderer.statistics().readbacks;
        ctx.draw_auto(renderer).map_err(|err| js(format!("Software DrawAuto: {err:?}")))?;
        if renderer.statistics().readbacks != reads {
            return Err(js("Software DrawAuto read its stream cursor on the host"));
        }
        ctx.end_occlusion_query(renderer, &query).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let actual = observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?;
        if actual != Some(32) {
            return Err(js(format!("Software DrawAuto consumed records after its cursor: {actual:?}")));
        }
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;

        ctx.set_render_targets(Some(&rtv), Some(&dsv)).map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
            .map_err(js)?;
        ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.75), Some(3))
            .map_err(js)?;
        let state = |comparison, face, pass| {
            device
                .create_depth_stencil_state(DepthStencilDesc {
                    depth_compare: comparison,
                    stencil: Some(
                        [StencilState {
                            test: face,
                            fail: StencilOp::Keep,
                            depth_fail: StencilOp::Keep,
                            pass,
                            read_mask: 255,
                            write_mask: 255,
                        }; 2],
                    ),
                    ..Default::default()
                })
                .map_err(js)
        };
        let replace = state(Compare::Less, Compare::Always, StencilOp::Replace)?;
        let equal = state(Compare::Equal, Compare::Equal, StencilOp::Keep)?;
        let less = state(Compare::Less, Compare::Equal, StencilOp::Keep)?;
        let predicate = device.create_occlusion_predicate().map_err(js)?;
        let outer = device.create_occlusion_query().map_err(js)?;
        let query = device.create_occlusion_query().map_err(js)?;
        ctx.begin_occlusion_query(&outer).map_err(js)?;
        for (mask, depth_state, stencil_ref, expected, passed) in [
            (0x81, &replace, 7, [191, 64, 0, 255], 8),
            (0xff, &equal, 3, [191, 64, 0, 255], 0),
            (0xff, &less, 3, [0, 255, 0, 255], 24),
        ] {
            ctx.set_depth_stencil_state(Some(depth_state), stencil_ref)
                .map_err(js)?;
            ctx.set_blend_state(None, None, mask).map_err(js)?;
            ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.end_occlusion_predicate(renderer, &predicate)
                .map_err(js)?;
            if passed == 8 {
                if ctx
                    .get_occlusion_predicate_data(&predicate)
                    .map_err(js)?
                    .is_some()
                {
                    return Err(js(
                        "software mutation fixture did not exercise a pending predicate",
                    ));
                }
                let skipped = device.create_texture_2d(desc, None).map_err(js)?;
                let skipped_view = device.create_render_target_view(&skipped).map_err(js)?;
                let cleared = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
                let cleared_view = device.create_render_target_view(&cleared).map_err(js)?;
                let accepted = device.create_texture_2d(desc, None).map_err(js)?;
                ctx.clear_render_target_view(renderer, &skipped_view, [1., 0., 1., 1.])
                    .map_err(js)?;

                ctx.set_predication(Some(&predicate), true).map_err(js)?;
                ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.])
                    .map_err(js)?;
                ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.), Some(0))
                    .map_err(js)?;
                ctx.copy_texture_2d(renderer, &copy, &multisample)
                    .map_err(js)?;
                ctx.resolve_texture_2d(renderer, (&skipped, 0, 0), (&multisample, 0, 0))
                    .map_err(js)?;

                ctx.set_predication(Some(&predicate), false).map_err(js)?;
                ctx.clear_render_target_view(renderer, &cleared_view, [0., 0., 1., 1.])
                    .map_err(js)?;
                ctx.copy_texture_2d(renderer, &snapshot, &cleared)
                    .map_err(js)?;
                ctx.resolve_texture_2d(renderer, (&accepted, 0, 0), (&snapshot, 0, 0))
                    .map_err(js)?;
                ctx.set_predication(None, false).map_err(js)?;

                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&copy, 0, 0))
                    .map_err(js)?;
                for (source, expected) in [
                    (&skipped, [255, 0, 255, 255]),
                    (&resolved, [0, 0, 0, 0]),
                    (&accepted, [0, 0, 255, 255]),
                ] {
                    ctx.copy_texture_2d(renderer, &staging, source)
                        .map_err(js)?;
                    let map = ctx
                        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                        .await
                        .map_err(js)?;
                    if map
                        .bytes()
                        .unwrap()
                        .chunks_exact(4)
                        .any(|pixel| pixel != expected)
                    {
                        return Err(js(format!(
                            "software predicated mutation produced {:?}, expected {expected:?}",
                            map.bytes().unwrap()
                        )));
                    }
                    map.unmap().map_err(js)?;
                }
            }
            ctx.copy_texture_2d(renderer, &copy, &multisample)
                .map_err(js)?;
            if passed == 8 {
                ctx.copy_texture_2d(renderer, &snapshot, &multisample)
                    .map_err(js)?;
            }
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&copy, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let mapping = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if mapping
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|pixel| pixel != expected)
            {
                return Err(js(format!(
                    "D3D11 8x resolved to {:?}, expected {expected:?}",
                    mapping.bytes().unwrap()
                )));
            }
            mapping.unmap().map_err(js)?;
            if observe_query(renderer, || ctx.get_occlusion_predicate_data(&predicate)).await? != Some(passed != 0) {
                return Err(js(
                    "software 8x predicate differed from visible sample mask",
                ));
            }
            if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(passed) {
                return Err(js("software 8x query count differed from visible samples"));
            }
            if passed == 8 {
                ctx.set_predication(Some(&predicate), true).map_err(js)?;
                ctx.set_blend_state(None, None, u32::MAX).map_err(js)?;
                // Passing stencil and depth on the remaining samples would overwrite
                // their red color and increment the outer query without predication.
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.set_predication(None, false).map_err(js)?;
            }
        }
        ctx.end_occlusion_query(renderer, &outer).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if observe_query(renderer, || ctx.get_occlusion_query_data(&outer)).await? != Some(32) {
            return Err(js("software 8x query did not accumulate in draw order"));
        }
        let image = device
            .create_shader_resource_view(&snapshot, 0, 1)
            .map_err(js)?;
        let output = device.create_render_target_view(&resolved).map_err(js)?;
        ctx.set_render_targets(Some(&output), None).map_err(js)?;
        ctx.set_depth_stencil_state(None, 0).map_err(js)?;
        ctx.set_blend_state(None, None, u32::MAX).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&image))
            .map_err(js)?;
        for (sample, expected) in [
            (0, [0, 255, 0, 255]),
            (1, [255, 0, 0, 255]),
            (7, [0, 255, 0, 255]),
            (8, [0; 4]),
        ] {
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::multisample_texture_load_shader(
                    8, sample,
                ))
                .map_err(js)?;
            ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if read
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|pixel| pixel != expected)
            {
                return Err(js(format!(
                    "D3D11 8x LoadMS sample {sample} produced {:?}, expected {expected:?}",
                    read.bytes().unwrap()
                )));
            }
            read.unmap().map_err(js)?;
        }
        ctx.set_shader_resource(ShaderStage::Pixel, 4, None)
            .map_err(js)?;
        let a2c = device
            .create_blend_state_targets(ringdx::direct3d11::BlendTargetsDesc {
                alpha_to_coverage: true,
                ..Default::default()
            })
            .map_err(js)?;
        ctx.set_render_targets(Some(&rtv), None).map_err(js)?;
        for (alpha, mask, count, expected) in [
            (0., u32::MAX, 0, [255, 0, 0, 255]),
            (0.5, 0x55, 8, [191, 64, 0, 223]),
            (1., u32::MAX, 32, [0, 255, 0, 255]),
            (f32::NAN, u32::MAX, 0, [255, 0, 0, 255]),
        ] {
            let blend_pixel = device
                .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([
                    0., 1., 0., alpha,
                ]))
                .map_err(js)?;
            ctx.set_pixel_shader(Some(&blend_pixel)).map_err(js)?;
            ctx.set_blend_state(Some(&a2c), None, mask).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
                .map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let map = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if map
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|color| color != expected)
                || observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(count)
            {
                return Err(js(format!(
                    "8x alpha-to-coverage at {alpha}: pixels {:?} and samples {:?}, expected {expected:?} and {count}",
                    map.bytes().unwrap(),
                    observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?,
                )));
            }
            map.unmap().map_err(js)?;
        }
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        for (samples, depth_format, expected) in [
            (1, PixelFormat::Z24S8, [0, 255, 0, 255]),
            (4, PixelFormat::Z16, [191, 64, 0, 255]),
            (4, PixelFormat::Z24S8, [191, 64, 0, 255]),
            (8, PixelFormat::Z32Float, [223, 32, 0, 255]),
            (8, PixelFormat::Z32FloatS8, [223, 32, 0, 255]),
        ] {
            if depth_format == PixelFormat::Z32FloatS8
                && device.check_format_support(20).map_err(js)? == 0
            {
                continue;
            }
            let fail = |error| {
                js(format!(
                    "{samples}x {depth_format:?} native sample bridge: {error:?}"
                ))
            };
            let native = if samples == 1 {
                device.create_texture_2d(desc, None)
            } else {
                device.create_multisampled_texture_2d(desc, samples)
            }
            .map_err(fail)?;
            let target = device.create_render_target_view(&native).map_err(fail)?;
            let with_stencil = depth_format.has_stencil();
            let depth_desc = Texture2DDesc {
                format: depth_format,
                bind: TextureBind::DEPTH_STENCIL,
                ..desc
            };
            let depth = if samples == 1 {
                device.create_texture_2d(depth_desc, None)
            } else {
                device.create_multisampled_texture_2d(depth_desc, samples)
            }
            .map_err(fail)?;
            let depth_view = device.create_depth_stencil_view(&depth, 0).map_err(fail)?;
            ctx.set_render_targets(Some(&target), Some(&depth_view))
                .map_err(fail)?;
            let packed_d24 = samples == 4 && depth_format == PixelFormat::Z24S8;
            if packed_d24 {
                ctx.set_depth_stencil_state(Some(&replace), 7)
                    .map_err(fail)?;
                ctx.set_blend_state(None, None, u32::MAX).map_err(fail)?;
                ctx.clear_depth_stencil_view(
                    renderer,
                    &depth_view,
                    Some(f32::from_bits(0.5f32.to_bits() + 1)),
                    Some(3),
                )
                .map_err(fail)?;
                ctx.begin_occlusion_predicate(&predicate).map_err(fail)?;
                ctx.draw(renderer, 3, 0).map_err(fail)?;
                ctx.end_occlusion_predicate(renderer, &predicate)
                    .map_err(fail)?;
                renderer.wait().await.map_err(js)?;
                if observe_query(renderer, || ctx.get_occlusion_predicate_data(&predicate)).await? != Some(false) {
                    return Err(js("4x D24 failed to compare at its quantized precision"));
                }
            }
            ctx.clear_depth_stencil_view(
                renderer,
                &depth_view,
                Some(if samples == 8 {
                    f32::from_bits(0.5f32.to_bits() + 1)
                } else {
                    0.75
                }),
                None,
            )
            .map_err(fail)?;
            if with_stencil {
                ctx.clear_depth_stencil_view(renderer, &depth_view, None, Some(3))
                    .map_err(fail)?;
            }
            ctx.set_depth_stencil_state(with_stencil.then_some(&replace), 7)
                .map_err(fail)?;
            ctx.clear_render_target_view(renderer, &target, [1., 0., 0., 1.])
                .map_err(fail)?;
            ctx.set_blend_state(None, None, 1 << (samples - 1))
                .map_err(fail)?;
            ctx.begin_occlusion_query(&query).map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.end_occlusion_query(renderer, &query).map_err(fail)?;
            if packed_d24 || depth_format == PixelFormat::Z32FloatS8 {
                let copied = device
                    .create_multisampled_texture_2d(depth_desc, samples)
                    .map_err(fail)?;
                ctx.copy_texture_2d(renderer, &copied, &depth)
                    .map_err(fail)?;
                let copied = device.create_depth_stencil_view(&copied, 0).map_err(fail)?;
                ctx.set_render_targets(Some(&target), Some(&copied))
                    .map_err(fail)?;
            }
            let depth_equal = if with_stencil {
                equal.clone()
            } else {
                device
                    .create_depth_stencil_state(DepthStencilDesc {
                        depth_compare: Compare::Equal,
                        ..Default::default()
                    })
                    .map_err(fail)?
            };
            ctx.set_depth_stencil_state(Some(&depth_equal), 7)
                .map_err(fail)?;
            ctx.begin_occlusion_predicate(&predicate).map_err(fail)?;
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            ctx.end_occlusion_predicate(renderer, &predicate)
                .map_err(fail)?;
            if samples != 1 {
                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&native, 0, 0))
                    .map_err(fail)?;
            }
            let source = if samples == 1 { &native } else { &resolved };
            ctx.copy_texture_2d(renderer, &staging, source)
                .map_err(fail)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(fail)?;
            if read
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|pixel| pixel != expected)
            {
                return Err(js(format!(
                    "software {samples}x raster did not preserve native sample colors: {:?}, expected {expected:?}",
                    read.bytes().unwrap(),
                )));
            }
            read.unmap().map_err(fail)?;
            if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(4)
                || observe_query(renderer, || ctx.get_occlusion_predicate_data(&predicate)).await? != Some(true)
            {
                return Err(js(format!(
                    "software {samples}x counted occlusion or restored depth/stencil differed"
                )));
            }
        }
        let depth32 = device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::Z32Float,
                    bind: TextureBind::DEPTH_STENCIL,
                    ..desc
                },
                8,
            )
            .map_err(js)?;
        let depth32 = device.create_depth_stencil_view(&depth32, 0).map_err(js)?;
        ctx.set_depth_stencil_state(None, 0).map_err(js)?;
        ctx.set_blend_state(None, None, u32::MAX).map_err(js)?;
        for view in [&dsv, &depth32] {
            ctx.set_render_targets(Some(&rtv), Some(view)).map_err(js)?;
            for (depth_bias, expected) in [(0, 0), (-1, 32)] {
                let state = device
                    .create_rasterizer_state(ringdx::direct3d11::RasterizerDesc {
                        depth_bias,
                        ..Default::default()
                    })
                    .map_err(js)?;
                ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
                ctx.clear_depth_stencil_view(renderer, view, Some(0.5), None)
                    .map_err(js)?;
                ctx.begin_occlusion_query(&query).map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.end_occlusion_query(renderer, &query).map_err(js)?;
                renderer.wait().await.map_err(js)?;
                if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(expected) {
                    return Err(js(format!(
                        "software depth bias {depth_bias} did not count {expected} samples"
                    )));
                }
            }
        }
        let mut sloped = vertices;
        sloped[0][2] = 0.25;
        sloped[1][2] = 0.25;
        sloped[2][2] = 0.75;
        let sloped = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&sloped) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&sloped)),
            )
            .map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&sloped), 32, 0).map_err(js)?;
        for (slope_scaled_depth_bias, expected) in [(0., 32), (1., 16)] {
            let state = device
                .create_rasterizer_state(ringdx::direct3d11::RasterizerDesc {
                    slope_scaled_depth_bias,
                    ..Default::default()
                })
                .map_err(js)?;
            ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
            ctx.clear_depth_stencil_view(renderer, &depth32, Some(0.5), None)
                .map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            renderer.wait().await.map_err(js)?;
            if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(expected) {
                return Err(js(format!(
                    "software slope bias {slope_scaled_depth_bias} did not count {expected} samples"
                )));
            }
        }
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        let mut outside_depth = vertices;
        for vertex in &mut outside_depth {
            vertex[2] = -0.5;
        }
        let outside_depth = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&outside_depth) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&outside_depth)),
            )
            .map_err(js)?;
        for samples in [1, 8] {
            let color = if samples == 1 {
                device.create_render_target_view(&resolved).map_err(js)?
            } else {
                rtv.clone()
            };
            let depth_desc = Texture2DDesc {
                format: PixelFormat::Z24S8,
                bind: TextureBind::DEPTH_STENCIL,
                ..desc
            };
            let depth = if samples == 1 {
                device.create_texture_2d(depth_desc, None)
            } else {
                device.create_multisampled_texture_2d(depth_desc, samples)
            }
            .map_err(js)?;
            let depth_view = device.create_depth_stencil_view(&depth, 0).map_err(js)?;
            ctx.set_render_targets(Some(&color), Some(&depth_view))
                .map_err(js)?;
            for (input, bias, clamp, clip, near, far, clear_depth, passes) in [
                (&outside_depth, 0, 0., true, 0., 1., 0.75, false),
                (&outside_depth, 0, 0., false, 0., 1., 0.75, true),
                (&outside_depth, 0, 0., false, 0.25, 0.75, 0.125, false),
                (&outside_depth, 0, 0., false, 0.25, 0.75, 0.75, true),
                (&buffer, 8_388_608, 0., true, 0., 1., 0.75, false),
                (&buffer, 8_388_608, 0.125, true, 0., 1., 0.75, true),
                (&buffer, -8_388_608, 0., true, 0., 1., 0.25, true),
                (&buffer, -8_388_608, -0.125, true, 0., 1., 0.25, false),
            ] {
                ctx.set_viewport(Some(Viewport {
                    x: 0.,
                    y: 0.,
                    width: 2.,
                    height: 2.,
                    near,
                    far,
                }))
                .map_err(js)?;
                let state = device
                    .create_rasterizer_state_with_options(
                        RasterizerDesc {
                            depth_bias: bias,
                            ..Default::default()
                        },
                        RasterizerOptions {
                            depth_clip_enable: clip,
                            depth_bias_clamp: clamp,
                            ..Default::default()
                        },
                    )
                    .map_err(js)?;
                ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
                ctx.set_vertex_buffer(0, Some(input), 32, 0).map_err(js)?;
                ctx.clear_render_target_view(renderer, &color, [1., 0., 0., 1.])
                    .map_err(js)?;
                ctx.clear_depth_stencil_view(renderer, &depth_view, Some(clear_depth), Some(0))
                    .map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                if samples == 8 {
                    ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                        .map_err(js)?;
                }
                ctx.copy_texture_2d(renderer, &staging, &resolved)
                    .map_err(js)?;
                let read = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let expected = if passes {
                    [0, 255, 0, 255]
                } else {
                    [255, 0, 0, 255]
                };
                if read
                    .bytes()
                    .ok_or_else(|| js("raster options readback missing"))?
                    .chunks_exact(4)
                    .any(|pixel| pixel != expected)
                {
                    return Err(js(format!(
                        "{samples}x clip={clip}, bias={bias}, clamp={clamp}, viewport depth {near}..{far}: expected {expected:?}"
                    )));
                }
                read.unmap().map_err(js)?;
            }
        }
        let position_depth = device
            .create_pixel_shader(&modern_shader_bytes::position_depth_pixel_shader())
            .map_err(js)?;
        let output_depth = device
            .create_pixel_shader(&modern_shader_bytes::mrt_depth_pixel_shader())
            .map_err(js)?;
        let unclipped = device
            .create_rasterizer_state_with_options(
                RasterizerDesc::default(),
                RasterizerOptions {
                    depth_clip_enable: false,
                    ..Default::default()
                },
            )
            .map_err(js)?;
        ctx.set_rasterizer_state(Some(&unclipped)).map_err(js)?;
        ctx.set_render_targets(Some(&rtv), Some(&dsv)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&outside_depth), 32, 0)
            .map_err(js)?;
        ctx.set_pixel_shader(Some(&position_depth)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.25,
            far: 0.75,
        }))
        .map_err(js)?;
        ctx.clear_render_target_view(renderer, &rtv, [0., 1., 0., 1.])
            .map_err(js)?;
        ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.75), None)
            .map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
            .map_err(js)?;
        ctx.copy_texture_2d(renderer, &staging, &resolved)
            .map_err(js)?;
        let read = ctx
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if read
            .bytes()
            .unwrap()
            .chunks_exact(4)
            .any(|pixel| pixel != [0, 0, 0, 255])
        {
            return Err(js(
                "8x pixel position Z was clamped when depth clipping was disabled",
            ));
        }
        read.unmap().map_err(js)?;
        ctx.set_pixel_shader(Some(&output_depth)).map_err(js)?;
        ctx.set_rasterizer_state(None).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.5,
            far: 0.75,
        }))
        .map_err(js)?;
        ctx.clear_depth_stencil_view(renderer, &dsv, Some(0.375), None)
            .map_err(js)?;
        ctx.begin_occlusion_query(&query).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(js)?;
        ctx.end_occlusion_query(renderer, &query).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(0) {
            return Err(js("8x pixel output Z bypassed the viewport depth clamp"));
        }
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        for samples in [4, 8] {
            let texture = device
                .create_multisampled_texture_2d(
                    Texture2DDesc {
                        format: PixelFormat::Z16,
                        bind: TextureBind::DEPTH_STENCIL,
                        ..desc
                    },
                    samples,
                )
                .map_err(js)?;
            let target = device.create_depth_stencil_view(&texture, 0).map_err(js)?;
            ctx.set_render_targets(None, Some(&target)).map_err(js)?;
            for (greater_equal, clear, expected) in [(true, 0.625, false), (false, 0.375, true)] {
                let shader = device
                    .create_pixel_shader(&modern_shader_bytes::conservative_depth_pixel_shader(
                        greater_equal,
                    ))
                    .map_err(js)?;
                ctx.set_pixel_shader(Some(&shader)).map_err(js)?;
                ctx.clear_depth_stencil_view(renderer, &target, Some(clear), None)
                    .map_err(js)?;
                ctx.begin_occlusion_predicate(&predicate).map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.end_occlusion_predicate(renderer, &predicate)
                    .map_err(js)?;
                renderer.wait().await.map_err(js)?;
                if observe_query(renderer, || ctx.get_occlusion_predicate_data(&predicate)).await? != Some(expected) {
                    return Err(js(format!(
                        "{samples}x conservative depth output: greater_equal={greater_equal}"
                    )));
                }
            }
        }
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let points: [[f32; 8]; 2] = [
            [0., 0., 0.5, 1., 0., 1., 0., 1.],
            [0., 0., 0.5, -1., 0., 0., 1., 1.],
        ];
        let points = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&points) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&points)),
            )
            .map_err(js)?;
        let front = StencilState {
            test: Compare::Always,
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: StencilOp::Keep,
            read_mask: 255,
            write_mask: 255,
        };
        let state = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_enable: false,
                stencil: Some([
                    front,
                    StencilState {
                        test: Compare::Never,
                        ..front
                    },
                ]),
                ..Default::default()
            })
            .map_err(js)?;
        ctx.set_render_targets(Some(&rtv), Some(&dsv)).map_err(js)?;
        ctx.set_depth_stencil_state(Some(&state), 0).map_err(js)?;
        ctx.set_topology(Some(Assembly::Points)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&points), 32, 0).map_err(js)?;
        for front_counter_clockwise in [false, true] {
            let state = device
                .create_rasterizer_state(RasterizerDesc {
                    cull: Cull::Clockwise,
                    front_counter_clockwise,
                    ..Default::default()
                })
                .map_err(js)?;
            ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
                .map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.draw(renderer, 2, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if read
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|pixel| pixel != [191, 64, 0, 255])
                || observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(8)
            {
                return Err(js("8x point sample coverage or front stencil differed"));
            }
            read.unmap().map_err(js)?;
        }
        let line: [[f32; 8]; 2] = [
            [-0.75, 0.25, 0.5, 1., 0., 1., 0., 1.],
            [0.75, 0.25, 0.5, 1., 0., 1., 0., 1.],
        ];
        let line = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&line) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&line)),
            )
            .map_err(js)?;
        ctx.set_topology(Some(Assembly::Lines)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&line), 32, 0).map_err(js)?;
        let red: [u8; 4] = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        for (multisample_enable, antialiased_line_enable, samples, expected) in [
            (false, false, 8, [green, red, red, red]),
            (
                false,
                true,
                32,
                [
                    [0, 255, 0, 143],
                    [0, 255, 0, 143],
                    [0, 255, 0, 48],
                    [0, 255, 0, 48],
                ],
            ),
            (
                true,
                false,
                18,
                [
                    [64, 191, 0, 255],
                    [64, 191, 0, 255],
                    [159, 96, 0, 255],
                    [159, 96, 0, 255],
                ],
            ),
        ] {
            let state = device
                .create_rasterizer_state_with_options(
                    RasterizerDesc::default(),
                    RasterizerOptions {
                        multisample_enable,
                        antialiased_line_enable,
                        ..Default::default()
                    },
                )
                .map_err(js)?;
            ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
                .map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.draw(renderer, 2, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = read.bytes().unwrap();
            let count = observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?;
            if actual != bytemuck::bytes_of(&expected) || count != Some(samples) {
                return Err(js(format!(
                    "8x line coverage: {actual:?}/{count:?}, expected {expected:?}/{samples}"
                )));
            }
            read.unmap().map_err(js)?;
        }
        let indices: [u16; 10] = [0, 1, u16::MAX, 1, 0, 0, u16::MAX, 0, 1, 0];
        let indices = device
            .create_buffer(
                BufferDesc {
                    byte_width: size_of_val(&indices) as u32,
                    bind: BufferBind::INDEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&indices)),
            )
            .map_err(js)?;
        ctx.set_rasterizer_state(None).map_err(js)?;
        ctx.set_index_buffer(Some(&indices), IndexWidth::U16, 0)
            .map_err(js)?;
        for (topology, first, count, expected) in [
            (Assembly::LineStrip, 0, 16, [green, green, red, red]),
            (Assembly::Lines, 5, 8, [green, red, red, red]),
        ] {
            ctx.set_topology(Some(topology)).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
                .map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            ctx.draw_indexed(renderer, 5, first, 0).map_err(js)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if read.bytes().unwrap() != bytemuck::bytes_of(&expected)
                || observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(count)
            {
                return Err(js(format!("8x indexed {topology:?} cut handling differed")));
            }
            read.unmap().map_err(js)?;
        }
        ctx.set_index_buffer(None, IndexWidth::U16, 0).map_err(js)?;
        let [a, b, c] = [
            [-1.75_f32, 0.60, 0.5, 1., 0., 1., 0., 1.],
            [0.65, 0.70, 0.5, 1., 0., 1., 0., 1.],
            [0.28, -0.70, 0.5, 1., 0., 1., 0., 1.],
        ];
        let make_buffer = |vertices: &[[f32; 8]]| {
            device
                .create_buffer(
                    BufferDesc {
                        byte_width: size_of_val(vertices) as u32,
                        bind: BufferBind::VERTEX,
                        usage: BufferUsage::Immutable,
                    },
                    Some(bytemuck::cast_slice(vertices)),
                )
                .map_err(js)
        };
        let triangle = make_buffer(&[a, b, c])?;
        let mut collinear = [-0.875_f32, 0., 0.875].map(|x| [x, 0., 0.5, 1., 0., 0., 1., 1.]);
        let with_degenerate = make_buffer(&[collinear[0], collinear[1], collinear[2], a, b, c])?;
        collinear[0][0] = -2.;
        collinear[2][0] = 2.;
        let clipped_degenerate = make_buffer(&[collinear[0], collinear[1], collinear[2], a, b, c])?;
        let edges = make_buffer(&[a, b, b, c, c, a])?;
        ctx.set_render_targets(Some(&rtv), None).map_err(js)?;
        let packet = device.create_indirect_buffer(
            BufferDesc { byte_width: 20, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default },
            Some(BufferLayout::Structured { stride: 4 }),
            Some(bytemuck::bytes_of(&[u32::MAX, 0u32, 1, 0, 0])),
        ).map_err(js)?;
        let count = device.create_buffer_unordered_access_view(&packet, 1..2).map_err(js)?;
        let write_count = device.create_compute_shader(
            &modern_shader_bytes::compute_add_structured_word(3),
        ).map_err(js)?;
        ctx.set_compute_shader(Some(&write_count)).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, Some(&count)).map_err(js)?;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        let mut baseline = None;
        for (topology, fill, source, vertices, indirect) in [
            (Assembly::Lines, FillMode::Solid, &edges, 6, false),
            (Assembly::Triangles, FillMode::Wireframe, &triangle, 3, false),
            (Assembly::Triangles, FillMode::Wireframe, &triangle, 3, true),
            (Assembly::Triangles, FillMode::Wireframe, &with_degenerate, 6, false),
            (Assembly::Triangles, FillMode::Wireframe, &clipped_degenerate, 6, false),
        ] {
            let state = device
                .create_rasterizer_state_with_options(
                    RasterizerDesc {
                        cull: Cull::None,
                        ..Default::default()
                    },
                    RasterizerOptions {
                        fill,
                        multisample_enable: true,
                        ..Default::default()
                    },
                )
                .map_err(js)?;
            ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
            ctx.set_topology(Some(topology)).map_err(js)?;
            ctx.set_vertex_buffer(0, Some(source), 32, 0).map_err(js)?;
            ctx.clear_render_target_view(renderer, &rtv, [1., 0., 0., 1.])
                .map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            if indirect {
                let reads = renderer.statistics().readbacks;
                ctx.draw_instanced_indirect(renderer, &packet, 4).map_err(js)?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Opaque wireframe draw read back its packet"));
                }
            } else {
                ctx.draw(renderer, vertices, 0).map_err(js)?;
            }
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = read.bytes().unwrap().to_vec();
            let count = observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await?;
            if let Some(expected) = &baseline {
                if expected != &(actual, count) {
                    return Err(js("clipped wireframe rasterized a generated edge"));
                }
            } else {
                if count.is_none_or(|count| count == 0) {
                    return Err(js("wireframe reference had no visible samples"));
                }
                baseline = Some((actual, count));
            }
            read.unmap().map_err(js)?;
        }
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 32, 0).map_err(js)?;
        ctx.set_rasterizer_state(None).map_err(js)?;
        ctx.set_depth_stencil_state(None, 0).map_err(js)?;
        let mip_tex = device
            .create_texture_2d(
                Texture2DDesc {
                    mip_levels: 2,
                    bind: TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                Some(&[
                    ringdx::direct3d11::TextureData {
                        bytes: &[255, 0, 0, 255].repeat(4),
                        row_pitch: 8,
                    },
                    ringdx::direct3d11::TextureData {
                        bytes: &[64, 128, 255, 255],
                        row_pitch: 4,
                    },
                ]),
            )
            .map_err(js)?;
        let mip_srv = device
            .create_shader_resource_view(&mip_tex, 0, 2)
            .map_err(js)?;
        let packed_srv = device
            .create_shader_resource_view(&snapshot, 0, 1)
            .map_err(js)?;
        let packed_rtv = device.create_render_target_view(&snapshot).map_err(js)?;
        ctx.clear_render_target_view(renderer, &packed_rtv, [1., 0., 1., 1.])
            .map_err(js)?;
        ctx.set_render_targets(Some(&rtv), None).map_err(js)?;
        for (view, bytecode, expected) in [
            (
                &mip_srv,
                modern_shader_bytes::sample_level_pixel_shader(1.0),
                [64, 128, 255, 255],
            ),
            (
                &packed_srv,
                modern_shader_bytes::multisample_texture_load_shader(8, 3),
                [255, 0, 255, 255],
            ),
        ] {
            let shader = device.create_pixel_shader(&bytecode).map_err(js)?;
            ctx.set_pixel_shader(Some(&shader)).map_err(js)?;
            ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(view))
                .map_err(js)?;
            ctx.draw(renderer, 3, 0).map_err(js)?;
            ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&multisample, 0, 0))
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &resolved)
                .map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            if read
                .bytes()
                .unwrap()
                .chunks_exact(4)
                .any(|pixel| pixel != expected)
            {
                return Err(js(format!(
                    "8x pixel sampling expected {expected:?}, got {:?}",
                    read.bytes()
                )));
            }
            read.unmap().map_err(js)?;
        }
        ctx.set_shader_resource(ShaderStage::Pixel, 4, None)
            .map_err(js)?;
        let sample = device
            .create_pixel_shader(&modern_shader_bytes::system_value_pixel_shader(
                "SV_SampleIndex",
                10,
                0,
            ))
            .map_err(js)?;
        let face = device
            .create_pixel_shader(&modern_shader_bytes::system_value_pixel_shader(
                "SV_IsFrontFace",
                9,
                u32::MAX,
            ))
            .map_err(js)?;
        let native = device.create_multisampled_texture_2d(desc, 4).map_err(js)?;
        let native_view = device.create_render_target_view(&native).map_err(js)?;
        let input_coverage = device
            .create_pixel_shader(&modern_shader_bytes::coverage_input_pixel_shader(
                0x05, false,
            ))
            .map_err(js)?;
        let sample_coverage = device
            .create_pixel_shader(&modern_shader_bytes::coverage_input_pixel_shader(
                0x05, true,
            ))
            .map_err(js)?;
        let output_coverage = device
            .create_pixel_shader(&modern_shader_bytes::coverage_output_pixel_shader(0x82))
            .map_err(js)?;
        for (samples, texture, view) in [(4, &native, &native_view), (8, &multisample, &rtv)] {
            ctx.set_render_targets(Some(view), None).map_err(js)?;
            for (shader, front_counter_clockwise, expected) in [
                (
                    &sample,
                    false,
                    if samples == 4 {
                        [191, 64, 0, 255]
                    } else {
                        [223, 32, 0, 255]
                    },
                ),
                (&face, false, [0, 255, 0, 255]),
                (&face, true, [255, 0, 0, 255]),
            ] {
                let state = device
                    .create_rasterizer_state(RasterizerDesc {
                        cull: Cull::None,
                        front_counter_clockwise,
                        ..Default::default()
                    })
                    .map_err(js)?;
                ctx.set_rasterizer_state(Some(&state)).map_err(js)?;
                ctx.set_pixel_shader(Some(shader)).map_err(js)?;
                ctx.clear_render_target_view(renderer, view, [0., 0., 1., 1.])
                    .map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (texture, 0, 0))
                    .map_err(js)?;
                ctx.copy_texture_2d(renderer, &staging, &resolved)
                    .map_err(js)?;
                let read = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                if read
                    .bytes()
                    .unwrap()
                    .chunks_exact(4)
                    .any(|pixel| pixel != expected)
                {
                    return Err(js(format!(
                        "{samples}x pixel system value expected {expected:?}, got {:?}",
                        read.bytes()
                    )));
                }
                read.unmap().map_err(js)?;
            }
            for (shader, blend, mask, expected) in [
                (
                    &input_coverage,
                    None,
                    0x05,
                    if samples == 4 {
                        [128, 128, 0, 255]
                    } else {
                        [191, 64, 0, 255]
                    },
                ),
                (
                    &sample_coverage,
                    None,
                    0x05,
                    if samples == 4 {
                        [128, 128, 0, 255]
                    } else {
                        [191, 64, 0, 255]
                    },
                ),
                (
                    &output_coverage,
                    Some(&a2c),
                    0x57,
                    if samples == 4 {
                        [191, 64, 0, 191]
                    } else {
                        [223, 32, 0, 223]
                    },
                ),
            ] {
                ctx.set_rasterizer_state(None).map_err(js)?;
                ctx.set_blend_state(blend, None, mask).map_err(js)?;
                ctx.set_pixel_shader(Some(shader)).map_err(js)?;
                ctx.clear_render_target_view(renderer, view, [1., 0., 0., 1.])
                    .map_err(js)?;
                ctx.draw(renderer, 3, 0).map_err(js)?;
                ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (texture, 0, 0))
                    .map_err(js)?;
                ctx.copy_texture_2d(renderer, &staging, &resolved)
                    .map_err(js)?;
                let read = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                if read
                    .bytes()
                    .unwrap()
                    .chunks_exact(4)
                    .any(|pixel| pixel != expected)
                {
                    return Err(js(format!(
                        "{samples}x shader coverage expected {expected:?}, got {:?}",
                        read.bytes()
                    )));
                }
                read.unmap().map_err(js)?;
            }
            ctx.set_blend_state(None, None, u32::MAX).map_err(js)?;
        }
        ctx.set_rasterizer_state(None).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        for (format, components, samples) in [
            (TypedFormat::R16Float, 1, 8),
            (TypedFormat::R32Float, 1, 4),
            (TypedFormat::Rg32Float, 2, 4),
            (TypedFormat::Rg32Float, 2, 8),
            (TypedFormat::Rgba16Float, 4, 4),
            (TypedFormat::Rgba16Float, 4, 8),
            (TypedFormat::Rgba32Float, 4, 4),
        ] {
            let fail = |error| js(format!("{samples}x {format:?}: {error:?}"));
            let desc = Texture2DDesc {
                format: PixelFormat::Typed(format),
                bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                width: 3,
                ..desc
            };
            let multisample = device
                .create_multisampled_texture_2d(desc, samples)
                .map_err(fail)?;
            let rtv = device
                .create_render_target_view(&multisample)
                .map_err(fail)?;
            let sampled = device
                .create_shader_resource_view(&multisample, 0, 1)
                .map_err(fail)?;
            let render = device.create_texture_2d(desc, None).map_err(fail)?;
            let read = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(fail)?;
            let output = device.create_render_target_view(&render).map_err(fail)?;
            ctx.set_render_targets(Some(&rtv), None).map_err(fail)?;
            ctx.set_pixel_shader(Some(&pixel)).map_err(fail)?;
            ctx.set_viewport(Some(Viewport {
                x: 0.,
                y: 0.,
                width: 3.,
                height: 2.,
                near: 0.,
                far: 1.,
            }))
            .map_err(fail)?;
            ctx.set_blend_state(None, None, 4).map_err(fail)?;

            ctx.clear_render_target_view(renderer, &rtv, [0.5, 0.25, 0.75, 1.0])
                .map_err(fail)?;

            let count = format != TypedFormat::R32Float;
            if count {
                ctx.begin_occlusion_query(&query).map_err(fail)?;
            }
            ctx.draw(renderer, 3, 0).map_err(fail)?;
            if count {
                ctx.end_occlusion_query(renderer, &query).map_err(fail)?;
            }

            ctx.resolve_texture_2d(renderer, (&render, 0, 0), (&multisample, 0, 0))
                .map_err(fail)?;

            let load = device
                .create_pixel_shader(&modern_shader_bytes::multisample_texture_load_shader(
                    samples, 2,
                ))
                .map_err(fail)?;
            ctx.set_render_targets(Some(&output), None).map_err(fail)?;
            let resolve_color = if samples == 4 {
                [0.375f32, 0.4375, 0.5625, 1.0]
            } else {
                [0.4375f32, 0.34375, 0.65625, 1.0]
            };
            for (use_load, expected) in [(false, resolve_color), (true, [0., 1., 0., 1.])] {
                if use_load {
                    ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&sampled))
                        .map_err(fail)?;
                    ctx.set_pixel_shader(Some(&load)).map_err(fail)?;
                    ctx.set_blend_state(None, None, u32::MAX).map_err(fail)?;

                    ctx.draw(renderer, 3, 0).map_err(fail)?;
                }

                ctx.copy_texture_2d(renderer, &read, &render)
                    .map_err(fail)?;
                let map = ctx
                    .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                let pixel_size = format.bytes_per_pixel() as usize;
                for row in map.bytes().unwrap().chunks_exact(map.row_pitch() as usize) {
                    for pixel in row[..3 * pixel_size].chunks_exact(pixel_size) {
                        for lane in 0..components {
                            let value = if matches!(
                                format,
                                TypedFormat::R32Float
                                    | TypedFormat::Rg32Float
                                    | TypedFormat::Rgba32Float
                            ) {
                                f32::from_le_bytes(pixel[lane * 4..][..4].try_into().unwrap())
                            } else {
                                half::f16::from_le_bytes(pixel[lane * 2..][..2].try_into().unwrap())
                                    .to_f32()
                            };
                            if value != expected[lane] {
                                return Err(js(format!(
                                    "{samples}x {format:?} load={use_load}, got {value} expected {}",
                                    expected[lane]
                                )));
                            }
                        }
                    }
                }
                map.unmap().map_err(fail)?;
            }
            if count && observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(6) {
                return Err(js(format!(
                    "{samples}x {format:?} did not count six masked samples"
                )));
            }
            ctx.set_shader_resource(ShaderStage::Pixel, 4, None)
                .map_err(fail)?;
        }
        let desc = Texture2DDesc {
            width: 3,
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            ..desc
        };
        for (format, output_words, sampled_color) in [
            (
                TypedFormat::Bgr565Unorm,
                [
                    0x07e0,
                    (12 << 11) | (28 << 5) | 17,
                    (14 << 11) | (22 << 5) | 20,
                ],
                [16. / 31., 16. / 63., 23. / 31., 1.],
            ),
            (
                TypedFormat::Bgra5551Unorm,
                [
                    0x83e0,
                    (12 << 10) | (14 << 5) | 17,
                    (14 << 10) | (11 << 5) | 20,
                ],
                [16. / 31., 8. / 31., 23. / 31., 0.],
            ),
            (
                TypedFormat::Bgra4444Unorm,
                [
                    0xf0f0,
                    (8 << 12) | (6 << 8) | (7 << 4) | 8,
                    (7 << 12) | (7 << 8) | (5 << 4) | 10,
                ],
                [8. / 15., 4. / 15., 11. / 15., 6. / 15.],
            ),
        ] {
            let desc = Texture2DDesc {
                format: PixelFormat::Typed(format),
                ..desc
            };
            let resolved = device.create_texture_2d(desc, None).map_err(js)?;
            let read = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(js)?;
            for (samples, expected) in [1, 4, 8].into_iter().zip(output_words) {
                let fail = |error| js(format!("{samples}x {format:?}: {error:?}"));
                let source = if samples == 1 {
                    device.create_texture_2d(desc, None)
                } else {
                    device.create_multisampled_texture_2d(desc, samples)
                }
                .map_err(fail)?;
                let target = device.create_render_target_view(&source).map_err(fail)?;
                ctx.set_render_targets(Some(&target), None).map_err(fail)?;
                ctx.set_pixel_shader(Some(&pixel)).map_err(fail)?;
                ctx.set_blend_state(None, None, 1).map_err(fail)?;

                ctx.clear_render_target_view(renderer, &target, [0.5, 0.25, 0.75, 0.4])
                    .map_err(fail)?;

                ctx.draw(renderer, 3, 0).map_err(fail)?;
                if samples > 1 {
                    ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&source, 0, 0))
                        .map_err(fail)?;
                }
                let input = if samples == 1 { &source } else { &resolved };
                ctx.copy_texture_2d(renderer, &read, input).map_err(fail)?;
                let map = ctx
                    .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                for row in map.bytes().unwrap().chunks_exact(map.row_pitch() as usize) {
                    for bits in row[..6].chunks_exact(2) {
                        let actual = u16::from_le_bytes(bits.try_into().unwrap());
                        if actual != expected {
                            return Err(js(format!(
                                "{samples}x {format:?} readback was {actual:x}; expected {expected:x}"
                            )));
                        }
                    }
                }
                map.unmap().map_err(fail)?;
                if samples > 1 {
                    let target_desc = Texture2DDesc {
                        format: PixelFormat::Typed(TypedFormat::Rgba32Float),
                        ..desc
                    };
                    let output = device.create_texture_2d(target_desc, None).map_err(fail)?;
                    let output_view = device.create_render_target_view(&output).map_err(fail)?;
                    let read = device
                        .create_texture_2d(
                            Texture2DDesc {
                                bind: TextureBind(0),
                                usage: TextureUsage::Staging(CpuAccess::Read),
                                ..target_desc
                            },
                            None,
                        )
                        .map_err(fail)?;
                    let sampled = device
                        .create_shader_resource_view(&source, 0, 1)
                        .map_err(fail)?;

                    let load = device
                        .create_pixel_shader(&modern_shader_bytes::multisample_texture_load_shader(
                            if samples == 4 { 0 } else { samples },
                            1,
                        ))
                        .map_err(fail)?;
                    ctx.set_render_targets(Some(&output_view), None)
                        .map_err(fail)?;
                    ctx.set_blend_state(None, None, u32::MAX).map_err(fail)?;
                    ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&sampled))
                        .map_err(fail)?;
                    ctx.set_pixel_shader(Some(&load)).map_err(fail)?;

                    ctx.draw(renderer, 3, 0).map_err(fail)?;
                    ctx.copy_texture_2d(renderer, &read, &output)
                        .map_err(fail)?;
                    let map = ctx
                        .map_texture_2d(renderer, &read, 0, 0, MapMode::Read)
                        .await
                        .map_err(fail)?;
                    let bytes = map.bytes().unwrap();
                    let actual = std::array::from_fn::<_, 4, _>(|lane| {
                        f32::from_le_bytes(bytes[lane * 4..][..4].try_into().unwrap())
                    });
                    if actual != sampled_color {
                        return Err(js(format!(
                            "{samples}x {format:?} multisample Load returned {actual:?}"
                        )));
                    }
                    map.unmap().map_err(fail)?;
                }
            }
        }
        ctx.set_shader_resource(ShaderStage::Pixel, 4, None)
            .map_err(js)?;
        let red_only = device
            .create_blend_state(ringdx::direct3d11::BlendDesc {
                blend: None,
                write_mask: 1,
            })
            .map_err(js)?;
        let half_red = device
            .create_pixel_shader(&modern_shader_bytes::color_target_pixel_shader([
                0.5, 0.5, 0.5, 0.5,
            ]))
            .map_err(js)?;
        let ld = device
            .create_pixel_shader(&modern_shader_bytes::load_pixel_shader(3, [0; 4]))
            .map_err(js)?;
        for (format, components, channel_bytes, signed) in [
            (TypedFormat::R8Snorm, 1, 1, true),
            (TypedFormat::Rg8Snorm, 2, 1, true),
            (TypedFormat::Rgba8Snorm, 4, 1, true),
            (TypedFormat::R16Snorm, 1, 2, true),
            (TypedFormat::Rg16Snorm, 2, 2, true),
            (TypedFormat::Rgba16Snorm, 4, 2, true),
            (TypedFormat::R16Unorm, 1, 2, false),
            (TypedFormat::Rg16Unorm, 2, 2, false),
            (TypedFormat::Rgba16Unorm, 4, 2, false),
        ] {
            let desc = Texture2DDesc {
                format: PixelFormat::Typed(format),
                ..desc
            };
            let resolved = device.create_texture_2d(desc, None).map_err(js)?;
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(js)?;
            let (initial, red, clear, remaining) = match (channel_bytes, signed) {
                (1, true) => (
                    128u16,
                    [64, -79, -103],
                    [-1., -0.5, 1., 0.25],
                    [-64, 127, 32],
                ),
                (2, true) => (
                    32768,
                    [16384, -20479, -26623],
                    [-1., -0.5, 1., 0.25],
                    [-16384, 32767, 8192],
                ),
                _ => (
                    32768,
                    [32768, 8192, 4096],
                    [0., 0.125, 1., 0.25],
                    [8192, 65535, 16384],
                ),
            };
            for (samples, red) in [1, 4, 8].into_iter().zip(red) {
                let fail = |error| js(format!("{samples}x {format:?} normalized color: {error:?}"));
                let original = initial.to_le_bytes()[..channel_bytes].repeat(6 * components);
                let pixel_bytes = components * channel_bytes;
                let texture = if samples == 1 {
                    device.create_texture_2d(
                        desc,
                        Some(&[ringdx::direct3d11::TextureData {
                            bytes: &original,
                            row_pitch: (3 * pixel_bytes) as u32,
                        }]),
                    )
                } else {
                    device.create_multisampled_texture_2d(desc, samples)
                }
                .map_err(fail)?;
                let view = device.create_render_target_view(&texture).map_err(fail)?;
                ctx.set_render_targets(Some(&view), None).map_err(fail)?;
                ctx.set_pixel_shader(Some(&half_red)).map_err(fail)?;
                ctx.set_blend_state(Some(&red_only), None, if samples == 1 { 1 } else { 4 })
                    .map_err(fail)?;
                if samples > 1 {
                    ctx.clear_render_target_view(renderer, &view, clear)
                        .map_err(fail)?;
                }
                ctx.draw(renderer, 3, 0).map_err(fail)?;
                let (source, expected) = if samples == 1 {
                    (
                        &texture,
                        [
                            red,
                            i32::from(initial),
                            i32::from(initial),
                            i32::from(initial),
                        ],
                    )
                } else {
                    ctx.resolve_texture_2d(renderer, (&resolved, 0, 0), (&texture, 0, 0))
                        .map_err(fail)?;
                    (&resolved, [red, remaining[0], remaining[1], remaining[2]])
                };
                ctx.copy_texture_2d(renderer, &staging, source)
                    .map_err(fail)?;
                let map = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(fail)?;
                for row in map.bytes().unwrap().chunks_exact(map.row_pitch() as usize) {
                    for pixel in row[..3 * pixel_bytes].chunks_exact(pixel_bytes) {
                        if !pixel.chunks_exact(channel_bytes).zip(expected).all(
                            |(actual, expected)| {
                                actual == &((expected as u16).to_le_bytes())[..channel_bytes]
                            },
                        ) {
                            return Err(js(format!(
                                "{samples}x {format:?} pixels {pixel:?}, expected {expected:?}"
                            )));
                        }
                    }
                }
                map.unmap().map_err(fail)?;
                if samples == 1
                    && matches!(format, TypedFormat::R16Unorm | TypedFormat::Rgba16Snorm)
                {
                    let output_desc = Texture2DDesc {
                        format: PixelFormat::Typed(TypedFormat::Rgba32Float),
                        ..desc
                    };
                    let output = device.create_texture_2d(output_desc, None).map_err(fail)?;
                    let rtv = device.create_render_target_view(&output).map_err(fail)?;
                    let staging = device
                        .create_texture_2d(
                            Texture2DDesc {
                                bind: TextureBind(0),
                                usage: TextureUsage::Staging(CpuAccess::Read),
                                ..output_desc
                            },
                            None,
                        )
                        .map_err(fail)?;
                    let input = device
                        .create_shader_resource_view(&texture, 0, 1)
                        .map_err(fail)?;
                    ctx.set_render_target(Some(&rtv)).map_err(fail)?;
                    ctx.set_blend_state(None, None, u32::MAX).map_err(fail)?;
                    ctx.set_pixel_shader(Some(&ld)).map_err(fail)?;
                    ctx.set_shader_resource(ShaderStage::Pixel, 4, Some(&input))
                        .map_err(fail)?;
                    ctx.draw(renderer, 3, 0).map_err(fail)?;
                    ctx.set_shader_resource(ShaderStage::Pixel, 4, None)
                        .map_err(fail)?;
                    ctx.copy_texture_2d(renderer, &staging, &output)
                        .map_err(fail)?;
                    let map = ctx
                        .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                        .await
                        .map_err(fail)?;
                    let expected = if signed {
                        [-1., -1., 16384. / 32767., -1.]
                    } else {
                        [0., 0., 32768. / 65535., 1.]
                    };
                    let actual = std::array::from_fn::<_, 4, _>(|lane| {
                        let bytes = map.bytes().unwrap();
                        f32::from_le_bytes(bytes[lane * 4..][..4].try_into().unwrap())
                    });
                    if actual != expected {
                        return Err(js(format!(
                            "GPU-written {format:?} Load returned {actual:?}, expected {expected:?}"
                        )));
                    }
                    map.unmap().map_err(fail)?;
                }
            }
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_constant_spill(&mut self, trace_atomics: &js_sys::Function) -> Result<(), JsValue> {
        self.verify_d3d11_constant_spill_internal(&[], Some(trace_atomics))
            .await
    }

    pub async fn verify_d3d11_vertex_capture_bindings(&mut self) -> Result<(), JsValue> {
        self.verify_d3d11_constant_spill_internal(&modern_shader_bytes::VERTEX_CAPTURE_SRVS, None)
            .await
    }

    pub async fn verify_d3d11_all_capture_srvs(&mut self) -> Result<(), JsValue> {
        let slots = std::array::from_fn::<_, 128, _>(|slot| slot as u32);
        self.verify_d3d11_constant_spill_internal(&slots, None).await
    }

    pub async fn verify_d3d11_counted_atomic_capacity(
        &mut self,
        bytes_each: u32,
        trace: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, InputElement,
                MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, Rect, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::{ShaderStage, dxbc::ResourceStage},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(157)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();
        let query = device
            .create_occlusion_query()
            .map_err(|error| js(format!("Production numeric occlusion gate: {error:?}")))?;
        let desc = Texture2DDesc {
            width: 8192,
            height: bytes_each / (8192 * 4),
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let images = (0..8)
            .map(|_| device.create_texture_2d(desc, None))
            .collect::<Result<Vec<_>, _>>()
            .map_err(js)?;
        let views = images
            .iter()
            .map(|image| device.create_texture_unordered_access_view(image, 0))
            .collect::<Result<Vec<_>, _>>()
            .map_err(js)?;
        let slots: Vec<_> = views
            .iter()
            .map(|view| OutputUavSlot {
                view: Some(OutputUav::Texture(view)),
                initial_count: u32::MAX,
            })
            .collect();
        ctx.set_output_merger(Some((&[], None)), Some((0, &slots)))
            .map_err(js)?;
        let vs = device
            .create_vertex_shader(&modern_shader_bytes::vertex_capture_resource_shader(&[0]))
            .map_err(js)?;
        let ps = device
            .create_pixel_shader(&modern_shader_bytes::constant_shader_typed_atomics(0, 8))
            .map_err(js)?;
        ctx.set_vertex_shader(Some(&vs)).map_err(js)?;
        ctx.set_pixel_shader(Some(&ps)).map_err(js)?;
        let layout = device
            .create_input_layout(
                &[InputElement {
                    semantic: "POSITION",
                    semantic_index: 0,
                    slot: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                    per_instance: false,
                }],
                &vs,
            )
            .map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        let positions = [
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
                Some(bytemuck::bytes_of(&positions)),
            )
            .map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vertex), 16, 0).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        let constant = device
            .create_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Immutable,
                },
                Some(&[0; 32]),
            )
            .map_err(js)?;
        for stage in [ShaderStage::Vertex, ShaderStage::Pixel] {
            for slot in 0..14 {
                ctx.set_constant_buffer(stage, slot, Some(&constant))
                    .map_err(js)?;
            }
        }
        let raw = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::SHADER_RESOURCE,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                Some(bytemuck::bytes_of(&0.125f32)),
            )
            .map_err(js)?;
        let raw = device
            .create_buffer_shader_resource_view(&raw, 0..1)
            .map_err(js)?;
        ctx.set_stage_buffer_resource(ResourceStage::Vertex, 0, Some(&raw))
            .map_err(js)?;
        ctx.begin_occlusion_query(&query).map_err(js)?;
        trace.call1(&JsValue::NULL, &JsValue::TRUE)?;
        ctx.draw(renderer, 3, 0)
            .map_err(|error| js(format!("Negotiated 8 atomic textures: {error:?}")))?;
        trace.call1(&JsValue::NULL, &JsValue::FALSE)?;
        ctx.end_occlusion_query(renderer, &query).map_err(js)?;
        let staging = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 8,
                    height: 1,
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..desc
                },
                None,
            )
            .map_err(js)?;
        let first = Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        };
        for (slot, image) in images.iter().enumerate() {
            ctx.copy_texture_region(
                renderer,
                (&staging, 0, [slot as u32, 0]),
                (image, 0, Some(first)),
            )
            .map_err(js)?;
        }
        let map = ctx
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap() != bytemuck::bytes_of(&[4u32, 8, 12, 16, 20, 24, 28, 32]) {
            return Err(js(format!(
                "Negotiated atomic data window lost values: {:?}",
                map.bytes()
            )));
        }
        map.unmap().map_err(js)?;
        if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(4) {
            return Err(js(
                "Production numeric query lost samples at negotiated UAV capacity",
            ));
        }
        Ok(())
    }
}

impl Probe {
    async fn verify_d3d11_constant_spill_internal(
        &mut self,
        vertex_slots: &[u32],
        trace_atomics: Option<&js_sys::Function>,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device,
                InputElement, MapMode, OutputUav, OutputUavSlot, Texture2DDesc, TextureBind,
                TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, TypedFormat, modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
            shaders::{ShaderStage, dxbc::ResourceStage},
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(157)]).map_err(js)?;
        let adapter = factory.enum_adapter(0).map_err(js)?;
        let device = if ringdx::graphics::Renderer::supports_counted_occlusion(renderer) {
            Device::new(adapter, renderer)
        } else {
            Device::new(adapter, &CountedOcclusionProbe(renderer))
        };
        let ctx = device.immediate_context();
        let desc = Texture2DDesc {
            width: 2, height: 2, mip_levels: 1, format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET, usage: TextureUsage::Default,
        };
        let image = device.create_texture_2d(desc, None).map_err(js)?;
        let staging = device.create_texture_2d(Texture2DDesc {
            bind: TextureBind(0), usage: TextureUsage::Staging(CpuAccess::Read), ..desc
        }, None).map_err(js)?;
        let vertex_code = if vertex_slots.is_empty() {
            modern_shader_bytes::full_constant_shader(false, 0)
        } else {
            modern_shader_bytes::vertex_capture_resource_shader(vertex_slots)
        };
        let vertex = device.create_vertex_shader(&vertex_code).map_err(js)?;
        let pixel = device.create_pixel_shader(&modern_shader_bytes::full_constant_shader(true, 0)).map_err(js)?;
        let layout = device.create_input_layout(&[InputElement {
            semantic: "POSITION", semantic_index: 0, slot: 0, offset: 0,
            format: VertexFormat::Float4, per_instance: false,
        }], &vertex).map_err(js)?;
        let vertices: [[f32;4];3] = [[-1., 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]];
        let buffer = device.create_buffer(BufferDesc {
            byte_width: size_of_val(&vertices) as u32, usage: BufferUsage::Immutable, bind: BufferBind::VERTEX,
        }, Some(bytemuck::bytes_of(&vertices))).map_err(js)?;
        for stage in [ShaderStage::Vertex, ShaderStage::Pixel] {
            for slot in 0..14 {
                if stage == ShaderStage::Pixel && slot == 12 {
                    continue;
                }
                let amount = match (stage, slot) {
                    (ShaderStage::Vertex, 13) => 3. / 64.,
                    (ShaderStage::Pixel, 13) => 4. / 64.,
                    _ => 1. / 64.,
                };
                let data: [f32;4] = match stage {
                    ShaderStage::Vertex => [0., amount, 0., 0.],
                    ShaderStage::Pixel => [amount, 0., 0., 0.],
                };
                let buffer = device.create_buffer(BufferDesc {
                    byte_width: 16, usage: BufferUsage::Immutable, bind: BufferBind::CONSTANT,
                }, Some(bytemuck::bytes_of(&data))).map_err(js)?;
                ctx.set_constant_buffer(stage, slot, Some(&buffer)).map_err(js)?;
            }
        }
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&buffer), 16, 0).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_viewport(Some(Viewport { x:0., y:0., width:2., height:2., near:0., far:1. })).map_err(js)?;

        if !vertex_slots.is_empty() {
            let buffer_with = |layout, value: f32| {
                let source = [0f32, 0., 0., value, value, 1., 0., 0.];
                device
                    .create_storage_buffer(
                        BufferDesc {
                            byte_width: size_of_val(&source) as u32,
                            bind: BufferBind::SHADER_RESOURCE,
                            usage: BufferUsage::Default,
                        },
                        layout,
                        Some(bytemuck::bytes_of(&source)),
                    )
                    .map_err(js)
            };
            for slot in modern_shader_bytes::VERTEX_CAPTURE_SRVS {
                if slot == 127 {
                    continue;
                }
                let (layout, range) = if slot == 5 {
                    (BufferLayout::Structured { stride: 8 }, 1..2)
                } else {
                    (BufferLayout::Raw, 4..5)
                };
                let buffer = buffer_with(layout, 1. / 64.)?;
                let view = device
                    .create_buffer_shader_resource_view(&buffer, range)
                    .map_err(js)?;
                ctx.set_stage_buffer_resource(ResourceStage::Vertex, slot, Some(&view))
                    .map_err(js)?;
            }
            let highest = buffer_with(BufferLayout::Raw, 0.)?;
            let replacement = buffer_with(BufferLayout::Raw, 2. / 64.)?;
            let highest_view = device
                .create_buffer_shader_resource_view(&highest, 4..5)
                .map_err(js)?;
            let rtv = device.create_render_target_view(&image).map_err(js)?;
            ctx.set_render_target(Some(&rtv)).map_err(js)?;
            ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;

            let packet_desc = BufferDesc { byte_width: 16, bind: BufferBind(0), usage: BufferUsage::Default };
            let source = device.create_buffer(
                BufferDesc { bind: BufferBind::VERTEX, ..packet_desc },
                Some(bytemuck::bytes_of(&[3u32, 1, 0, 0])),
            ).map_err(js)?;
            let packet = device.create_indirect_buffer(packet_desc, None, None).map_err(js)?;
            ctx.copy_buffer_with_renderer(renderer, &packet, &source).map_err(js)?;
            let draws = [
                (false, false, None, 84),
                (false, true, None, 84),
                (false, true, Some(&highest_view), 92),
                (false, true, None, 84),
                (true, true, Some(&highest_view), 92),
                (true, true, None, 84),
            ];
            for (opaque, counted, last_slot, green) in draws {
                ctx.set_stage_buffer_resource(ResourceStage::Vertex, 127, last_slot)
                    .map_err(js)?;
                if last_slot.is_some() {
                    ctx.copy_buffer_with_renderer(renderer, &highest, &replacement)
                        .map_err(js)?;
                }
                ctx.clear_render_target_view(renderer, &rtv, [0., 0., 1., 1.])
                    .map_err(js)?;
                let query = counted
                    .then(|| device.create_occlusion_query())
                    .transpose()
                    .map_err(js)?;
                if let Some(query) = &query {
                    ctx.begin_occlusion_query(query).map_err(js)?;
                }
                let reads = renderer.statistics().readbacks;
                let result = if opaque {
                    ctx.draw_instanced_indirect(renderer, &packet, 0)
                } else {
                    ctx.draw(renderer, 3, 0)
                };
                result.map_err(|err| {
                    js(format!("VS 14 constants + {} buffers with opaque={opaque}, counted={counted}: {err:?}", vertex_slots.len()))
                })?;
                if renderer.statistics().readbacks != reads {
                    return Err(js("Software vertex buffer SRVs triggered a hidden readback"));
                }
                if let Some(query) = &query {
                    ctx.end_occlusion_query(renderer, query).map_err(js)?;
                }
                ctx.copy_texture_2d(renderer, &staging, &image).map_err(js)?;
                let read = ctx
                    .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let actual = &read.bytes().unwrap()[..4];
                if actual != [64, green, 0, 255] {
                    return Err(js(format!("VS constants + buffers with counted={counted} rendered {actual:?}")));
                }
                read.unmap().map_err(js)?;
                if let Some(query) = &query
                    && observe_query(renderer, || ctx.get_occlusion_query_data(query)).await? != Some(4)
                {
                    return Err(js("VS constants + buffers skipped the numeric query"));
                }
            }
            return Ok(());
        }

        let packed_pixel = device.create_pixel_shader(&modern_shader_bytes::full_constant_shader(true, 5)).map_err(js)?;
        let buffers = (0..5).map(|_| device.create_storage_buffer(
            BufferDesc { byte_width: 4, usage: BufferUsage::Default, bind: BufferBind::UNORDERED_ACCESS },
            BufferLayout::Raw, None,
        )).collect::<Result<Vec<_>, _>>().map_err(js)?;
        let views = buffers.iter().map(|buffer| device.create_buffer_unordered_access_view(buffer, 0..1))
            .collect::<Result<Vec<_>, _>>().map_err(js)?;
        let slots: Vec<_> = views.iter().map(|view| OutputUavSlot {
            view: Some(OutputUav::Buffer(view)), initial_count: u32::MAX,
        }).collect();
        let multisample = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        for (samples, packed) in [(1, false), (8, false), (8, true)] {
            let current = if samples == 1 { &image } else { &multisample };
            let target = device.create_render_target_view(current).map_err(js)?;
            ctx.set_pixel_shader(Some(if packed { &packed_pixel } else { &pixel })).map_err(js)?;
            if packed {
                ctx.set_output_merger(Some((&[Some(&target)], None)), Some((1, &slots))).map_err(js)?;
            } else {
                ctx.set_render_target(Some(&target)).map_err(js)?;
            }
            let query = (samples > 1).then(|| device.create_occlusion_query()).transpose().map_err(js)?;
            if let Some(query) = &query {
                ctx.begin_occlusion_query(query).map_err(js)?;
            }
            ctx.draw(renderer, 3, 0).map_err(|err| js(format!("{samples}x 14+14 constants, packed={packed}: {err:?}")))?;
            if let Some(query) = &query {
                ctx.end_occlusion_query(renderer, query).map_err(js)?;
            }
            if samples > 1 {
                ctx.resolve_texture_2d(renderer, (&image, 0, 0), (current, 0, 0)).map_err(js)?;
            }
            ctx.copy_texture_2d(renderer, &staging, &image).map_err(js)?;
            let read = ctx.map_texture_2d(renderer, &staging, 0, 0, MapMode::Read).await.map_err(js)?;
            let actual = &read.bytes().unwrap()[..4];
            if actual != [64, 64, 0, 255] {
                return Err(js(format!("{samples}x 14+14 constants, packed={packed}, rendered {actual:?}")));
            }
            read.unmap().map_err(js)?;
            if let Some(query) = &query
                && observe_query(renderer, || ctx.get_occlusion_query_data(query)).await? != Some(32)
            {
                return Err(js("14+14 constant bindings skipped the numeric query"));
            }
        }
        let readback = device.create_buffer(BufferDesc {
            byte_width: 4, usage: BufferUsage::Staging(CpuAccess::Read), bind: BufferBind(0),
        }, None).map_err(js)?;
        ctx.set_output_merger(None, Some((1, &[OutputUavSlot { view: None, initial_count: u32::MAX }; 5]))).map_err(js)?;
        for (i, buffer) in buffers.iter().enumerate() {
            ctx.copy_buffer_with_renderer(renderer, &readback, buffer).map_err(js)?;
            let read = ctx.map_buffer_with_renderer(renderer, &readback, MapMode::Read).await.map_err(js)?;
            if read.bytes().unwrap() != (i as u32 + 1).to_le_bytes() {
                return Err(js(format!("Coalesced constant and guest UAV draw skipped UAV {i}")));
            }
            read.unmap().map_err(js)?;
        }

        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::constant_shader_typed_dimensions(3))
            .map_err(|err| js(format!("D3D11 typed UAV dimension shader: {err:?}")))?;
        let typed_desc = Texture2DDesc {
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            ..desc
        };
        let typed_textures = (0..8u32)
            .map(|slot| device.create_texture_2d(typed_desc, Some(&[TextureData {
                bytes: bytemuck::bytes_of(&[0, 0x100 + slot, 0, 0]), row_pitch: 8,
            }])))
            .collect::<Result<Vec<_>, _>>()
            .map_err(js)?;
        let dimension_views = typed_textures
            .iter()
            .map(|texture| device.create_texture_unordered_access_view(texture, 0))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| js(format!("D3D11 typed UAV dimension view: {err:?}")))?;
        let slots: Vec<_> = dimension_views
            .iter()
            .map(|view| OutputUavSlot {
                view: Some(OutputUav::Texture(view)),
                initial_count: u32::MAX,
            })
            .collect();
        let rtv = device.create_render_target_view(&image).map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_output_merger(Some((&[Some(&rtv)], None)), Some((1, &slots[1..4])))
            .map_err(|err| js(format!("D3D11 typed UAV dimension output bindings: {err:?}")))?;
        let source = device
            .create_texture_2d(
                Texture2DDesc {
                    format: PixelFormat::R8Unorm,
                    bind: TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                Some(&[TextureData {
                    bytes: &[32, 0, 0, 0],
                    row_pitch: 2,
                }]),
            )
            .map_err(js)?;
        let srv = device.create_shader_resource_view(&source, 0, 1).map_err(js)?;
        ctx.set_shader_resource(ShaderStage::Pixel, 127, Some(&srv)).map_err(js)?;
        for counted in [true, false] {
            let query = counted
                .then(|| device.create_occlusion_query())
                .transpose()
                .map_err(js)?;
            if let Some(query) = &query {
                ctx.begin_occlusion_query(query).map_err(js)?;
            }
            ctx.draw(renderer, 3, 0).map_err(|err| {
                js(format!("14 PS constants + typed UAV dimensions with counted={counted}: {err:?}"))
            })?;
            if let Some(query) = &query {
                ctx.end_occlusion_query(renderer, query).map_err(js)?;
            }
            ctx.copy_texture_2d(renderer, &staging, &image).map_err(js)?;
            let read = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let actual = &read.bytes().unwrap()[..4];
            if actual != [64, 64, 223, 255] {
                return Err(js(format!(
                    "14 PS constants + typed UAV dimensions with counted={counted} rendered {actual:?}"
                )));
            }
            read.unmap().map_err(js)?;
            if let Some(query) = &query
                && observe_query(renderer, || ctx.get_occlusion_query_data(query)).await? != Some(4)
            {
                return Err(js("14 PS constants + typed UAV dimensions skipped the numeric query"));
            }
        }

        let readback = device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind(0),
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    ..typed_desc
                },
                None,
            )
            .map_err(js)?;
        let full_constant = device
            .create_buffer(
                BufferDesc {
                    byte_width: 32,
                    bind: BufferBind::CONSTANT,
                    usage: BufferUsage::Immutable,
                },
                Some(&[0; 32]),
            )
            .map_err(js)?;
        for stage in [ShaderStage::Vertex, ShaderStage::Pixel] {
            ctx.set_constant_buffer(stage, 13, Some(&full_constant)).map_err(js)?;
        }
        let trace_atomics = trace_atomics.unwrap();
        let targets = [Some(&rtv)];
        for (first, targets) in [(1u32, targets.as_slice()), (0, &[][..])] {
            let count = 8 - first;
            let pixel = device
                .create_pixel_shader(&modern_shader_bytes::constant_shader_typed_atomics(first, count))
                .map_err(js)?;
            ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
            ctx.set_output_merger(Some((targets, None)), Some((first, &slots[first as usize..])))
                .map_err(js)?;
            let query = device.create_occlusion_query().map_err(js)?;
            ctx.begin_occlusion_query(&query).map_err(js)?;
            trace_atomics.call1(&JsValue::NULL, &JsValue::TRUE)?;
            for _ in 0..2 {
                ctx.draw(renderer, 3, 0).map_err(|err| {
                    js(format!("14 PS constants + {count} texture atomics and counted occlusion: {err:?}"))
                })?;
            }
            trace_atomics.call1(&JsValue::NULL, &JsValue::FALSE)?;
            ctx.end_occlusion_query(renderer, &query).map_err(js)?;
            for (slot, texture) in typed_textures.iter().enumerate() {
                let slot = slot as u32;
                ctx.copy_texture_2d(renderer, &readback, texture).map_err(js)?;
                let map = ctx
                    .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                let expected = ((u32::from(slot >= first) + u32::from(first == 0 && slot != 0)) * 8) * (slot + 1);
                let actual = &map.bytes().unwrap()[..8];
                if actual != bytemuck::bytes_of(&[expected, 0x100 + slot]) {
                    return Err(js(format!("Raster texture UAV u{slot}: {actual:?}, expected {expected}")));
                }
                map.unmap().map_err(js)?;
            }
            if observe_query(renderer, || ctx.get_occlusion_query_data(&query)).await? != Some(8) {
                return Err(js("Typed texture atomics skipped numeric occlusion query samples"));
            }
        }
        let mixed_vertex = device
            .create_vertex_shader(&modern_shader_bytes::vertex_capture_resource_shader(&[0]))
            .map_err(js)?;
        let raw = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::SHADER_RESOURCE,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                Some(bytemuck::bytes_of(&0.125f32)),
            )
            .map_err(js)?;
        let raw_view = device.create_buffer_shader_resource_view(&raw, 0..1).map_err(js)?;
        ctx.set_vertex_shader(Some(&mixed_vertex)).map_err(js)?;
        ctx.set_stage_buffer_resource(ResourceStage::Vertex, 0, Some(&raw_view)).map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::constant_shader_typed_atomics(1, 1))
            .map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;
        ctx.set_output_merger(Some((&targets, None)), Some((1, &slots[1..2]))).map_err(js)?;
        ctx.draw(renderer, 3, 0).map_err(|err| js(format!("Native mixed typed atomic UAV and VS t0: {err:?}")))?;
        ctx.copy_texture_2d(renderer, &readback, &typed_textures[1]).map_err(js)?;
        let map = ctx.map_texture_2d(renderer, &readback, 0, 0, MapMode::Read).await.map_err(js)?;
        if &map.bytes().unwrap()[..8] != bytemuck::bytes_of(&[40u32, 257]) {
            return Err(js("Native typed atomic write conflicted with vertex t0"));
        }
        map.unmap().map_err(js)?;
        Ok(())
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_forced_sampling_and_logic(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BlendTargetsDesc, BufferBind, BufferDesc, BufferUsage, CpuAccess, DepthStencilDesc,
                FeatureLevel, InputElement, MapMode, RasterizerDesc, RasterizerOptions,
                Texture2DDesc, TextureBind, TextureUsage,
            },
            graphics::{
                Cull, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::{Assembly, LogicOp},
            },
        };
        let renderer = &mut self.renderer;
        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(144)]).map_err(js)?;
        let device = qualified_level_11_1_device(&factory, renderer)?;
        let ctx = device.immediate_context();
        let (vertex, _) = modern_shader_bytes::full_graphics_constants();
        let vertex = device.create_vertex_shader(&vertex).map_err(js)?;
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
                &vertex,
            )
            .map_err(js)?;
        let positions = [
            [0f32, 3., 0.5, 1.],
            [0., -3., 0.5, 1.],
            [-4., 0., 0.5, 1.],
            [-1., 1., 0.5, 1.],
            [3., 1., 0.5, 1.],
            [-1., -3., 0.5, 1.],
        ];
        let vertices = device
            .create_buffer(
                BufferDesc {
                    byte_width: 96,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&positions)),
            )
            .map_err(js)?;
        let depth = device
            .create_depth_stencil_state(DepthStencilDesc {
                depth_enable: false,
                ..Default::default()
            })
            .map_err(js)?;
        ctx.set_depth_stencil_state(Some(&depth), 0).map_err(js)?;
        ctx.set_vertex_shader(Some(&vertex)).map_err(js)?;
        ctx.set_input_layout(Some(&layout)).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_vertex_buffer(0, Some(&vertices), 16, 0)
            .map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
        let desc = Texture2DDesc {
            width: 1,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Abgr8888,
            bind: TextureBind::RENDER_TARGET,
            usage: TextureUsage::Default,
        };
        let output = device.create_texture_2d(desc, None).map_err(js)?;
        let output_view = device.create_render_target_view(&output).map_err(js)?;
        let multisampled = device.create_multisampled_texture_2d(desc, 8).map_err(js)?;
        let ms_view = device
            .create_render_target_view(&multisampled)
            .map_err(js)?;
        let readbacks = renderer.statistics().readbacks;
        let mut checks = Vec::new();
        for (samples, coverage, write_mask, expected) in [
            (4, 0x5, !0, [0, 255, 0, 255]),
            (8, 0x3a, !0, [0, 255, 0, 255]),
            (16, 0x9d16, !0, [0, 255, 0, 255]),
            (1, 1, 0x80, [0, 32, 223, 255]),
        ] {
            let shader = device
                .create_pixel_shader(&modern_shader_bytes::coverage_input_pixel_shader(
                    coverage, false,
                ))
                .map_err(js)?;
            let raster = device
                .create_rasterizer_state_with_forced_samples(
                    RasterizerDesc {
                        cull: Cull::None,
                        ..Default::default()
                    },
                    RasterizerOptions::default(),
                    samples,
                )
                .map_err(js)?;
            ctx.set_rasterizer_state(Some(&raster)).map_err(js)?;
            ctx.set_pixel_shader(Some(&shader)).map_err(js)?;
            ctx.set_blend_state(None, None, write_mask).map_err(js)?;
            let view = if samples == 1 { &ms_view } else { &output_view };
            ctx.set_render_target(Some(view)).map_err(js)?;
            ctx.clear_render_target_view(renderer, view, [0., 0., 1., 1.])
                .map_err(js)?;
            ctx.draw(renderer, 3, if samples == 1 { 3 } else { 0 })
                .map_err(js)?;
            if samples == 1 {
                ctx.resolve_texture_2d(renderer, (&output, 0, 0), (&multisampled, 0, 0))
                    .map_err(js)?;
            }
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..desc
                    },
                    None,
                )
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &output)
                .map_err(js)?;
            checks.push((staging, expected));
        }

        let uint = Texture2DDesc {
            format: PixelFormat::Typed(TypedFormat::Rgba8Uint),
            ..desc
        };
        let uint_target = device.create_texture_2d(uint, None).map_err(js)?;
        let uint_view = device.create_render_target_view(&uint_target).map_err(js)?;
        let mut blend = BlendTargetsDesc::default();
        blend.targets[0].write_mask = 5;
        let xor = device
            .create_blend_state_with_logic(blend, Some(LogicOp::Xor))
            .map_err(js)?;
        let shader = device
            .create_pixel_shader(&modern_shader_bytes::integer_target_pixel_shader(
                false,
                [0x11, 0x22, 0x44, 0x88],
            ))
            .map_err(js)?;
        ctx.set_blend_state(Some(&xor), None, !0).map_err(js)?;
        ctx.set_rasterizer_state(Some(
            &device
                .create_rasterizer_state(RasterizerDesc {
                    cull: Cull::None,
                    ..Default::default()
                })
                .map_err(js)?,
        ))
        .map_err(js)?;
        ctx.set_pixel_shader(Some(&shader)).map_err(js)?;
        ctx.set_render_target(Some(&uint_view)).map_err(js)?;
        ctx.clear_render_target_view(renderer, &uint_view, [18., 34., 90., 255.])
            .map_err(js)?;
        for expected in [[3, 34, 30, 255], [18, 34, 90, 255]] {
            ctx.draw(renderer, 3, 3).map_err(js)?;
            let staging = device
                .create_texture_2d(
                    Texture2DDesc {
                        bind: TextureBind(0),
                        usage: TextureUsage::Staging(CpuAccess::Read),
                        ..uint
                    },
                    None,
                )
                .map_err(js)?;
            ctx.copy_texture_2d(renderer, &staging, &uint_target)
                .map_err(js)?;
            checks.push((staging, expected));
        }
        if renderer.statistics().readbacks != readbacks {
            return Err(js(
                "Forced sampling or logic operations issued an internal GPU readback",
            ));
        }
        for (index, (staging, expected)) in checks.into_iter().enumerate() {
            let mapped = ctx
                .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
                .await
                .map_err(js)?;
            let pixel = &mapped.bytes().unwrap()[..4];
            if pixel != expected {
                return Err(js(format!(
                    "Forced sampling or logic case {index} produced {pixel:?}, expected {expected:?}"
                )));
            }
            mapped.unmap().map_err(js)?;
        }
        verify_qualified_forced_sampling_pair(
            renderer,
            &factory,
            FeatureLevel::Level11_0,
            &positions,
        )
        .await?;
        verify_qualified_forced_sampling_pair(
            renderer,
            &factory,
            FeatureLevel::Level11_1,
            &positions,
        )
        .await
    }
}

async fn verify_qualified_forced_sampling_pair(
    renderer: &mut Renderer,
    factory: &ringdx::dxgi::Factory,
    level: ringdx::direct3d11::FeatureLevel,
    positions: &[[f32; 4]; 6],
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, DepthStencilDesc, Error,
            FeatureLevel, InputElement, MapMode, OutputUav, OutputUavSlot, RasterizerDesc,
            RasterizerOptions,
            creation::{DeviceOutputs, DeviceRequest, create_device},
        },
        graphics::{
            Cull, TypedFormat,
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
    };
    let output = create_device(
        factory,
        renderer,
        DeviceRequest {
            feature_levels: Some(&[level as u32]),
            ..Default::default()
        },
        DeviceOutputs {
            device: true,
            immediate_context: true,
        },
    )
    .map_err(js)?;
    if output.feature_level != level {
        return Err(js(format!(
            "Requested {level:?}, got {:?}",
            output.feature_level
        )));
    }
    let device = output.device.unwrap();
    let context = output.immediate_context.unwrap();
    let mut options = [0; 56];
    device.check_feature_support(5, &mut options).map_err(js)?;
    let option = |index: usize| u32::from_le_bytes(options[index * 4..][..4].try_into().unwrap());
    if [option(1), option(9), option(10)] != [1, 1, 1] {
        return Err(js(format!(
            "Qualified {level:?} forced sample and dynamic SRV options differ from the implemented paths"
        )));
    }

    let rasterizer = |samples| {
        device.create_rasterizer_state_with_forced_samples(
            RasterizerDesc {
                cull: Cull::None,
                ..Default::default()
            },
            RasterizerOptions::default(),
            samples,
        )
    };
    let level_11_0 = level == FeatureLevel::Level11_0;
    if level_11_0 && !matches!(rasterizer(16), Err(Error::UNSUPPORTED)) {
        return Err(js("Qualified FL11.0 accepted 16 forced samples"));
    }
    let vertex = device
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
            &vertex,
        )
        .map_err(js)?;
    let vertices = device
        .create_buffer(
            BufferDesc {
                byte_width: 96,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::bytes_of(positions)),
        )
        .map_err(js)?;
    let depth = device
        .create_depth_stencil_state(DepthStencilDesc {
            depth_enable: false,
            ..Default::default()
        })
        .map_err(js)?;
    let pixel = device
        .create_pixel_shader(&modern_shader_bytes::coverage_uav_pixel_shader())
        .map_err(js)?;
    context
        .set_depth_stencil_state(Some(&depth), 0)
        .map_err(js)?;
    context.set_vertex_shader(Some(&vertex)).map_err(js)?;
    context.set_pixel_shader(Some(&pixel)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&vertices), 16, 0)
        .map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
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
    let reads = renderer.statistics().readbacks;
    let mut results = Vec::new();
    let cases: &[(u32, u32)] = if level_11_0 {
        &[(4, 0x5), (8, 0x3a)]
    } else {
        &[(16, 0x9d16)]
    };
    for &(samples, coverage) in cases {
        let buffer = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Raw,
                None,
            )
            .map_err(js)?;
        let uav = device
            .create_buffer_unordered_access_view(&buffer, 0..1)
            .map_err(js)?;
        context
            .set_output_merger(
                Some((&[], None)),
                Some((
                    0,
                    &[OutputUavSlot {
                        view: Some(OutputUav::Buffer(&uav)),
                        initial_count: u32::MAX,
                    }],
                )),
            )
            .map_err(js)?;
        context
            .set_rasterizer_state(Some(&rasterizer(samples).map_err(js)?))
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 4,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &buffer)
            .map_err(js)?;
        results.push((staging, coverage.to_le_bytes().to_vec()));
    }

    if level_11_0 {
        let source = device
            .create_buffer(
                BufferDesc {
                    byte_width: 16,
                    bind: BufferBind::SHADER_RESOURCE,
                    usage: BufferUsage::Dynamic,
                },
                Some(bytemuck::bytes_of(&[19u32, 31, 41, 59])),
            )
            .map_err(js)?;
        let view = device
            .create_typed_buffer_shader_resource_view(&source, TypedFormat::R32Uint, 1..3)
            .map_err(js)?;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_typed_buffer_shader())
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_shader_resource(4, Some(&view))
            .map_err(js)?;
        for value in [41u32, 73] {
            if value == 73 {
                let mut map = context
                    .map_buffer_with_renderer(renderer, &source, MapMode::WriteNoOverwrite)
                    .await
                    .map_err(js)?;
                map.bytes_mut().unwrap()[8..12].copy_from_slice(&value.to_le_bytes());
                map.unmap().map_err(js)?;
            }
            let destination = device
                .create_buffer(
                    BufferDesc {
                        byte_width: 8,
                        bind: BufferBind::UNORDERED_ACCESS,
                        usage: BufferUsage::Default,
                    },
                    None,
                )
                .map_err(js)?;
            let uav = device
                .create_typed_buffer_unordered_access_view(&destination, TypedFormat::R32Uint, 0..2)
                .map_err(js)?;
            context
                .set_compute_unordered_access_view(0, Some(&uav))
                .map_err(js)?;
            context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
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
            context
                .copy_buffer_with_renderer(renderer, &staging, &destination)
                .map_err(js)?;
            results.push((staging, bytemuck::bytes_of(&[1u32, value]).to_vec()));
        }
    }

    if renderer.statistics().readbacks != reads {
        return Err(js(
            "Qualified forced sampling or dynamic SRV map performed an internal readback",
        ));
    }
    for (staging, expected) in results {
        let mapped = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        if mapped.bytes() != Some(&expected[..]) {
            return Err(js(format!(
                "Qualified {level:?} forced sample or SRV result {:?}, expected {expected:?}",
                mapped.bytes()
            )));
        }
        mapped.unmap().map_err(js)?;
    }
    Ok(())
}
