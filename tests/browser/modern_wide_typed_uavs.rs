#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_wide_typed_uavs(
        &mut self,
        spatial: bool,
        qualified: bool,
    ) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                BufferBind, BufferDesc, BufferUsage, CpuAccess, Device, InputElement, MapMode,
                OutputUav, OutputUavSlot, Texture2DDesc, TextureBind, TextureData, TextureUsage,
            },
            dxgi::{AdapterDesc, Factory},
            graphics::{
                Cull, TypedFormat,
                modern::{VertexFormat, Viewport},
                programmable::Assembly,
            },
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(290)]).map_err(js)?;
        let device = if qualified {
            qualified_level_11_1_device(&factory, renderer)?
        } else {
            Device::new(factory.enum_adapter(0).map_err(js)?, renderer)
        };
        let context = device.immediate_context();
        let width = if spatial { 1025 } else { 3 };
        let guard = vec![0x3300_0000u32; width as usize];
        let mut initial = vec![0u32; width as usize];
        let mut textures = Vec::new();
        let mut views = Vec::new();
        let mut read = Vec::new();
        for slot in 0..64u32 {
            let (format, value) = match slot % 3 {
                0 => (TypedFormat::R32Uint, 0x9248_0000 | slot),
                1 => (TypedFormat::R32Sint, 0xedb7_0000 | slot),
                _ => (TypedFormat::R32Float, (-0.5 - slot as f32).to_bits()),
            };
            let format = PixelFormat::Typed(format);
            if !renderer.modern_texture_support(format).typed_uav_load {
                return Err(js(format!(
                    "Mandatory typed UAV load missing for {format:?}"
                )));
            }
            let desc = Texture2DDesc {
                width,
                height: 1,
                mip_levels: 1,
                format,
                bind: TextureBind::UNORDERED_ACCESS,
                usage: TextureUsage::Default,
            };
            let stage_desc = Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            };
            initial[0] = value;
            let data = TextureData {
                bytes: bytemuck::cast_slice(&initial),
                row_pitch: width * 4,
            };
            let layer = slot % 2;
            let (texture, stage) = if layer == 0 {
                (
                    device.create_texture_2d(desc, Some(&[data])).map_err(js)?,
                    device.create_texture_2d(stage_desc, None).map_err(js)?,
                )
            } else {
                let guard = TextureData {
                    bytes: bytemuck::cast_slice(&guard),
                    row_pitch: width * 4,
                };
                (
                    device
                        .create_texture_2d_array(desc, 2, Some(&[guard, data]))
                        .map_err(js)?,
                    device
                        .create_texture_2d_array(stage_desc, 2, None)
                        .map_err(js)?,
                )
            };
            views.push(
                device
                    .create_texture_unordered_access_view(&texture, 0)
                    .map_err(js)?,
            );
            textures.push(texture);
            read.push((stage, layer, value));
        }

        let baseline = renderer.statistics().readbacks;
        let compute = device
            .create_compute_shader(&modern_shader_bytes::wide_typed_uav_copy_shader(false))
            .map_err(|error| js(format!("64 typed UAV compute shader: {error:?}")))?;
        context.set_compute_shader(Some(&compute)).map_err(js)?;
        for (slot, view) in views.iter().enumerate() {
            context
                .set_compute_texture_unordered_access_view(slot as u32, Some(view))
                .map_err(js)?;
        }
        context
            .dispatch(renderer, [1, 1, 1])
            .map_err(|error| js(format!("64 typed UAV compute dispatch: {error:?}")))?;
        for slot in 0..64 {
            context
                .set_compute_texture_unordered_access_view(slot, None)
                .map_err(js)?;
        }

        let vertices = [
            [-1.0f32, 1.0, 0.5, 1.0],
            [3.0, 1.0, 0.5, 1.0],
            [-1.0, -3.0, 0.5, 1.0],
        ];
        let vertex_buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: std::mem::size_of_val(&vertices) as u32,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&vertices)),
            )
            .map_err(js)?;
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
        context.set_vertex_shader(Some(&vertex)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&vertex_buffer), 16, 0)
            .map_err(js)?;
        context.set_cull_mode(Cull::None).map_err(js)?;
        context
            .set_topology(Some(Assembly::Triangles))
            .map_err(js)?;
        context
            .set_viewport(Some(Viewport {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
                near: 0.0,
                far: 1.0,
            }))
            .map_err(js)?;
        let pixel = device
            .create_pixel_shader(&modern_shader_bytes::wide_typed_uav_copy_shader(true))
            .map_err(|error| js(format!("64 typed UAV pixel shader: {error:?}")))?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let slots: Vec<_> = views
            .iter()
            .map(|view| OutputUavSlot {
                view: Some(OutputUav::Texture(view)),
                initial_count: u32::MAX,
            })
            .collect();
        context
            .set_output_merger(Some((&[], None)), Some((0, &slots)))
            .map_err(js)?;
        context
            .draw(renderer, 3, 0)
            .map_err(|error| js(format!("64 typed UAV pixel draw: {error:?}")))?;
        for (source, (stage, _, _)) in textures.iter().zip(&read) {
            context
                .copy_texture_2d(renderer, stage, source)
                .map_err(js)?;
        }
        if renderer.statistics().readbacks != baseline {
            return Err(js(
                "64 typed UAV compute/pixel copies performed an internal readback",
            ));
        }
        for (slot, (stage, layer, value)) in read.iter().enumerate() {
            let mapped = context
                .map_texture_2d(renderer, stage, 0, *layer, MapMode::Read)
                .await
                .map_err(js)?;
            let bytes = &mapped.bytes().unwrap()[..12];
            if bytes != bytemuck::bytes_of(&[*value; 3]) {
                return Err(js(format!(
                    "Typed UAV {slot} layer {layer} had bytes {bytes:?}"
                )));
            }
            mapped.unmap().map_err(js)?;
            if *layer != 0 {
                let guard = context
                    .map_texture_2d(renderer, stage, 0, 0, MapMode::Read)
                    .await
                    .map_err(js)?;
                if &guard.bytes().unwrap()[..12] != bytemuck::bytes_of(&[0x3300_0000u32; 3]) {
                    return Err(js(format!("Typed UAV {slot} changed the guard layer")));
                }
                guard.unmap().map_err(js)?;
            }
        }
        Ok(())
    }
}
