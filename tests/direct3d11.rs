use ringdx::{
    direct3d11::{Device, Error, TextureResource},
    dxgi::{AdapterDesc, Factory},
    graphics::{Clear, DeviceLoss, Draw, Image, RenderError, Renderer, modern},
};
use std::{
    future::Future,
    ops::Range,
    rc::Rc,
    task::{Context, Poll, Waker},
};

#[path = "support/dxbc.rs"]
mod dxbc_fixtures;

fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test renderer should complete synchronously"),
    }
}

#[derive(Default)]
struct TestRenderer {
    loss: DeviceLoss,
    submissions: usize,
    clears: Vec<(Image, [f32; 4])>,
    remove_on_submit: bool,
    modern_draws: Vec<CapturedDraw>,
    depth_clears: Vec<(u64, Option<f32>, Option<u8>)>,
    texture_resolves: Vec<(u32, u32)>,
    texture_scales: Vec<((u32, u32), (u32, u32))>,
    texture_copies: Vec<(u64, u64, ringdx::graphics::Rect, u32, u32)>,
}

struct CapturedDraw {
    target: u64,
    color_outputs: [modern::ColorOutput; modern::COLOR_TARGET_SLOTS],
    depth: Option<u64>,
    raster: ringdx::graphics::programmable::Raster,
    depth_bias_slope: f32,
    scissor: Option<ringdx::graphics::Rect>,
    blend_factor: [f32; 4],
    pipeline: Rc<modern::Pipeline>,
    vertex: Rc<[u8]>,
    constants: [Option<Rc<[u8]>>; 2],
    range: Range<u32>,
    instances: Range<u32>,
    index_offset: Option<u32>,
    zero_indices: bool,
    base_vertex: i32,
}

impl Renderer for TestRenderer {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }
    fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
        Err(RenderError::Unsupported)
    }
    fn draw_modern(&mut self, draw: &modern::Draw<'_>) -> Result<(), RenderError> {
        self.modern_draws.push(CapturedDraw {
            target: draw.attachments().next().unwrap().id(),
            color_outputs: draw.color_outputs,
            depth: draw.depth.map(Image::id),
            raster: draw.raster.clone(),
            depth_bias_slope: draw.depth_bias_slope,
            scissor: draw.scissor,
            blend_factor: draw.blend_constant,
            pipeline: draw.pipeline.clone(),
            vertex: draw.streams[3]
                .as_ref()
                .unwrap()
                .data
                .host()
                .unwrap()
                .clone(),
            constants: std::array::from_fn(|stage| {
                draw.constants[stage][1]
                    .as_ref()
                    .and_then(modern::BufferData::host)
                    .cloned()
            }),
            range: draw.range.clone(),
            instances: draw.instances.clone(),
            index_offset: draw.indices.map(|index| index.byte_offset),
            zero_indices: draw.indices.is_some_and(|index| {
                matches!(&index.data, modern::BufferData::Device(memory) if memory.is_initial_zero())
            }),
            base_vertex: draw.base_vertex,
        });
        Ok(())
    }
    fn clear(&mut self, clear: Clear<'_>) -> Result<(), RenderError> {
        self.clears
            .push((clear.target.clone(), clear.color.unwrap()));
        Ok(())
    }
    fn clear_depth_stencil(
        &mut self,
        depth: &Image,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<(), RenderError> {
        self.depth_clears.push((depth.id(), z, stencil));
        Ok(())
    }
    fn modern_texture_support(
        &self,
        format: ringdx::graphics::PixelFormat,
    ) -> modern::TextureSupport {
        use ringdx::graphics::PixelFormat;
        modern::TextureSupport {
            texture_1d: format == PixelFormat::Abgr8888,
            render_target: format == PixelFormat::Abgr8888,
            sample_count_four: format == PixelFormat::Abgr8888,
            multisample_resolve: format == PixelFormat::Abgr8888,
            ..Default::default()
        }
    }
    fn resolve_color(&mut self, source: &Image, dest: &Image) -> Result<(), RenderError> {
        self.texture_resolves
            .push((source.sample_count(), dest.sample_count()));
        Ok(())
    }
    fn stretch_rect(
        &mut self,
        source: &Image,
        from: ringdx::graphics::Rect,
        dest: &Image,
        to: ringdx::graphics::Rect,
        linear: bool,
    ) -> Result<(), RenderError> {
        assert!(linear);
        assert_eq!(
            (from.left, from.top, from.right, from.bottom),
            (0, 0, source.width(), source.height())
        );
        assert_eq!(
            (to.left, to.top, to.right, to.bottom),
            (0, 0, dest.width(), dest.height())
        );
        self.texture_scales.push((
            (source.width(), source.height()),
            (dest.width(), dest.height()),
        ));
        Ok(())
    }
    fn copy_rect(
        &mut self,
        source: &Image,
        region: ringdx::graphics::Rect,
        dest: &Image,
        x: u32,
        y: u32,
    ) -> Result<(), RenderError> {
        self.texture_copies
            .push((source.id(), dest.id(), region, x, y));
        Ok(())
    }
    fn preload(&mut self, _: &Image) -> Result<(), RenderError> {
        Ok(())
    }
    fn submit_pending(&mut self) -> Result<(), RenderError> {
        self.submissions += 1;
        if self.remove_on_submit {
            return Err(RenderError::DeviceLost);
        }
        Ok(())
    }
}

#[test]
fn immediate_context_keeps_its_device_and_object_identity() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let context = device.immediate_context();
    assert!(context.same_object(&device.immediate_context()));
    assert!(!context.same_object(&sibling.immediate_context()));
    assert!(context.device().same_object(&device));
    drop(device);
    assert!(context.same_object(&context.device().immediate_context()));
    context.flush(&mut queue).unwrap();
    assert_eq!(queue.submissions, 1);
}

#[test]
fn flushing_rejects_a_foreign_or_removed_backend_without_submitting() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let mut foreign = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    assert_eq!(context.flush(&mut foreign), Err(Error::INVALID_CALL));
    assert_eq!(foreign.submissions, 0);
    queue.loss.report();
    assert_eq!(context.flush(&mut queue), Err(Error::DEVICE_REMOVED));
    assert_eq!(queue.submissions, 0);
}

#[test]
fn a_backend_removal_result_stays_visible_on_the_device() {
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer {
        remove_on_submit: true,
        ..Default::default()
    };
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let result = device.immediate_context().flush(&mut queue);
    assert_eq!(result, Err(Error::DEVICE_REMOVED));
    queue.remove_on_submit = false;
    assert_eq!(
        device.immediate_context().flush(&mut queue),
        Err(Error::DEVICE_REMOVED)
    );
    assert_eq!(queue.submissions, 1);
}

#[test]
fn immediate_bindings_survive_context_reacquisition_and_release_with_the_device() {
    use ringdx::{dxgi, graphics::PixelFormat};

    let mut queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let mut chain = ready(factory.create_swap_chain(
        device.dxgi_device(),
        &mut queue,
        dxgi::SwapChainDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Abgr8888,
            buffer_count: 1,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Headless,
        },
    ))
    .unwrap();
    let resize = dxgi::ResizeBuffers {
        width: 3,
        height: 3,
        format: None,
        buffer_count: 0,
    };
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).unwrap())
        .unwrap();
    let view = device.create_render_target_view(&texture).unwrap();
    let context = device.immediate_context();
    context.set_render_target(Some(&view)).unwrap();
    assert!(context.clone().render_target().unwrap().same_object(&view));
    drop((context, view, texture));
    assert_eq!(
        ready(chain.resize_buffers(&mut queue, resize)),
        Err(dxgi::Error::INVALID_CALL)
    );

    let context = device.immediate_context();
    assert_eq!(context.render_target().unwrap().dimensions(), (2, 2));
    context.clear_state().unwrap();
    assert!(context.render_target().is_none());
    ready(chain.resize_buffers(&mut queue, resize)).unwrap();

    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).unwrap())
        .unwrap();
    let view = device.create_render_target_view(&texture).unwrap();
    context.set_render_target(Some(&view)).unwrap();
    drop((device, context, texture, view));
    // A binding's guest lease may not keep the device and its state alive in a cycle.
    ready(chain.resize_buffers(&mut queue, resize)).unwrap();
}

#[test]
fn geometry_buffers_validate_size_usage_and_device_ownership() {
    use ringdx::direct3d11::{BufferBind, BufferDesc, BufferUsage};

    let queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let immutable = BufferDesc {
        byte_width: 8,
        bind: BufferBind::VERTEX | BufferBind::INDEX,
        usage: BufferUsage::Immutable,
    };
    assert!(matches!(
        device.create_buffer(immutable, None),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_buffer(immutable, Some(&[0; 7])),
        Err(Error::INVALID_ARGUMENT)
    ));
    let buffer = device.create_buffer(immutable, Some(&[0; 9])).unwrap();
    assert_eq!(buffer.desc(), immutable);
    assert!(buffer.device().same_object(&device));
    assert!(buffer.same_object(&buffer.clone()));
    assert!(!buffer.same_object(&device.create_buffer(immutable, Some(&[0; 8])).unwrap()));
    assert_eq!(
        device.immediate_context().update_buffer(&buffer, &[0; 8]),
        Err(Error::INVALID_ARGUMENT)
    );

    let mutable = device
        .create_buffer(
            BufferDesc {
                usage: BufferUsage::Default,
                ..immutable
            },
            None,
        )
        .unwrap();
    assert_eq!(
        sibling.immediate_context().update_buffer(&mutable, &[7; 8]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        device.immediate_context().update_buffer(&mutable, &[0; 7]),
        Err(Error::INVALID_ARGUMENT)
    );
    device
        .immediate_context()
        .update_buffer(&mutable, &[7; 8])
        .unwrap();
}

#[test]
fn creates_null_geometry_stream_output_from_output_signatures() {
    use ringdx::direct3d11::StreamOutputElement;

    let renderer = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let vertex = dxbc_fixtures::geometry_vertex_shader();
    let (_, domain) = dxbc_fixtures::triangle_tessellation_shaders(2.0);
    let word = |offset| u32::from_le_bytes(vertex[offset..offset + 4].try_into().unwrap());
    let output = (0..word(28) as usize)
        .map(|index| word(32 + index * 4) as usize)
        .find(|&part| &vertex[part..part + 4] == b"OSGN")
        .unwrap();
    let mut signature = vertex[..36].to_vec();
    signature.extend_from_slice(&vertex[output..output + 8 + word(output + 4) as usize]);
    let size = signature.len() as u32;
    signature[24..28].copy_from_slice(&size.to_le_bytes());
    signature[28..32].copy_from_slice(&1u32.to_le_bytes());
    signature[32..36].copy_from_slice(&36u32.to_le_bytes());
    let element = StreamOutputElement {
        semantic: Some("COLOR"),
        semantic_index: 0,
        first_component: 0,
        components: 1,
        output_slot: 0,
    };
    for bytecode in [&vertex, &domain, &signature] {
        let shader = device
            .create_geometry_shader_with_stream_output(bytecode, &[element], &[4], false)
            .unwrap();
        assert!(shader.device().same_object(&device));
    }
    assert!(matches!(
        device.create_geometry_shader_with_stream_output(
            &dxbc_fixtures::pixel_shader(),
            &[element],
            &[4],
            false,
        ),
        Err(Error::UNSUPPORTED)
    ));
    signature.pop();
    assert!(matches!(
        device.create_geometry_shader_with_stream_output(&signature, &[element], &[4], false),
        Err(Error::INVALID_ARGUMENT)
    ));
}

#[test]
fn assembler_and_constant_slots_retain_current_objects_and_clear_to_defaults() {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferUsage},
        graphics::programmable::IndexWidth,
        shaders::ShaderStage,
    };

    let queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let other = Device::new(adapter, &queue);
    let context = device.immediate_context();
    let desc = BufferDesc {
        byte_width: 32,
        usage: BufferUsage::Default,
        bind: BufferBind::VERTEX | BufferBind::INDEX,
    };
    let geometry = device.create_buffer(desc, None).unwrap();
    let foreign = other.create_buffer(desc, None).unwrap();
    let constants = device
        .create_buffer(
            BufferDesc {
                bind: BufferBind::CONSTANT,
                ..desc
            },
            None,
        )
        .unwrap();
    assert!(matches!(
        device.create_buffer(
            BufferDesc {
                bind: BufferBind::CONSTANT,
                byte_width: 31,
                ..desc
            },
            None
        ),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_buffer(
            BufferDesc {
                bind: BufferBind::CONSTANT | BufferBind::VERTEX,
                ..desc
            },
            None
        ),
        Err(Error::INVALID_ARGUMENT)
    ));

    context
        .set_vertex_buffer(31, Some(&geometry), 8, 4)
        .unwrap();
    context
        .set_index_buffer(Some(&geometry), IndexWidth::U16, 2)
        .unwrap();
    context
        .set_constant_buffer(ShaderStage::Pixel, 0, Some(&constants))
        .unwrap();
    assert_eq!(
        context.set_vertex_buffer(31, Some(&foreign), 8, 4),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_index_buffer(Some(&constants), IndexWidth::U16, 2),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_constant_buffer(ShaderStage::Vertex, 0, Some(&geometry)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_constant_buffer(ShaderStage::Vertex, 14, Some(&constants)),
        Err(Error::INVALID_ARGUMENT)
    );

    let (stream, stride, offset) = device.immediate_context().vertex_buffer(31).unwrap();
    let (index, width, index_offset) = context.index_buffer().unwrap();
    assert_eq!(
        (stride, offset, width, index_offset),
        (8, 4, IndexWidth::U16, 2)
    );
    assert!(stream.same_object(&geometry));
    assert!(index.same_object(&geometry));
    assert!(
        context
            .constant_buffer(ShaderStage::Pixel, 0)
            .unwrap()
            .same_object(&constants)
    );
    assert!(context.constant_buffer(ShaderStage::Vertex, 0).is_none());

    context.clear_state().unwrap();
    assert!(context.vertex_buffer(31).is_none());
    assert!(context.index_buffer().is_none());
    assert!(context.constant_buffer(ShaderStage::Pixel, 0).is_none());
}

#[test]
fn shader_and_input_layout_objects_validate_stages_semantics_and_owners() {
    use ringdx::{direct3d11::InputElement, graphics::modern::VertexFormat};

    let queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let other = Device::new(adapter, &queue);
    let vertex_bytes = dxbc_fixtures::vertex_shader();
    let pixel_bytes = dxbc_fixtures::pixel_shader();
    let vertex = device.create_vertex_shader(&vertex_bytes).unwrap();
    let pixel = device.create_pixel_shader(&pixel_bytes).unwrap();
    assert!(vertex.device().same_object(&device));
    assert!(pixel.device().same_object(&device));
    assert!(vertex.same_object(&vertex.clone()));
    assert!(pixel.same_object(&pixel.clone()));
    assert!(matches!(
        device.create_vertex_shader(&pixel_bytes),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_pixel_shader(&vertex_bytes),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_vertex_shader(b"DXBC"),
        Err(Error::INVALID_ARGUMENT)
    ));

    let position = InputElement {
        semantic: "position",
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 0,
        offset: 0,
        per_instance: false,
    };
    let color = InputElement {
        semantic: "COLOR",
        offset: u32::MAX,
        format: VertexFormat::Unorm8x4,
        ..position
    };
    let layout = device
        .create_input_layout(&[position, color], &vertex)
        .unwrap();
    assert!(layout.same_object(&layout.clone()));
    assert!(layout.device().same_object(&device));
    assert!(matches!(
        device.create_input_layout(&[position], &vertex),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_input_layout(&[position, color, color], &vertex),
        Err(Error::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        device.create_input_layout(
            &[
                position,
                InputElement {
                    format: VertexFormat::Uint4,
                    ..color
                }
            ],
            &vertex
        ),
        Err(Error::UNSUPPORTED)
    ));
    assert!(matches!(
        other.create_input_layout(&[position, color], &vertex),
        Err(Error::INVALID_ARGUMENT)
    ));
}

#[test]
fn shader_draws_keep_buffer_versions_and_resolve_the_rotating_target_at_submission() {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferUsage, InputElement, MapMode},
        dxgi,
        graphics::{
            Cull, PixelFormat,
            modern::{VertexFormat, Viewport},
            programmable::{Assembly, IndexWidth},
        },
        shaders::ShaderStage,
    };

    let mut queue = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let mut chain = ready(factory.create_swap_chain(
        device.dxgi_device(),
        &mut queue,
        dxgi::SwapChainDesc {
            width: 16,
            height: 16,
            format: PixelFormat::Abgr8888,
            buffer_count: 2,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Headless,
        },
    ))
    .unwrap();
    let target = chain.get_buffer(0).unwrap();
    let first_storage = target.storage_id();
    let view = device
        .create_render_target_view(&device.texture_from_back_buffer(target).unwrap())
        .unwrap();
    let context = device.immediate_context();
    context.set_render_target(Some(&view)).unwrap();
    context
        .set_viewport(Some(Viewport {
            x: 2.5,
            y: 0.0,
            width: 8.,
            height: 8.,
            near: 0.1,
            far: 0.9,
        }))
        .unwrap();
    context.set_topology(Some(Assembly::Triangles)).unwrap();
    context.set_cull_mode(Cull::None).unwrap();

    let vertex = device
        .create_vertex_shader(&dxbc_fixtures::constant_vertex_shader())
        .unwrap();
    let pixel = device
        .create_pixel_shader(&dxbc_fixtures::constant_pixel_shader())
        .unwrap();
    let position = InputElement {
        semantic: "POSITION",
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 3,
        offset: 0,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(
            &[
                position,
                InputElement {
                    semantic: "COLOR",
                    offset: u32::MAX,
                    ..position
                },
            ],
            &vertex,
        )
        .unwrap();
    context.set_vertex_shader(Some(&vertex)).unwrap();
    context.set_pixel_shader(Some(&pixel)).unwrap();
    context.set_input_layout(Some(&layout)).unwrap();

    let vertex_data = device
        .create_buffer(
            BufferDesc {
                byte_width: 164,
                usage: BufferUsage::Dynamic,
                bind: BufferBind::VERTEX,
            },
            Some(&[11; 164]),
        )
        .unwrap();
    let index = device
        .create_buffer(
            BufferDesc {
                byte_width: 10,
                usage: BufferUsage::Immutable,
                bind: BufferBind::INDEX,
            },
            Some(&[0; 10]),
        )
        .unwrap();
    let constants = device
        .create_buffer(
            BufferDesc {
                byte_width: 16,
                usage: BufferUsage::Default,
                bind: BufferBind::CONSTANT,
            },
            Some(&[33; 16]),
        )
        .unwrap();
    context
        .set_vertex_buffer(3, Some(&vertex_data), 32, 4)
        .unwrap();
    context
        .set_index_buffer(Some(&index), IndexWidth::U16, 2)
        .unwrap();
    context
        .set_constant_buffer(ShaderStage::Pixel, 1, Some(&constants))
        .unwrap();
    use ringdx::direct3d11::{BlendDesc, RasterizerDesc, Texture2DDesc, TextureBind, TextureUsage};
    let depth = device
        .create_texture_2d(
            Texture2DDesc {
                width: 16,
                height: 16,
                mip_levels: 1,
                format: PixelFormat::Z24S8,
                bind: TextureBind::DEPTH_STENCIL,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let depth = device.create_depth_stencil_view(&depth, 0).unwrap();
    context
        .clear_depth_stencil_view(&mut queue, &depth, Some(4.0), Some(2))
        .unwrap();
    assert_eq!(queue.depth_clears[0].1, Some(1.0));
    assert_eq!(queue.depth_clears[0].2, Some(2));
    context
        .set_render_targets(context.render_target().as_ref(), Some(&depth))
        .unwrap();
    let raster = device
        .create_rasterizer_state(RasterizerDesc {
            cull: ringdx::graphics::Cull::None,
            slope_scaled_depth_bias: 1.5,
            scissor_enable: true,
            ..Default::default()
        })
        .unwrap();
    context.set_rasterizer_state(Some(&raster)).unwrap();
    context
        .set_scissor_rect(Some(ringdx::graphics::SignedRect::new(-5, 1, 14, 6)))
        .unwrap();
    let blend = device
        .create_blend_state(BlendDesc {
            write_mask: 3,
            ..Default::default()
        })
        .unwrap();
    context
        .set_blend_state(Some(&blend), Some([0.25; 4]), u32::MAX)
        .unwrap();
    context.draw_instanced(&mut queue, 3, 1, 2, 5).unwrap();

    let mut mapped = context
        .map_buffer(&vertex_data, MapMode::WriteDiscard)
        .unwrap();
    mapped.bytes_mut().unwrap().fill(22);
    assert_eq!(
        context.draw_instanced(&mut queue, 3, 1, 2, 5),
        Err(Error::INVALID_CALL)
    );
    mapped.unmap().unwrap();
    context.update_buffer(&constants, &[44; 16]).unwrap();
    ready(chain.present(&mut queue, 0, 0)).unwrap();
    let second_storage = chain.get_buffer(0).unwrap().storage_id();
    assert_ne!(first_storage, second_storage);
    context
        .draw_indexed_instanced(&mut queue, 3, 2, 1, 1, 9)
        .unwrap();
    assert_eq!(queue.modern_draws.len(), 2);

    let first = &queue.modern_draws[0];
    let second = &queue.modern_draws[1];
    assert_eq!(
        (first.target, second.target),
        (first_storage, second_storage)
    );
    assert_eq!(first.depth, Some(queue.depth_clears[0].0));
    assert_eq!(first.depth, second.depth);
    assert!(first.raster.depth_write);
    assert_eq!(first.depth_bias_slope, 1.5);
    assert_eq!(first.raster.depth_test, ringdx::graphics::Compare::Less);
    assert_eq!(first.color_outputs[0].write_mask, 3);
    assert_eq!(first.raster.sample_mask, 1);
    assert_eq!(first.raster.cull, ringdx::graphics::Cull::None);
    assert_eq!(first.blend_factor, [0.25; 4]);
    assert_eq!(
        first.scissor,
        Some(ringdx::graphics::Rect {
            left: 0,
            top: 1,
            right: 14,
            bottom: 6
        })
    );
    assert_eq!(
        (&*first.vertex, &*second.vertex),
        (&[11; 164][..], &[22; 164][..])
    );
    assert!(first.constants[0].is_none() && second.constants[0].is_none());
    assert_eq!(first.constants[1].as_deref(), Some(&[33; 16][..]));
    assert_eq!(second.constants[1].as_deref(), Some(&[44; 16][..]));
    assert_eq!(
        (
            first.range.clone(),
            first.instances.clone(),
            first.index_offset
        ),
        (2..5, 5..6, None)
    );
    assert_eq!(
        (
            second.range.clone(),
            second.instances.clone(),
            second.index_offset,
            second.base_vertex
        ),
        (1..4, 9..11, Some(2), 1)
    );
    assert!(Rc::ptr_eq(&first.pipeline, &second.pipeline));
    assert_eq!(first.pipeline.inputs()[0].slot, 3);
    assert_eq!(first.pipeline.inputs()[0].attributes[1].offset, 16);
    assert_eq!(first.pipeline.constant_buffers().len(), 2);
    assert!(!first.pipeline.uses_vertex_id());
    assert!(!first.pipeline.uses_instance_id());

    context.set_index_buffer(None, IndexWidth::U16, 0).unwrap();
    context.draw_indexed(&mut queue, 3, 17, 1).unwrap();
    assert_eq!(queue.modern_draws.len(), 3);
    let null = &queue.modern_draws[2];
    assert!(null.zero_indices);
    assert_eq!(null.range, 0..3);
    assert_eq!(null.index_offset, Some(0));
    assert_eq!(null.base_vertex, 1);
}

#[test]
fn opening_a_legacy_texture_checks_the_backend_and_retains_its_shared_token() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let queue = TestRenderer::default();
    let foreign = TestRenderer::default();
    let legacy = d3d9::Factory::for_renderer(d3d9::SdkProfile::D3d9Ex, Default::default(), &queue);
    let desc = AdapterDesc::new(legacy.adapter_luid(0).unwrap())
        .with_legacy_id(legacy.adapter_guid(0).unwrap());
    let factory = Factory::new(vec![desc]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let foreign = Device::new(factory.enum_adapter(0).unwrap(), &foreign);
    let mut legacy_device = legacy
        .create_device(
            1,
            1,
            d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888),
        )
        .unwrap();
    let mut shared = d3d9::SharedResources::new();
    let (texture, token) = shared
        .export_texture(
            &mut legacy_device,
            d3d9::SharedTextureDesc {
                width: 2,
                height: 2,
                format: PixelFormat::Abgr8888,
                usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
            },
        )
        .unwrap();
    assert!(matches!(
        foreign.open_shared_resource(&shared, token),
        Err(Error::INVALID_CALL)
    ));

    let first = device.open_shared_resource(&shared, token).unwrap();
    drop(texture);
    let second = device.open_shared_resource(&shared, token).unwrap();
    assert!(first.same_object(&first.clone()));
    assert!(!first.same_object(&second));
    assert!(second.device().same_object(&device));
    let view = device.create_render_target_view(&second).unwrap();
    assert!(
        matches!(view.resource(), TextureResource::Texture2D(resource) if resource.same_object(&second))
    );
    assert!(view.device().same_object(&device));
    drop((first, second));
    assert!(device.open_shared_resource(&shared, token).is_ok());
    drop(view);
    assert!(matches!(
        device.open_shared_resource(&shared, token),
        Err(Error::INVALID_ARGUMENT)
    ));
}

#[test]
fn a_deferred_list_holds_the_last_guest_view_and_replays_in_order() {
    use ringdx::{dxgi, graphics::PixelFormat};

    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let mut chain = ready(factory.create_swap_chain(
        device.dxgi_device(),
        &mut queue,
        dxgi::SwapChainDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Abgr8888,
            buffer_count: 1,
            effect: dxgi::SwapEffect::Sequential,
            output: dxgi::Output::Headless,
        },
    ))
    .unwrap();
    let mut deferred = device.create_deferred_context().unwrap();
    let texture = device
        .texture_from_back_buffer(chain.get_buffer(0).unwrap())
        .unwrap();
    let view = device.create_render_target_view(&texture).unwrap();
    let red = [1., 0., 0., 1.];
    let blue = [0., 0., 1., 1.];
    deferred.clear_render_target_view(&view, red).unwrap();
    deferred.clear_render_target_view(&view, blue).unwrap();
    let commands = deferred.finish_command_list().unwrap();
    let empty = deferred.finish_command_list().unwrap();
    drop((view, texture, deferred));
    let resize = dxgi::ResizeBuffers {
        width: 3,
        height: 3,
        format: None,
        buffer_count: 0,
    };
    assert_eq!(
        ready(chain.resize_buffers(&mut queue, resize)),
        Err(dxgi::Error::INVALID_CALL)
    );
    assert_eq!(chain.generation(), 1);

    let immediate = device.immediate_context();
    assert_eq!(
        sibling
            .immediate_context()
            .execute_command_list(&mut queue, &commands),
        Err(Error::INVALID_ARGUMENT)
    );
    immediate.execute_command_list(&mut queue, &empty).unwrap();
    assert!(queue.clears.is_empty());
    immediate
        .execute_command_list(&mut queue, &commands)
        .unwrap();
    immediate
        .execute_command_list(&mut queue, &commands)
        .unwrap();
    let old_backing = queue.clears[0].0.id();
    assert_eq!(
        queue
            .clears
            .iter()
            .map(|(image, color)| (image.id(), *color))
            .collect::<Vec<_>>(),
        [
            (old_backing, red),
            (old_backing, blue),
            (old_backing, red),
            (old_backing, blue)
        ]
    );
    drop(commands);
    ready(chain.resize_buffers(&mut queue, resize)).unwrap();
    assert_eq!(chain.generation(), 2);
    assert_eq!(queue.clears[0].0.width(), 2);
    assert_eq!(queue.submissions, 0);
}

#[test]
fn legacy_textures_exported_after_replacement_belong_to_the_new_backend() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let original = TestRenderer::default();
    let replacement = TestRenderer::default();
    let legacy = d3d9::Factory::for_renderer(d3d9::SdkProfile::D3d9, Default::default(), &original);
    let params = d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888);
    let mut legacy_device = legacy.create_device(1, 1, params).unwrap();
    original.loss.report();
    legacy_device
        .reset_on_replacement(&replacement, 1, params)
        .unwrap();

    let adapters = Factory::new(vec![
        AdapterDesc::new(1).with_legacy_id(legacy.adapter_guid(0).unwrap()),
    ])
    .unwrap();
    let compatible = Device::new(adapters.enum_adapter(0).unwrap(), &replacement);
    let foreign_backend = TestRenderer::default();
    let foreign = Device::new(adapters.enum_adapter(0).unwrap(), &foreign_backend);
    let mut shared = d3d9::SharedResources::new();
    let (_texture, token) = shared
        .export_texture(
            &mut legacy_device,
            d3d9::SharedTextureDesc {
                width: 2,
                height: 2,
                format: PixelFormat::Abgr8888,
                usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
            },
        )
        .unwrap();

    assert!(compatible.open_shared_resource(&shared, token).is_ok());
    assert!(matches!(
        foreign.open_shared_resource(&shared, token),
        Err(Error::INVALID_CALL)
    ));
}

#[test]
fn legacy_reopen_checks_the_renderer_even_for_matching_adapter_guids() {
    use ringdx::{direct3d::programmed as d3d9, graphics::PixelFormat};

    let queue = TestRenderer::default();
    let unrelated = TestRenderer::default();
    let profile = d3d9::SdkProfile::D3d9Ex;
    let producer_factory = d3d9::Factory::for_renderer(profile, Default::default(), &queue);
    let consumer_factory = d3d9::Factory::for_renderer(profile, Default::default(), &unrelated);
    assert_eq!(
        producer_factory.adapter_guid(0).unwrap(),
        consumer_factory.adapter_guid(0).unwrap()
    );
    let params = d3d9::PresentationParameters::windowed(2, 2, PixelFormat::Xrgb8888);
    let mut producer = producer_factory.create_device(1, 1, params).unwrap();
    let mut compatible = producer_factory.create_device(2, 2, params).unwrap();
    let mut foreign = consumer_factory.create_device(3, 3, params).unwrap();
    let mut shared = d3d9::SharedResources::new();
    let desc = d3d9::SharedTextureDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Abgr8888,
        usage: d3d9::Usage(d3d9::Usage::RENDER_TARGET),
    };
    let (texture, token) = shared.export_texture(&mut producer, desc).unwrap();
    let alias = shared.open_texture(&mut compatible, token, desc).unwrap();
    assert_eq!(
        alias.surface(0, 0).unwrap().image().id(),
        texture.surface(0, 0).unwrap().image().id()
    );
    assert!(matches!(
        shared.open_texture(&mut foreign, token, desc),
        Err(d3d9::Error::INVALID_CALL)
    ));
}

#[test]
fn owned_texture_mip_levels_use_native_row_pitch_and_update_order() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{PixelFormat, Rect},
    };

    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let desc = Texture2DDesc {
        width: 3,
        height: 2,
        mip_levels: 0,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
        usage: TextureUsage::Default,
    };
    let levels = [
        TextureData {
            bytes: &[0; 28],
            row_pitch: 16,
        },
        TextureData {
            bytes: &[19, 23, 29, 31],
            row_pitch: 8,
        },
    ];
    let texture = device.create_texture_2d(desc, Some(&levels)).unwrap();
    assert_eq!(texture.desc().mip_levels, 2);
    assert_eq!(texture.desc().bind, desc.bind);
    assert_eq!(texture.dimensions(), (3, 2));
    assert!(texture.same_object(&texture.clone()));
    assert!(sibling.create_render_target_view(&texture).is_err());
    let mip_one = device
        .create_render_target_view_at_mip(&texture, 1)
        .unwrap();
    let context = device.immediate_context();
    context
        .clear_render_target_view(&mut queue, &mip_one, [0.0; 4])
        .unwrap();
    let image = queue.clears[0].0.clone();
    assert_eq!((image.width(), image.height()), (1, 1));
    assert_eq!(image.try_read(|v| v.to_vec()).unwrap(), [19, 23, 29, 31]);
    assert!(
        matches!(mip_one.resource(), TextureResource::Texture2D(resource) if resource.same_object(&texture))
    );
    assert!(
        device
            .create_render_target_view_at_mip(&texture, 2)
            .is_err()
    );
    let contents = TextureData {
        bytes: &[3, 5, 7, 11],
        row_pitch: 4,
    };
    context
        .update_texture_2d(&mut queue, &texture, 1, None, contents)
        .unwrap();
    assert_eq!(queue.submissions, 1);
    assert_eq!(image.try_read(|v| v.to_vec()).unwrap(), [3, 5, 7, 11]);
    assert_eq!(
        context.update_texture_2d(
            &mut queue,
            &texture,
            1,
            Some(Rect {
                left: 1,
                top: 0,
                right: 1,
                bottom: 1
            }),
            TextureData {
                bytes: &[],
                row_pitch: 0
            },
        ),
        Ok(())
    );
    assert_eq!(queue.submissions, 1);

    let base = device.create_render_target_view(&texture).unwrap();
    context
        .clear_render_target_view(&mut queue, &base, [0.0; 4])
        .unwrap();
    context
        .update_texture_2d(
            &mut queue,
            &texture,
            0,
            Some(Rect {
                left: 1,
                top: 0,
                right: 2,
                bottom: 2,
            }),
            TextureData {
                bytes: &[1, 2, 3, 4, 99, 99, 99, 99, 5, 6, 7, 8],
                row_pitch: 8,
            },
        )
        .unwrap();
    assert_eq!(
        queue.clears[1].0.try_read(|v| v.to_vec()).unwrap(),
        [
            0, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 5, 6, 7, 8, 0, 0, 0, 0
        ]
    );
    assert_eq!(queue.submissions, 2);

    let immutable = Texture2DDesc {
        usage: TextureUsage::Immutable,
        bind: TextureBind::SHADER_RESOURCE,
        ..desc
    };
    assert!(device.create_texture_2d(immutable, None).is_err());
    assert!(
        device
            .create_texture_2d(immutable, Some(&levels[..1]))
            .is_err()
    );
    let immutable = device.create_texture_2d(immutable, Some(&levels)).unwrap();
    assert!(device.create_render_target_view(&immutable).is_err());
    assert_eq!(
        context.update_texture_2d(&mut queue, &immutable, 1, None, contents),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn shader_resource_binding_resolves_output_hazards_per_mip() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::PixelFormat,
        shaders::ShaderStage,
    };

    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let texture = device
        .create_texture_2d(
            Texture2DDesc {
                width: 8,
                height: 4,
                mip_levels: 0,
                format: PixelFormat::Argb8888,
                bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let first = device.create_shader_resource_view(&texture, 0, 1).unwrap();
    let last = device
        .create_shader_resource_view(&texture, 1, u32::MAX)
        .unwrap();
    assert_eq!(last.most_detailed_mip(), 1);
    assert_eq!(last.mip_levels(), 3);
    assert!(matches!(
        last.resource(),
        ringdx::direct3d11::TextureResource::Texture2D(resource) if resource.same_object(&texture)
    ));
    assert!(sibling.create_shader_resource_view(&texture, 0, 1).is_err());
    assert!(device.create_shader_resource_view(&texture, 1, 0).is_err());
    assert!(device.create_shader_resource_view(&texture, 1, 4).is_err());
    let target = device.create_render_target_view(&texture).unwrap();
    let context = device.immediate_context();
    context
        .set_shader_resource(ShaderStage::Pixel, 2, Some(&first))
        .unwrap();
    context
        .set_shader_resource(ShaderStage::Pixel, 3, Some(&last))
        .unwrap();
    assert!(
        context
            .shader_resource(ShaderStage::Pixel, 2)
            .unwrap()
            .same_object(&first)
    );

    context.set_render_target(Some(&target)).unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 2).is_none());
    assert!(
        context
            .shader_resource(ShaderStage::Pixel, 3)
            .unwrap()
            .same_object(&last)
    );
    context
        .set_shader_resource(ShaderStage::Pixel, 2, Some(&first))
        .unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 2).is_none());
    context.set_render_target(None).unwrap();
    context
        .set_shader_resource(ShaderStage::Pixel, 2, Some(&first))
        .unwrap();
    assert!(
        context
            .shader_resource(ShaderStage::Pixel, 2)
            .unwrap()
            .same_object(&first)
    );
    assert!(
        context
            .set_shader_resource(ShaderStage::Pixel, 128, None)
            .is_err()
    );
    assert!(
        sibling
            .immediate_context()
            .set_shader_resource(ShaderStage::Pixel, 2, Some(&first))
            .is_err()
    );
    context.clear_state().unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 2).is_none());
    assert!(context.shader_resource(ShaderStage::Pixel, 3).is_none());
}

#[test]
fn sampler_objects_are_interned_and_context_slots_share_their_lease() {
    use ringdx::{direct3d11::SamplerDesc, graphics::AddressMode, shaders::ShaderStage};
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let context = device.immediate_context();
    let desc = SamplerDesc {
        min: modern::Filter::Linear,
        mag: modern::Filter::Linear,
        mip: modern::Filter::Point,
        u: AddressMode::Clamp,
        v: AddressMode::Wrap,
        w: AddressMode::Mirror,
        lod_min: -0.0,
        lod_max: f32::MAX,
    };
    let sampler = device.create_sampler_state(desc).unwrap();
    let duplicate = device
        .create_sampler_state(SamplerDesc {
            lod_min: 0.0,
            ..desc
        })
        .unwrap();
    assert!(sampler.same_object(&duplicate));
    assert!(sampler.device().same_object(&device));
    assert_eq!(sampler.desc(), desc);
    assert!(
        !sibling
            .create_sampler_state(desc)
            .unwrap()
            .same_object(&sampler)
    );
    assert_eq!(
        device
            .create_sampler_state(SamplerDesc {
                lod_min: f32::NAN,
                ..desc
            })
            .err(),
        Some(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        device
            .create_sampler_state(SamplerDesc {
                lod_max: -1.0,
                ..desc
            })
            .err(),
        Some(Error::INVALID_ARGUMENT)
    );
    assert!(
        context
            .set_sampler(ShaderStage::Pixel, 16, Some(&sampler))
            .is_err()
    );
    assert!(
        sibling
            .immediate_context()
            .set_sampler(ShaderStage::Vertex, 0, Some(&sampler))
            .is_err()
    );
    context
        .set_sampler(ShaderStage::Pixel, 3, Some(&sampler))
        .unwrap();
    assert!(context.sampler(ShaderStage::Vertex, 3).is_none());
    drop(sampler);
    let bound = device
        .immediate_context()
        .sampler(ShaderStage::Pixel, 3)
        .unwrap();
    assert!(bound.same_object(&duplicate));
    context.clear_state().unwrap();
    assert!(context.sampler(ShaderStage::Pixel, 3).is_none());
}

#[test]
fn typed_depth_views_validate_bind_flags_and_output_extents() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::PixelFormat,
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let depth_desc = Texture2DDesc {
        width: 16,
        height: 8,
        mip_levels: 1,
        format: PixelFormat::Z24S8,
        bind: TextureBind::DEPTH_STENCIL,
        usage: TextureUsage::Default,
    };
    let depth = device.create_texture_2d(depth_desc, None).unwrap();
    let view = device.create_depth_stencil_view(&depth, 0).unwrap();
    assert!(view.resource().same_object(&depth));
    assert!(view.device().same_object(&device));
    assert!(view.same_object(&view.clone()));
    assert!(!view.same_object(&device.create_depth_stencil_view(&depth, 0).unwrap()));
    assert!(sibling.create_depth_stencil_view(&depth, 0).is_err());
    assert!(device.create_depth_stencil_view(&depth, 1).is_err());
    assert!(device.create_render_target_view(&depth).is_err());
    assert!(device.create_shader_resource_view(&depth, 0, 1).is_err());
    assert!(
        device
            .create_texture_2d(
                Texture2DDesc {
                    bind: TextureBind::SHADER_RESOURCE | TextureBind::DEPTH_STENCIL,
                    ..depth_desc
                },
                None
            )
            .is_err()
    );

    let context = device.immediate_context();
    let color_desc = Texture2DDesc {
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        ..depth_desc
    };
    let color = device.create_texture_2d(color_desc, None).unwrap();
    let target = device.create_render_target_view(&color).unwrap();
    context
        .set_render_targets(Some(&target), Some(&view))
        .unwrap();
    let (current_color, current_depth) = context.render_targets();
    assert!(current_color.unwrap().same_object(&target));
    assert!(current_depth.unwrap().same_object(&view));
    let wrong = device
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                ..color_desc
            },
            None,
        )
        .unwrap();
    let wrong_target = device.create_render_target_view(&wrong).unwrap();
    assert_eq!(
        context.set_render_targets(Some(&wrong_target), Some(&view)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(context.render_target().unwrap().same_object(&target));
    context.set_render_target(Some(&target)).unwrap();
    assert!(context.render_targets().1.is_none());
}

#[test]
fn texture_generation_and_copy_follow_the_selected_subresources() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::{PixelFormat, Rect},
    };

    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(adapter, &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 8,
        height: 4,
        mip_levels: 0,
        format: PixelFormat::Argb8888,
        bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let source = device.create_texture_2d(desc, None).unwrap();
    let dest = device.create_texture_2d(desc, None).unwrap();
    let view = device
        .create_shader_resource_view(&source, 1, u32::MAX)
        .unwrap();
    context.generate_mips(&mut queue, &view).unwrap();
    assert_eq!(queue.texture_scales, [((4, 2), (2, 1)), ((2, 1), (1, 1))]);

    context.copy_texture_2d(&mut queue, &dest, &source).unwrap();
    assert_eq!(
        queue
            .texture_copies
            .iter()
            .map(|(_, _, rect, _, _)| (rect.right, rect.bottom))
            .collect::<Vec<_>>(),
        [(8, 4), (4, 2), (2, 1), (1, 1)]
    );
    assert_eq!(
        context.copy_texture_2d(&mut queue, &dest, &dest),
        Err(Error::INVALID_ARGUMENT)
    );
    let region = Rect {
        left: 1,
        top: 1,
        right: 2,
        bottom: 2,
    };
    context
        .copy_texture_region(&mut queue, (&dest, 1, [2, 0]), (&source, 1, Some(region)))
        .unwrap();
    assert_eq!(
        queue
            .texture_copies
            .last()
            .map(|(_, _, region, x, y)| (*region, *x, *y)),
        Some((region, 2, 0))
    );
    assert_eq!(
        context.copy_texture_region(&mut queue, (&dest, 1, [4, 0]), (&source, 1, Some(region))),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(queue.texture_copies.len(), 5);
}

#[test]
fn output_state_objects_retain_identity_and_dynamic_values() {
    use ringdx::{
        direct3d11::{BlendDesc, DepthStencilDesc, RasterizerDesc},
        graphics::{Compare, Cull, SignedRect, StencilOp, StencilState},
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let queue = TestRenderer::default();
    let device = Device::new(adapter.clone(), &queue);
    let sibling = Device::new(adapter, &queue);
    let context = device.immediate_context();
    let front = StencilState {
        test: Compare::Equal,
        fail: StencilOp::Keep,
        depth_fail: StencilOp::Zero,
        pass: StencilOp::Replace,
        read_mask: 0x19,
        write_mask: 0x36,
    };
    let desc = DepthStencilDesc {
        stencil: Some([front, front]),
        ..Default::default()
    };
    let depth = device.create_depth_stencil_state(desc).unwrap();
    assert!(depth.same_object(&device.create_depth_stencil_state(desc).unwrap()));
    assert_eq!(depth.desc(), desc);
    assert_eq!(
        device
            .create_depth_stencil_state(DepthStencilDesc {
                stencil: Some([
                    front,
                    StencilState {
                        write_mask: 0xff,
                        ..front
                    }
                ]),
                ..desc
            })
            .err(),
        Some(Error::INVALID_ARGUMENT)
    );
    assert!(
        sibling
            .immediate_context()
            .set_depth_stencil_state(Some(&depth), 0)
            .is_err()
    );
    context
        .set_depth_stencil_state(Some(&depth), 0x109)
        .unwrap();
    let (current_depth, stencil_ref) = context.depth_stencil_state();
    assert!(current_depth.unwrap().same_object(&depth));
    assert_eq!(stencil_ref, 9);
    assert!(
        device
            .create_blend_state(BlendDesc {
                write_mask: 0x10,
                ..Default::default()
            })
            .is_err()
    );
    let blend = device
        .create_blend_state(BlendDesc {
            write_mask: 0x05,
            ..Default::default()
        })
        .unwrap();
    context
        .set_blend_state(Some(&blend), Some([0.5; 4]), 1)
        .unwrap();
    let (current_blend, factor, mask) = context.blend_state();
    assert!(current_blend.unwrap().same_object(&blend));
    assert_eq!(factor, [0.5; 4]);
    assert_eq!(mask, 1);
    let rasterizer = device
        .create_rasterizer_state(RasterizerDesc {
            cull: Cull::None,
            front_counter_clockwise: true,
            depth_bias: 1,
            slope_scaled_depth_bias: 0.63,
            scissor_enable: true,
        })
        .unwrap();
    context.set_rasterizer_state(Some(&rasterizer)).unwrap();
    assert!(context.rasterizer_state().unwrap().same_object(&rasterizer));
    assert_eq!(context.cull_mode(), Cull::None);
    let scissor = SignedRect::new(-1, 1, 8, 12);
    context.set_scissor_rect(Some(scissor)).unwrap();
    assert_eq!(context.scissor_rect(), Some(scissor));
    context.clear_state().unwrap();
    assert_eq!(context.cull_mode(), Cull::CounterClockwise);
    assert!(context.rasterizer_state().is_none());
    assert!(context.scissor_rect().is_none());
    let (depth, stencil_ref) = context.depth_stencil_state();
    assert!(depth.is_none());
    assert_eq!(stencil_ref, 0);
    let (blend, factor, mask) = context.blend_state();
    assert!(blend.is_none());
    assert_eq!(factor, [1.0; 4]);
    assert_eq!(mask, u32::MAX);
}

#[test]
fn raster_region_setters_validate_the_entire_array_before_replacing_it() {
    use ringdx::graphics::{
        SignedRect,
        modern::{RASTER_REGION_SLOTS, Viewport},
    };

    let renderer = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let context = device.immediate_context();
    let viewport = Viewport {
        x: 0.,
        y: -2.,
        width: 8.,
        height: 6.,
        near: 0.,
        far: 1.,
    };
    let scissor = SignedRect::new(-1, 1, 8, 12);
    let mut viewports = [viewport; RASTER_REGION_SLOTS];
    let mut scissors = [scissor; RASTER_REGION_SLOTS];
    context.set_viewports(&viewports).unwrap();
    context.set_scissor_rects(&scissors).unwrap();
    let previous_viewports = context.viewports();
    let previous_scissors = context.scissor_rects();
    viewports[15].near = f32::NAN;
    scissors[15].right = -2;
    assert_eq!(
        context.set_viewports(&viewports),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_scissor_rects(&scissors),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_viewports(&[viewport; 17]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_scissor_rects(&[scissor; 17]),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(Rc::ptr_eq(&context.viewports(), &previous_viewports));
    assert!(Rc::ptr_eq(&context.scissor_rects(), &previous_scissors));

    context.set_viewport(Some(viewport)).unwrap();
    context
        .set_viewport(Some(Viewport {
            x: -0.0,
            ..viewport
        }))
        .unwrap();
    context.set_scissor_rect(Some(scissor)).unwrap();
    assert_eq!(context.viewport().unwrap().x.to_bits(), (-0.0f32).to_bits());
    assert_eq!(context.viewports().len(), 1);
    assert_eq!(context.scissor_rect(), Some(scissor));
    assert_eq!(&*context.scissor_rects(), &[scissor]);
    context.set_viewport(None).unwrap();
    context.set_scissor_rect(None).unwrap();
    assert!(context.viewports().is_empty());
    assert!(context.scissor_rects().is_empty());
}

#[test]
fn cube_texture_faces_and_mips_are_distinct_subresources() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{PixelFormat, modern::TextureDimension},
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 2,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let data: [[u8; 16]; 12] = std::array::from_fn(|i| [i as u8; 16]);
    let initial: [TextureData<'_>; 12] = std::array::from_fn(|i| TextureData {
        bytes: &data[i],
        row_pitch: if i % 2 == 0 { 8 } else { 4 },
    });
    let cube = device.create_texture_cube(desc, Some(&initial)).unwrap();
    assert_eq!(cube.array_size(), 6);
    assert!(
        device
            .create_texture_cube(desc, Some(&initial[..11]))
            .is_err()
    );
    assert!(
        device
            .create_texture_cube(Texture2DDesc { height: 1, ..desc }, None)
            .is_err()
    );
    let view = device
        .create_shader_resource_view(&cube, 1, u32::MAX)
        .unwrap();
    assert_eq!(view.dimension(), TextureDimension::Cube);

    let face = |mip, layer| {
        device
            .create_render_target_view_at_layer(&cube, mip, layer)
            .unwrap()
    };
    let source_view = face(0, 5);
    let dest_view = face(1, 5);
    for view in [&source_view, &dest_view] {
        context
            .clear_render_target_view(&mut queue, view, [0.0; 4])
            .unwrap();
    }
    assert_eq!(queue.clears[0].0.try_read(|v| v[0]).unwrap(), 10);
    assert_eq!(queue.clears[1].0.try_read(|v| v[0]).unwrap(), 11);
    assert!(
        device
            .create_render_target_view_at_layer(&cube, 1, 6)
            .is_err()
    );
    context
        .update_texture_2d_at_layer(
            &mut queue,
            &cube,
            1,
            5,
            None,
            TextureData {
                bytes: &[37; 4],
                row_pitch: 4,
            },
        )
        .unwrap();
    assert_eq!(queue.clears[1].0.try_read(|v| v[0]).unwrap(), 37);
    // Scene rendering with a regular depth texture can be copied to a specific cube face.
    let source = device.create_texture_2d(desc, None).unwrap();
    context
        .copy_texture_region_at_layer(&mut queue, (&cube, 1, 5, [0, 0]), (&source, 1, 0, None))
        .unwrap();
    assert_eq!(queue.texture_copies[0].1, queue.clears[1].0.id());
    assert!(
        context
            .copy_texture_region_at_layer(&mut queue, (&cube, 1, 6, [0, 0]), (&source, 1, 0, None))
            .is_err()
    );
    let full = device
        .create_shader_resource_view(&cube, 0, u32::MAX)
        .unwrap();
    context.generate_mips(&mut queue, &full).unwrap();
    assert_eq!(queue.texture_scales, [((2, 2), (1, 1)); 6]);
}

#[test]
fn array_view_selects_layers_without_hiding_unrelated_render_targets() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{PixelFormat, modern::TextureDimension},
        shaders::ShaderStage,
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 2,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let data: [[u8; 16]; 6] = std::array::from_fn(|i| [i as u8; 16]);
    let initial: [TextureData<'_>; 6] = std::array::from_fn(|i| TextureData {
        bytes: &data[i],
        row_pitch: if i.is_multiple_of(2) { 8 } else { 4 },
    });
    let array = device
        .create_texture_2d_array(desc, 3, Some(&initial))
        .unwrap();
    let view = device
        .create_shader_resource_view_at_layers(&array, TextureDimension::D2Array, 0, 2, 1, 1)
        .unwrap();
    assert_eq!(view.dimension(), TextureDimension::D2Array);
    assert_eq!((view.first_array_layer(), view.array_size()), (1, 1));
    assert!(
        device
            .create_shader_resource_view_at_layers(&array, TextureDimension::D2, 0, 2, 1, 1)
            .is_err()
    );
    assert!(
        device
            .create_shader_resource_view_at_layers(&array, TextureDimension::D2Array, 0, 2, 2, 2)
            .is_err()
    );

    context.generate_mips(&mut queue, &view).unwrap();
    assert_eq!(queue.texture_scales, [((2, 2), (1, 1))]);
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&view))
        .unwrap();
    let unrelated = device
        .create_render_target_view_at_layer(&array, 0, 0)
        .unwrap();
    context.set_render_target(Some(&unrelated)).unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 4).is_some());
    let overlapping = device
        .create_render_target_view_at_layers(&array, 1, 0..2)
        .unwrap();
    context.set_render_target(Some(&overlapping)).unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 4).is_none());
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&view))
        .unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 4).is_none());
    assert_eq!(overlapping.array_layers(), 0..2);
    context
        .clear_render_target_view(&mut queue, &overlapping, [0.; 4])
        .unwrap();
    let mut deferred = device.create_deferred_context().unwrap();
    deferred
        .clear_render_target_view(&overlapping, [1.; 4])
        .unwrap();
    let commands = deferred.finish_command_list().unwrap();
    context.execute_command_list(&mut queue, &commands).unwrap();
    assert_eq!(
        queue
            .clears
            .iter()
            .map(|(image, color)| (image.try_read(|v| v[0]).unwrap(), *color))
            .collect::<Vec<_>>(),
        [(1, [0.; 4]), (3, [0.; 4]), (1, [1.; 4]), (3, [1.; 4])]
    );

    let cube_array = device.create_cube_texture_array(desc, 2, None).unwrap();
    assert_eq!(cube_array.array_size(), 12);
    assert!(
        device
            .create_shader_resource_view_at_layers(&cube_array, TextureDimension::Cube, 0, 1, 6, 6)
            .is_ok()
    );
    assert!(
        device
            .create_shader_resource_view_at_layers(&cube_array, TextureDimension::Cube, 0, 1, 5, 6)
            .is_err()
    );
}

#[test]
fn render_target_bindings_compare_view_dimensions_and_selected_layers() {
    use ringdx::{
        direct3d11::{Texture1DDesc, Texture2DDesc, TextureBind, TextureUsage},
        graphics::PixelFormat,
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 2,
        height: 1,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let a_texture = device.create_texture_2d_array(desc, 4, None).unwrap();
    let b_texture = device.create_texture_2d_array(desc, 5, None).unwrap();
    let a = device
        .create_render_target_view_at_layer(&a_texture, 0, 1)
        .unwrap();
    let b = device
        .create_render_target_view_at_layer(&b_texture, 0, 2)
        .unwrap();
    context
        .set_render_target_slots(&[Some(&a), Some(&b)], None)
        .unwrap();

    let layers = device
        .create_render_target_view_at_layers(&a_texture, 0, 0..2)
        .unwrap();
    let shifted = device
        .create_render_target_view_at_layers(&b_texture, 0, 2..4)
        .unwrap();
    let shared = device
        .create_render_target_view_at_layers(&a_texture, 0, 1..3)
        .unwrap();
    let disjoint = device
        .create_render_target_view_at_layers(&a_texture, 0, 2..4)
        .unwrap();
    let depth_texture = device
        .create_texture_2d_array(
            Texture2DDesc {
                format: PixelFormat::Z24S8,
                bind: TextureBind::DEPTH_STENCIL,
                ..desc
            },
            5,
            None,
        )
        .unwrap();
    let depth = device
        .create_depth_stencil_view_at_layers(&depth_texture, 0, 1..3, Default::default())
        .unwrap();
    let depth_single = device
        .create_depth_stencil_view_at_layer(&depth_texture, 0, 1, Default::default())
        .unwrap();
    let depth_next = device
        .create_depth_stencil_view_at_layer(&depth_texture, 0, 2, Default::default())
        .unwrap();
    context
        .set_render_target_slots(&[Some(&layers), Some(&disjoint)], Some(&depth))
        .unwrap();
    context
        .set_render_target_slots(&[Some(&layers), Some(&shifted)], Some(&depth))
        .unwrap();
    assert_eq!(
        context.set_render_target_slots(&[Some(&layers), Some(&shared)], Some(&depth)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_render_targets(Some(&layers), Some(&depth_single)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_render_target_slots(&[Some(&layers), Some(&b)], Some(&depth)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(context.render_target().unwrap().same_object(&layers));
    assert!(context.render_targets().1.unwrap().same_object(&depth));
    assert_eq!(depth.array_layers(), 1..3);
    for layer in [&depth_single, &depth_next] {
        context
            .clear_depth_stencil_view(&mut queue, layer, Some(0.25), Some(4))
            .unwrap();
    }
    let expected = queue.depth_clears.clone();
    context
        .clear_depth_stencil_view(&mut queue, &depth, Some(0.25), Some(4))
        .unwrap();
    let mut deferred = device.create_deferred_context().unwrap();
    deferred
        .clear_depth_stencil_view(&depth, Some(0.25), Some(4))
        .unwrap();
    let commands = deferred.finish_command_list().unwrap();
    context.execute_command_list(&mut queue, &commands).unwrap();
    assert_eq!(queue.depth_clears, expected.repeat(3));
    context
        .set_render_target_slots(&[Some(&a), Some(&b)], None)
        .unwrap();

    let line = device
        .create_texture_1d(
            Texture1DDesc {
                width: desc.width,
                mip_levels: desc.mip_levels,
                array_size: 1,
                format: desc.format,
                bind: desc.bind,
                usage: desc.usage,
            },
            None,
        )
        .unwrap();
    let plane = device.create_texture_2d(desc, None).unwrap();
    let line = device.create_render_target_view(&line).unwrap();
    let plane = device.create_render_target_view(&plane).unwrap();
    assert_eq!(
        context.set_render_target_slots(&[Some(&line), Some(&plane)], None),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(context.render_target().unwrap().same_object(&a));
}

#[test]
fn render_layers_in_a_draw_are_relative_to_each_view_and_fall_back_at_bounds() {
    use ringdx::{
        direct3d11::{InputElement, Texture2DDesc, TextureBind, TextureUsage},
        graphics::{
            PixelFormat,
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
    };

    #[derive(Default)]
    struct LayerProbe(Vec<Vec<(u64, u64)>>);
    impl Renderer for LayerProbe {
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn draw_modern(&mut self, draw: &modern::Draw<'_>) -> Result<(), RenderError> {
            let ids = |index| {
                let selected = draw.render_layers.select(index);
                (
                    selected.targets[0].unwrap().id(),
                    selected.depth.unwrap().id(),
                )
            };
            assert_eq!(
                ids(0),
                (draw.targets[0].unwrap().id(), draw.depth.unwrap().id())
            );
            assert_eq!(ids(u32::MAX), ids(0));
            self.0
                .push((0..draw.render_layers.layer_count()).map(ids).collect());
            Ok(())
        }
    }

    let mut renderer = LayerProbe::default();
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let context = device.immediate_context();
    let color_desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 2,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let color = device.create_texture_2d_array(color_desc, 4, None).unwrap();
    let depth = device
        .create_texture_2d_array(
            Texture2DDesc {
                width: 1,
                height: 1,
                mip_levels: 1,
                format: PixelFormat::Z16,
                bind: TextureBind::DEPTH_STENCIL,
                ..color_desc
            },
            5,
            None,
        )
        .unwrap();
    let vertex = device
        .create_vertex_shader(&dxbc_fixtures::position_only_vertex_shader())
        .unwrap();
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
        .unwrap();
    context.set_vertex_shader(Some(&vertex)).unwrap();
    context.set_input_layout(Some(&input)).unwrap();
    context.set_topology(Some(Assembly::Triangles)).unwrap();
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
            near: 0.,
            far: 1.,
        }))
        .unwrap();

    for (color_layers, depth_layers) in [(1..3, 2..4), (1..2, 2..3), (2..3, 3..4)] {
        let color = device
            .create_render_target_view_at_layers(&color, 1, color_layers)
            .unwrap();
        let depth = device
            .create_depth_stencil_view_at_layers(&depth, 0, depth_layers, Default::default())
            .unwrap();
        context
            .set_render_targets(Some(&color), Some(&depth))
            .unwrap();
        context.draw(&mut renderer, 3, 0).unwrap();
    }
    assert_eq!(renderer.0[0].len(), 2);
    assert_eq!(renderer.0[0], [renderer.0[1][0], renderer.0[2][0]]);
    assert_ne!(renderer.0[0][0], renderer.0[0][1]);
}

#[test]
fn texture_1d_uses_byte_extents_and_rejects_cross_type_copies() {
    use ringdx::{
        direct3d11::{Texture1DDesc, TextureBind, TextureData, TextureResource, TextureUsage},
        graphics::{PixelFormat, Rect, modern::TextureDimension},
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let bytes = TextureData {
        bytes: &[19; 8],
        row_pitch: 0,
    };
    let line = device
        .create_texture_1d(
            Texture1DDesc {
                width: 2,
                mip_levels: 1,
                array_size: 2,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            Some(&[bytes; 2]),
        )
        .unwrap();
    let view = device.create_shader_resource_view(&line, 0, 1).unwrap();
    assert_eq!(view.dimension(), TextureDimension::D1Array);
    assert!(
        matches!(view.resource(), TextureResource::Texture1D(resource) if resource.same_object(&line))
    );

    context
        .update_texture_2d_at_layer(
            &mut queue,
            &line,
            0,
            1,
            Some(Rect {
                left: 1,
                top: 0,
                right: 2,
                bottom: 1,
            }),
            TextureData {
                bytes: &[37; 4],
                row_pitch: 0,
            },
        )
        .unwrap();
    let target = device
        .create_render_target_view_at_layer(&line, 0, 1)
        .unwrap();
    context
        .clear_render_target_view(&mut queue, &target, [0.; 4])
        .unwrap();
    assert_eq!(
        queue.clears[0].0.try_read(|v| [v[0], v[4]]).unwrap(),
        [19, 37]
    );

    let plane = device.create_texture_2d(line.desc(), None).unwrap();
    assert_eq!(
        context.copy_texture_region_at_layer(
            &mut queue,
            (&plane, 0, 0, [0, 0]),
            (&line, 0, 1, None)
        ),
        Err(Error::INVALID_ARGUMENT),
    );
    assert!(queue.texture_copies.is_empty());
}

#[test]
fn volume_view_retains_the_typed_resource_and_accepts_box_updates() {
    use ringdx::{
        direct3d11::{
            Texture3DDesc, TextureBind, TextureBox, TextureResource, TextureUsage, VolumeData,
        },
        graphics::{PixelFormat, Rect, modern::TextureDimension},
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let volume = device
        .create_texture_3d(
            Texture3DDesc {
                width: 1,
                height: 2,
                depth: 4,
                mip_levels: 0,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::SHADER_RESOURCE,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    assert_eq!(volume.desc().mip_levels, 3);
    let view = device
        .create_volume_shader_resource_view(&volume, 1, u32::MAX)
        .unwrap();
    assert_eq!(view.dimension(), TextureDimension::D3);
    assert_eq!((view.most_detailed_mip(), view.mip_levels()), (1, 2));
    let TextureResource::Texture3D(resource) = view.resource() else {
        panic!("volume view must preserve the 3D texture identity");
    };
    assert!(resource.same_object(&volume));
    let region = TextureBox {
        rect: Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 2,
        },
        front: 1,
        back: 3,
    };
    let data = VolumeData {
        bytes: &[1; 20],
        row_pitch: 4,
        slice_pitch: 12,
    };
    context
        .update_texture_3d(&mut queue, &volume, 0, Some(region), data)
        .unwrap();
    assert_eq!(queue.submissions, 1);
    assert_eq!(
        context.update_texture_3d(&mut queue, &volume, 1, Some(region), data),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(queue.submissions, 1);
}

#[test]
fn staging_and_dynamic_texture_maps_enforce_permissions_and_exact_subresource_pitch() {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::PixelFormat,
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 3,
        height: 2,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind(0),
        usage: TextureUsage::Staging(CpuAccess::ReadWrite),
    };
    let staged = device.create_texture_2d(desc, None).unwrap();
    let mut mapped =
        ready(context.map_texture_2d(&mut queue, &staged, 0, 0, MapMode::ReadWrite)).unwrap();
    assert_eq!(mapped.row_pitch(), 12);
    assert_eq!(mapped.bytes(), Some(&[0; 24][..]));
    mapped.bytes_mut().unwrap()[15] = 31;
    assert_eq!(
        ready(context.map_texture_2d(&mut queue, &staged, 0, 0, MapMode::Read)).err(),
        Some(Error::INVALID_CALL)
    );
    let mirror = device.create_texture_2d(desc, None).unwrap();
    assert_eq!(
        context.copy_texture_2d(&mut queue, &mirror, &staged),
        Err(Error::INVALID_CALL)
    );
    mapped.unmap().unwrap();
    let mut read = ready(context.map_texture_2d(&mut queue, &staged, 0, 0, MapMode::Read)).unwrap();
    assert_eq!(read.bytes().unwrap()[15], 31);
    assert!(read.bytes_mut().is_none());
    read.unmap().unwrap();
    assert_eq!(queue.submissions, 0);

    let desc = Texture2DDesc {
        bind: TextureBind::SHADER_RESOURCE,
        usage: TextureUsage::Dynamic,
        ..desc
    };
    let dynamic = device
        .create_texture_2d(
            desc,
            Some(&[TextureData {
                bytes: &[5; 24],
                row_pitch: 12,
            }]),
        )
        .unwrap();
    assert!(
        device
            .create_texture_2d(
                Texture2DDesc {
                    mip_levels: 0,
                    ..desc
                },
                None
            )
            .is_err()
    );
    assert!(ready(context.map_texture_2d(&mut queue, &dynamic, 0, 0, MapMode::Read)).is_err());
    assert!(
        ready(context.map_texture_2d(&mut queue, &dynamic, 0, 0, MapMode::WriteNoOverwrite))
            .is_err()
    );
    let mut discard =
        ready(context.map_texture_2d(&mut queue, &dynamic, 0, 0, MapMode::WriteDiscard)).unwrap();
    assert!(discard.bytes().is_none());
    assert_eq!(discard.bytes_mut().unwrap(), &[0; 24]);
    discard.bytes_mut().unwrap().fill(9);
    drop(discard);
    assert_eq!(queue.submissions, 1);

    let discard =
        ready(context.map_texture_2d(&mut queue, &dynamic, 0, 0, MapMode::WriteDiscard)).unwrap();
    discard.unmap().unwrap();
    assert_eq!(queue.submissions, 2);
}

#[test]
fn render_target_slots_keep_holes_and_reject_conflicts_atomically() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::PixelFormat,
        shaders::ShaderStage,
    };
    let factory = Factory::new(vec![AdapterDesc::new(0)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &TestRenderer::default());
    let context = device.immediate_context();
    let make = |size| {
        device
            .create_texture_2d(
                Texture2DDesc {
                    width: size,
                    height: size,
                    mip_levels: 1,
                    format: PixelFormat::Abgr8888,
                    bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                    usage: TextureUsage::Default,
                },
                None,
            )
            .unwrap()
    };
    let first = make(4);
    let second = make(4);
    let wrong_size = make(5);
    let a = device.create_render_target_view(&first).unwrap();
    let b = device.create_render_target_view(&second).unwrap();
    let bad = device.create_render_target_view(&wrong_size).unwrap();
    let alias = device.create_render_target_view(&second).unwrap();
    let sampled = device.create_shader_resource_view(&second, 0, 1).unwrap();

    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&sampled))
        .unwrap();
    context
        .set_render_target_slots(&[Some(&a), None, Some(&b)], None)
        .unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 4).is_none());
    context
        .set_shader_resource(ShaderStage::Pixel, 4, Some(&sampled))
        .unwrap();
    assert!(context.shader_resource(ShaderStage::Pixel, 4).is_none());
    assert_eq!(
        context.set_render_target_slots(&[Some(&a), Some(&b), Some(&alias)], None),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        context.set_render_target_slots(&[Some(&b), Some(&bad)], None),
        Err(Error::INVALID_ARGUMENT)
    );
    let (slots, depth) = context.render_target_slots();
    assert!(slots[0].as_ref().unwrap().same_object(&a));
    assert!(slots[1].is_none());
    assert!(slots[2].as_ref().unwrap().same_object(&b));
    assert!(depth.is_none());
    context.set_render_target_slots(&[], None).unwrap();
    assert!(context.render_target_slots().0.iter().all(Option::is_none));
}

#[test]
fn compressed_texture_copies_preserve_blocks_pitch_and_tail_mips() {
    use ringdx::{
        direct3d11::{CpuAccess, MapMode, Texture2DDesc, TextureBind, TextureData, TextureUsage},
        graphics::{CompressedFormat, PixelFormat, Rect},
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 8,
        height: 8,
        mip_levels: 0,
        format: PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
        bind: TextureBind::SHADER_RESOURCE,
        usage: TextureUsage::Default,
    };
    let first = [1; 40];
    let last = [4; 8];
    let source = device
        .create_texture_2d(
            desc,
            Some(&[
                TextureData {
                    bytes: &first,
                    row_pitch: 24,
                },
                TextureData {
                    bytes: &last,
                    row_pitch: 8,
                },
                TextureData {
                    bytes: &last,
                    row_pitch: 8,
                },
                TextureData {
                    bytes: &last,
                    row_pitch: 8,
                },
            ]),
        )
        .unwrap();
    let dest = device
        .create_texture_2d(
            Texture2DDesc {
                usage: TextureUsage::Staging(CpuAccess::Read),
                bind: TextureBind(0),
                ..desc
            },
            None,
        )
        .unwrap();
    assert!(device.create_shader_resource_view(&source, 2, 2).is_ok());
    assert!(device.create_render_target_view(&source).is_err());
    let update = TextureData {
        bytes: &[7; 8],
        row_pitch: 8,
    };
    assert_eq!(
        context.update_texture_2d(
            &mut queue,
            &source,
            0,
            Some(Rect {
                left: 1,
                top: 0,
                right: 5,
                bottom: 4
            }),
            update
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    context
        .update_texture_2d(
            &mut queue,
            &source,
            0,
            Some(Rect {
                left: 4,
                top: 4,
                right: 8,
                bottom: 8,
            }),
            update,
        )
        .unwrap();
    context.copy_texture_2d(&mut queue, &dest, &source).unwrap();
    let base = ready(context.map_texture_2d(&mut queue, &dest, 0, 0, MapMode::Read)).unwrap();
    assert_eq!(base.row_pitch(), 16);
    assert_eq!(&base.bytes().unwrap()[..24], &[1; 24]);
    assert_eq!(&base.bytes().unwrap()[24..], &[7; 8]);
    base.unmap().unwrap();
    let tail = ready(context.map_texture_2d(&mut queue, &dest, 3, 0, MapMode::Read)).unwrap();
    assert_eq!(tail.row_pitch(), 8);
    assert_eq!(tail.bytes().unwrap(), last);
}

#[test]
fn multisampled_texture_validation_and_resolve_use_distinct_subresources() {
    use ringdx::{
        direct3d11::{Texture2DDesc, TextureBind, TextureUsage},
        graphics::PixelFormat,
    };
    let factory = Factory::new(vec![AdapterDesc::new(1)]).unwrap();
    let mut queue = TestRenderer::default();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &queue);
    let context = device.immediate_context();
    let desc = Texture2DDesc {
        width: 8,
        height: 4,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    assert_eq!(device.check_multisample_quality_levels(28, 4), Ok(1));
    assert_eq!(device.check_multisample_quality_levels(28, 8), Ok(0));
    let source = device.create_multisampled_texture_2d(desc, 4).unwrap();
    let copy = device.create_multisampled_texture_2d(desc, 4).unwrap();
    let dest = device.create_texture_2d(desc, None).unwrap();
    assert_eq!(source.sample_count(), 4);
    assert_eq!(dest.sample_count(), 1);
    assert!(device.create_multisampled_texture_2d(desc, 8).is_err());
    assert!(
        device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    mip_levels: 0,
                    ..desc
                },
                4
            )
            .is_err()
    );
    assert!(
        device
            .create_multisampled_texture_2d(
                Texture2DDesc {
                    bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
                    ..desc
                },
                4
            )
            .is_err()
    );
    context
        .resolve_texture_2d(&mut queue, (&dest, 0, 0), (&source, 0, 0))
        .unwrap();
    assert_eq!(queue.texture_resolves, [(4, 1)]);
    context.copy_texture_2d(&mut queue, &copy, &source).unwrap();
    assert_eq!(queue.texture_copies.len(), 1);
    assert_eq!(
        context.copy_texture_region(
            &mut queue,
            (&copy, 0, [0, 0]),
            (
                &source,
                0,
                Some(ringdx::graphics::Rect {
                    left: 0,
                    top: 0,
                    right: 8,
                    bottom: 4
                })
            )
        ),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(queue.texture_copies.len(), 1);
    assert_eq!(
        context.resolve_texture_2d(&mut queue, (&source, 0, 0), (&dest, 0, 0)),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn compute_output_unbinds_aliased_input_assembler_buffers_in_either_order() {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferLayout, BufferUsage},
        graphics::programmable::IndexWidth,
    };

    let renderer = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(0)]).unwrap();
    let device = Device::new(factory.enum_adapter(0).unwrap(), &renderer);
    let context = device.immediate_context();
    let shared = device
        .create_storage_buffer(
            BufferDesc {
                byte_width: 32,
                bind: BufferBind::VERTEX | BufferBind::INDEX | BufferBind::UNORDERED_ACCESS,
                usage: BufferUsage::Default,
            },
            BufferLayout::Raw,
            None,
        )
        .unwrap();
    let unrelated = device
        .create_buffer(
            BufferDesc {
                byte_width: 32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Default,
            },
            None,
        )
        .unwrap();
    let writable = device
        .create_buffer_unordered_access_view(&shared, 4..8)
        .unwrap();
    context.set_vertex_buffer(0, Some(&shared), 16, 0).unwrap();
    context
        .set_vertex_buffer(1, Some(&unrelated), 16, 0)
        .unwrap();
    context
        .set_index_buffer(Some(&shared), IndexWidth::U32, 0)
        .unwrap();
    context
        .set_compute_unordered_access_view(0, Some(&writable))
        .unwrap();
    assert!(context.vertex_buffer(0).is_none());
    assert!(context.index_buffer().is_none());
    assert!(context.vertex_buffer(1).unwrap().0.same_object(&unrelated));

    context.set_vertex_buffer(0, Some(&shared), 16, 0).unwrap();
    context
        .set_index_buffer(Some(&shared), IndexWidth::U32, 0)
        .unwrap();
    assert!(context.vertex_buffer(0).is_none());
    assert!(context.index_buffer().is_none());

    context.set_compute_unordered_access_view(0, None).unwrap();
    context.set_vertex_buffer(0, Some(&shared), 16, 0).unwrap();
    context
        .set_index_buffer(Some(&shared), IndexWidth::U32, 0)
        .unwrap();
    assert!(context.vertex_buffer(0).unwrap().0.same_object(&shared));
    assert!(context.index_buffer().unwrap().0.same_object(&shared));
}

#[test]
fn child_handles_share_the_device_profile_without_copying_its_format_table() {
    use ringdx::direct3d11::Buffer;

    let pointer = size_of::<usize>();
    assert_eq!(
        size_of::<Device>(),
        3 * pointer,
        "Device holds only shared handles"
    );
    assert_eq!(
        size_of::<Buffer>(),
        4 * pointer,
        "Buffer adds its own storage handle"
    );
}

#[test]
fn tessellation_state_switches_topology_and_keeps_device_ownership() {
    use ringdx::{direct3d11::Adjacency, graphics::programmable::Assembly};

    let renderer = TestRenderer::default();
    let factory = Factory::new(vec![AdapterDesc::new(0)]).unwrap();
    let adapter = factory.enum_adapter(0).unwrap();
    let device = Device::new(adapter.clone(), &renderer);
    let other = Device::new(adapter, &renderer);
    let (hull_bytes, domain_bytes) = dxbc_fixtures::triangle_tessellation_shaders(2.0);
    let hull = device.create_hull_shader(&hull_bytes).unwrap();
    let domain = device.create_domain_shader(&domain_bytes).unwrap();
    let wrong_hull = other.create_hull_shader(&hull_bytes).unwrap();
    let context = device.immediate_context();
    context.set_topology(Some(Assembly::Triangles)).unwrap();
    context.set_patch_topology(Some(3)).unwrap();
    assert_eq!(context.topology(), None);
    assert_eq!(
        context.set_patch_topology(Some(33)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(context.patch_topology(), Some(3));
    context.set_hull_shader(Some(&hull)).unwrap();
    context.set_domain_shader(Some(&domain)).unwrap();
    assert_eq!(
        context.set_hull_shader(Some(&wrong_hull)),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(context.hull_shader().unwrap().same_object(&hull));
    assert!(context.domain_shader().unwrap().same_object(&domain));
    context
        .set_adjacency_topology(Some(Adjacency::LineStrip))
        .unwrap();
    assert_eq!(context.patch_topology(), None);
    assert_eq!(context.adjacency_topology(), Some(Adjacency::LineStrip));
    context.set_topology(Some(Assembly::Lines)).unwrap();
    assert_eq!(context.adjacency_topology(), None);

    let mut deferred = device.create_deferred_context().unwrap();
    deferred.set_patch_topology(Some(3)).unwrap();
    deferred
        .set_adjacency_topology(Some(Adjacency::TriangleStrip))
        .unwrap();
    assert_eq!(
        deferred.adjacency_topology(),
        Some(Adjacency::TriangleStrip)
    );
    deferred.set_domain_shader(Some(&domain)).unwrap();
    assert!(deferred.domain_shader().unwrap().same_object(&domain));
    deferred.finish_command_list().unwrap();
    assert_eq!(deferred.patch_topology(), None);
    assert_eq!(deferred.adjacency_topology(), None);
    assert!(deferred.domain_shader().is_none());
}
