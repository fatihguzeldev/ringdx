#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_extended_uav_slots(&mut self, wide: bool) -> Result<(), JsValue> {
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
        let factory = Factory::new(vec![AdapterDesc::new(290)]).map_err(js)?;
        let device = if wide {
            Device::new(factory.enum_adapter(0).map_err(js)?, renderer)
        } else {
            qualified_level_11_1_device(&factory, renderer)?
        };
        let context = device.immediate_context();
        let desc = BufferDesc {
            byte_width: if wide { 256 } else { 32 },
            bind: BufferBind::UNORDERED_ACCESS,
            usage: BufferUsage::Default,
        };
        let mut initial = vec![0u32; desc.byte_width as usize / 4];
        initial[..8].copy_from_slice(&[10, 20, 30, 40, 50, 60, 70, 80]);
        let buffers = (0..64)
            .map(|_| {
                device
                    .create_storage_buffer(
                        desc,
                        BufferLayout::Raw,
                        Some(bytemuck::cast_slice(&initial)),
                    )
                    .map_err(js)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let views = buffers
            .iter()
            .map(|buffer| {
                device
                    .create_buffer_unordered_access_view(buffer, 4..desc.byte_width / 4 - 1)
                    .map_err(|error| js(format!("extended raw UAV view: {error:?}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let staging = device
            .create_buffer(
                BufferDesc {
                    byte_width: 32 * 64,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                None,
            )
            .map_err(js)?;
        let slots: Vec<_> = (0..64).collect();
        for (slot, view) in views.iter().enumerate() {
            context
                .set_compute_unordered_access_view(slot as u32, Some(view))
                .map_err(js)?;
        }

        let baseline = renderer.statistics().readbacks;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::extended_uav_shader(
                false, &slots, 1000,
            ))
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .dispatch(renderer, [1, 1, 1])
            .map_err(|error| js(format!("64-slot compute dispatch: {error:?}")))?;
        let sparse = device
            .create_compute_shader(&modern_shader_bytes::extended_uav_shader(
                false,
                &[0, 63],
                2000,
            ))
            .map_err(js)?;
        context.set_compute_shader(Some(&sparse)).map_err(js)?;
        context
            .dispatch(renderer, [1, 1, 1])
            .map_err(|error| js(format!("sparse compute dispatch: {error:?}")))?;
        for (slot, buffer) in buffers.iter().enumerate() {
            context
                .set_compute_unordered_access_view(slot as u32, None)
                .map_err(js)?;
            context
                .copy_buffer_region_with_renderer(
                    renderer,
                    &staging,
                    (slot * 32) as u32,
                    buffer,
                    0..32,
                )
                .map_err(js)?;
        }
        if renderer.statistics().readbacks != baseline {
            return Err(js("64-slot compute UAVs performed an internal readback"));
        }
        let mapped = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        for (slot, bytes) in mapped.bytes().unwrap().chunks_exact(32).enumerate() {
            let base = if slot == 0 || slot == 63 { 2000 } else { 1000 };
            let expected = [10, 20, 30, 40, 50, base + slot as u32, 70, 80];
            if bytes != bytemuck::bytes_of(&expected) {
                return Err(js(format!("compute UAV {slot} had bytes {bytes:?}")));
            }
        }
        mapped.unmap().map_err(js)?;

        let vertex = device
            .create_buffer(
                BufferDesc {
                    byte_width: 48,
                    bind: BufferBind::VERTEX,
                    usage: BufferUsage::Immutable,
                },
                Some(bytemuck::bytes_of(&[
                    [-1.0f32, 1.0, 0.5, 1.0],
                    [3.0, 1.0, 0.5, 1.0],
                    [-1.0, -3.0, 0.5, 1.0],
                ])),
            )
            .map_err(js)?;
        let vs = device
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
                &vs,
            )
            .map_err(js)?;
        context.set_vertex_shader(Some(&vs)).map_err(js)?;
        context.set_input_layout(Some(&input)).map_err(js)?;
        context
            .set_vertex_buffer(0, Some(&vertex), 16, 0)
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
            .create_pixel_shader(&modern_shader_bytes::extended_uav_shader(
                true, &slots, 3000,
            ))
            .map_err(js)?;
        context.set_pixel_shader(Some(&pixel)).map_err(js)?;
        let binding: Vec<_> = views
            .iter()
            .map(|view| OutputUavSlot {
                view: Some(OutputUav::Buffer(view)),
                initial_count: u32::MAX,
            })
            .collect();
        context
            .set_output_merger(Some((&[], None)), Some((0, &binding)))
            .map_err(js)?;
        let after_compute = renderer.statistics().readbacks;
        context
            .draw(renderer, 3, 0)
            .map_err(|error| js(format!("64-slot pixel draw: {error:?}")))?;
        context
            .set_output_merger(Some((&[], None)), Some((0, &[])))
            .map_err(js)?;
        for (slot, buffer) in buffers.iter().enumerate() {
            context
                .copy_buffer_region_with_renderer(
                    renderer,
                    &staging,
                    (slot * 32) as u32,
                    buffer,
                    0..32,
                )
                .map_err(js)?;
        }
        if renderer.statistics().readbacks != after_compute {
            return Err(js("64-slot pixel UAVs performed an internal readback"));
        }
        let mapped = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        for (slot, bytes) in mapped.bytes().unwrap().chunks_exact(32).enumerate() {
            let expected = [10, 20, 30, 40, 50, 3000 + slot as u32, 70, 80];
            if bytes != bytemuck::bytes_of(&expected) {
                return Err(js(format!("pixel UAV {slot} had bytes {bytes:?}")));
            }
        }
        mapped.unmap().map_err(js)?;

        let texture_desc = Texture2DDesc {
            width: 2,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Typed(TypedFormat::R32Uint),
            bind: TextureBind::UNORDERED_ACCESS,
            usage: TextureUsage::Default,
        };
        let texture = device.create_texture_2d(texture_desc, None).map_err(js)?;
        let texture_stage = device
            .create_texture_2d(
                Texture2DDesc {
                    usage: TextureUsage::Staging(CpuAccess::Read),
                    bind: TextureBind(0),
                    ..texture_desc
                },
                None,
            )
            .map_err(js)?;
        let view = device
            .create_texture_unordered_access_view(&texture, 0)
            .map_err(js)?;
        let before = renderer.statistics().readbacks;
        let producer = device
            .create_compute_shader(&modern_shader_bytes::extended_texture_uav_shader(
                false, 63, 23,
            ))
            .map_err(js)?;
        context.set_compute_shader(Some(&producer)).map_err(js)?;
        context
            .set_compute_texture_unordered_access_view(63, Some(&view))
            .map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        let consumer = device
            .create_pixel_shader(&modern_shader_bytes::extended_texture_uav_shader(
                true, 63, 7,
            ))
            .map_err(js)?;
        context.set_pixel_shader(Some(&consumer)).map_err(js)?;
        context
            .set_output_merger(
                Some((&[], None)),
                Some((
                    63,
                    &[OutputUavSlot {
                        view: Some(OutputUav::Texture(&view)),
                        initial_count: u32::MAX,
                    }],
                )),
            )
            .map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        context
            .copy_texture_2d(renderer, &texture_stage, &texture)
            .map_err(js)?;
        if renderer.statistics().readbacks != before {
            return Err(js(
                "typed UAV u63 producer/consumer chain performed a GPU readback",
            ));
        }
        let mapped = context
            .map_texture_2d(renderer, &texture_stage, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        if &mapped.bytes().unwrap()[..8] != bytemuck::bytes_of(&[0u32, 30]) {
            return Err(js(format!(
                "typed UAV u63 lost producer ordering or targeted the wrong texel: {:?}",
                mapped.bytes()
            )));
        }
        mapped.unmap().map_err(js)
    }
}
