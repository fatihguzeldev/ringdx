#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_preraster_texture_uavs(&mut self) -> Result<(), JsValue> {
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
        let factory = Factory::new(vec![AdapterDesc::new(302)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, renderer);
        let ctx = device.immediate_context();

        let geometry = [
            [-1.0f32, 1.0, 0.5, 1.0],
            [3.0, 1.0, 0.5, 1.0],
            [-1.0, -3.0, 0.5, 1.0],
        ];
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
        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::typed_uav_vertex_shader())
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
        ctx.set_vertex_buffer(0, Some(&vertices), 16, 0)
            .map_err(js)?;
        ctx.set_cull_mode(Cull::None).map_err(js)?;
        ctx.set_topology(Some(Assembly::Triangles)).map_err(js)?;
        ctx.set_viewport(Some(Viewport {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            near: 0.0,
            far: 1.0,
        }))
        .map_err(js)?;

        let desc = Texture2DDesc {
            width: 2,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(desc, None).map_err(js)?;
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
        let view = device
            .create_texture_unordered_access_view(&texture, 0)
            .map_err(js)?;
        ctx.set_output_merger(
            Some((&[], None)),
            Some((
                1,
                &[OutputUavSlot {
                    view: Some(OutputUav::Texture(&view)),
                    initial_count: u32::MAX,
                }],
            )),
        )
        .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::shared_graphics_texture_uav_pixel_shader())
            .map_err(js)?;
        ctx.set_pixel_shader(Some(&pixel)).map_err(js)?;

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
        let reads = renderer.statistics().readbacks;
        ctx.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        ctx.set_compute_unordered_access_view(0, None).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("VS+PS typed UAV: {error:?}")))?;

        let vertex = device
            .create_vertex_shader(&modern_shader_bytes::position_only_vertex_shader())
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
        ctx.set_pixel_shader(None).map_err(js)?;
        ctx.set_viewport(None).map_err(js)?;
        let geometry = device
            .create_geometry_shader(&modern_shader_bytes::typed_uav_geometry_shader())
            .map_err(js)?;
        ctx.set_geometry_shader(Some(&geometry)).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("GS typed UAV: {error:?}")))?;

        ctx.set_geometry_shader(None).map_err(js)?;
        let (hs, ds) = modern_shader_bytes::typed_uav_tessellation_shaders();
        let hs = device
            .create_hull_shader(&hs)
            .map_err(|error| js(format!("Typed UAV hull shader: {error:?}")))?;
        let ds = device
            .create_domain_shader(&ds)
            .map_err(|error| js(format!("Typed UAV domain shader: {error:?}")))?;
        ctx.set_hull_shader(Some(&hs)).map_err(js)?;
        ctx.set_domain_shader(Some(&ds)).map_err(js)?;
        ctx.set_patch_topology(Some(3)).map_err(js)?;
        ctx.draw_instanced_indirect(renderer, &packet, 0)
            .map_err(|error| js(format!("HS+DS typed UAV: {error:?}")))?;

        ctx.copy_texture_2d(renderer, &staging, &texture)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads {
            return Err(js(
                "Opaque pre-raster typed UAV commands performed a CPU readback",
            ));
        }
        let output = ctx
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if &output.bytes().unwrap()[..8] != bytemuck::bytes_of(&[6u32, 7]) {
            return Err(js(format!(
                "Pre-raster typed UAV stage counters differed: {:?}",
                output.bytes()
            )));
        }
        output.unmap().map_err(js)
    }
}
