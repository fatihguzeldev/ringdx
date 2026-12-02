use super::*;
use crate::{
    dxgi,
    graphics::{
        Clear, DeviceLoss, Draw, PixelFormat, RenderError, Renderer, modern::TextureSupport,
    },
};

#[derive(Default)]
struct Cpu {
    modern: bool,
    buffers: bool,
    loss: DeviceLoss,
    stream_output: bool,
    texture_roles: bool,
    sampler_instructions: bool,
}

impl Renderer for Cpu {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }

    fn supports_modern_draw(&self) -> bool {
        self.modern
    }

    fn supports_shader_buffer_views(&self) -> bool {
        self.buffers
    }

    fn supports_stream_output(&self) -> bool {
        self.stream_output
    }

    fn supports_texture_comparison(&self) -> bool {
        self.sampler_instructions
    }

    fn supports_texture_gather(&self) -> bool {
        self.sampler_instructions
    }

    fn supports_depth_shader_views(&self) -> bool {
        self.sampler_instructions
    }

    fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
        if self.texture_roles {
            return match format {
                PixelFormat::Abgr8888 => TextureSupport {
                    texture_2d: true,
                    shader_load: self.sampler_instructions,
                    shader_sample: true,
                    cpu_lockable: true,
                    ..Default::default()
                },
                PixelFormat::Z16 => TextureSupport {
                    texture_2d: true,
                    depth_stencil: true,
                    ..Default::default()
                },
                PixelFormat::Typed(Typed::R16Unorm | Typed::R32Float)
                    if self.sampler_instructions =>
                {
                    TextureSupport {
                        texture_2d: true,
                        shader_load: true,
                        ..Default::default()
                    }
                }
                PixelFormat::Z24S8 if self.sampler_instructions => TextureSupport {
                    texture_2d: true,
                    depth_stencil: true,
                    ..Default::default()
                },
                _ => TextureSupport::default(),
            };
        }
        TextureSupport::default()
    }

    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }

    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}

fn device(renderer: &impl Renderer) -> Device {
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
    Device::new(factory.enum_adapter(0).unwrap(), renderer)
}

#[test]
fn enabling_modern_draw_does_not_imply_texture_or_display_support() {
    let dev = device(&Cpu {
        modern: true,
        ..Default::default()
    });
    assert_eq!(dev.feature_level(), None);
    assert_eq!(dev.check_format_support(2), Ok(FORMAT_IA_VERTEX_BUFFER));
    assert_eq!(
        dev.check_format_support(42),
        Ok(FORMAT_IA_VERTEX_BUFFER | FORMAT_IA_INDEX_BUFFER)
    );
    assert_eq!(
        dev.check_format_support(57),
        Ok(FORMAT_IA_VERTEX_BUFFER | FORMAT_IA_INDEX_BUFFER)
    );
    assert_eq!(dev.check_format_support(28), Ok(FORMAT_IA_VERTEX_BUFFER));
    assert_eq!(dev.check_format_support(87), Ok(FORMAT_IA_VERTEX_BUFFER));
    assert_eq!(dev.check_format_support(103), Ok(0));
    assert_eq!(dev.check_format_support(116), Err(Error::INVALID_ARGUMENT));
    assert_eq!(dev.check_multisample_quality_levels(28, 1), Ok(0));
    assert_eq!(dev.check_multisample_quality_levels(28, 4), Ok(0));
    assert_eq!(
        dev.check_multisample_quality_levels(28, 0),
        Err(Error::INVALID_ARGUMENT)
    );
}

#[test]
fn shader_buffer_format_support_uses_the_same_view_formats_as_creation() {
    let dev = device(&Cpu {
        buffers: true,
        ..Default::default()
    });
    assert_eq!(
        dev.check_format_support(0),
        Ok(FORMAT_BUFFER | FORMAT_CPU_LOCKABLE)
    );
    for format in [
        2, 3, 4, 6, 7, 8, 10, 11, 12, 13, 14, 16, 17, 18, 24, 25, 26, 28, 30, 31, 32, 34, 35, 36,
        37, 38, 41, 42, 43, 49, 50, 51, 52, 54, 56, 57, 58, 59, 61, 62, 63, 64, 87, 88,
    ] {
        assert_eq!(
            dev.check_format_support(format).unwrap() & FORMAT_BUFFER,
            FORMAT_BUFFER
        );
    }
    for format in [1, 5, 9, 27, 29, 39, 65, 89, 91] {
        assert_eq!(dev.check_format_support(format).unwrap() & FORMAT_BUFFER, 0);
    }
}

#[test]
fn backend_with_no_modern_pipeline_does_not_advertise_formats() {
    let dev = device(&Cpu::default());
    assert_eq!(dev.check_format_support(42), Ok(0));
    assert_eq!(dev.check_format_support(87), Ok(0));
    assert_eq!(dev.check_multisample_quality_levels(28, 1), Ok(0));
}

#[test]
fn stream_output_format_role_requires_the_backend_and_an_eligible_level() {
    let dev = device(&Cpu {
        modern: true,
        stream_output: true,
        ..Default::default()
    });
    for format in [2, 3, 4, 6, 7, 8, 16, 17, 18, 41, 42, 43] {
        assert_ne!(
            dev.check_format_support(format).unwrap() & FORMAT_SO_BUFFER,
            0
        );
        assert_eq!(
            dev.2.formats.supports(Some(FeatureLevel::Level9_3), format) & FORMAT_SO_BUFFER,
            0
        );
        assert_ne!(
            dev.2
                .formats
                .supports(Some(FeatureLevel::Level10_0), format)
                & FORMAT_SO_BUFFER,
            0
        );
    }
    for format in [0, 1, 5, 9, 24, 28, 54, 62] {
        assert_eq!(
            dev.check_format_support(format).unwrap() & FORMAT_SO_BUFFER,
            0
        );
    }
}

#[test]
fn feature_queries_preserve_inputs_and_leave_malformed_outputs_unchanged() {
    let renderer = Cpu {
        modern: true,
        ..Default::default()
    };
    let dev = device(&renderer);
    let mut data = [0xAA; 8];
    data[..4].copy_from_slice(&42u32.to_le_bytes());
    dev.check_feature_support(FEATURE_FORMAT_SUPPORT, &mut data)
        .unwrap();
    assert_eq!(
        data[4..],
        (FORMAT_IA_VERTEX_BUFFER | FORMAT_IA_INDEX_BUFFER).to_le_bytes()
    );
    assert_eq!(data[..4], 42u32.to_le_bytes());
    dev.check_feature_support(FEATURE_FORMAT_SUPPORT2, &mut data)
        .unwrap();
    assert_eq!(data[4..], [0; 4]);

    data[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    let before = data;
    assert_eq!(
        dev.check_feature_support(FEATURE_FORMAT_SUPPORT, &mut data),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        dev.check_feature_support(FEATURE_DOUBLES, &mut data),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        dev.check_feature_support(1_000, &mut data),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(data, before);
    dev.check_feature_support(FEATURE_THREADING, &mut data)
        .unwrap();
    assert_eq!(data, [0; 8]);

    data.fill(0xAA);
    renderer.loss.report();
    assert_eq!(
        dev.check_feature_support(FEATURE_THREADING, &mut data),
        Err(Error::DEVICE_REMOVED)
    );
    assert_eq!(data, [0xAA; 8]);
}

#[test]
fn event_query_observes_its_latest_queue_marker_and_device_loss() {
    use crate::graphics::BlitCompletion;

    #[derive(Default)]
    struct Worker {
        loss: DeviceLoss,
        markers: Vec<BlitCompletion>,
    }

    impl Renderer for Worker {
        fn device_loss(&self) -> Option<DeviceLoss> {
            Some(self.loss.clone())
        }

        fn supports_queue_completion(&self) -> bool {
            true
        }

        fn blit_completion(&mut self) -> std::result::Result<Option<BlitCompletion>, RenderError> {
            let marker = BlitCompletion::default();
            self.markers.push(marker.clone());
            Ok(Some(marker))
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    assert!(matches!(
        device(&Cpu::default()).create_event_query(),
        Err(Error::UNSUPPORTED)
    ));
    let mut worker = Worker::default();
    let dev = device(&worker);
    let context = dev.immediate_context();
    let query = dev.create_event_query().unwrap();
    let other = device(&worker).immediate_context();

    assert!(query.device().same_object(&dev));
    assert_eq!(context.get_event_data(&query), Err(Error::INVALID_CALL));
    assert_eq!(
        other.end_event(&mut worker, &query),
        Err(Error::INVALID_ARGUMENT)
    );
    assert!(worker.markers.is_empty());

    context.end_event(&mut worker, &query).unwrap();
    assert_eq!(context.get_event_data(&query), Ok(false));
    worker.markers[0].complete();
    assert_eq!(context.get_event_data(&query), Ok(true));

    context.end_event(&mut worker, &query).unwrap();
    context.end_event(&mut worker, &query).unwrap();
    worker.markers[2].complete();
    assert_eq!(context.get_event_data(&query), Ok(false));
    worker.markers[1].complete();
    assert_eq!(context.get_event_data(&query), Ok(true));

    worker.loss.report();
    assert_eq!(context.get_event_data(&query), Err(Error::DEVICE_REMOVED));
}

#[test]
fn downlevel_ia_packed_formats_match_the_backend_layout() {
    use super::super::shader::{vertex_format_for_dxgi, vertex_format_supported};
    use crate::graphics::modern::VertexFormat;

    let dev = device(&Cpu {
        modern: true,
        ..Default::default()
    });
    for (dxgi, format, byte_size) in [
        (13, VertexFormat::Snorm16x4, 8),
        (14, VertexFormat::Sint16x4, 8),
        (30, VertexFormat::Uint8x4, 4),
        (37, VertexFormat::Snorm16x2, 4),
        (38, VertexFormat::Sint16x2, 4),
    ] {
        assert_eq!(
            dev.check_format_support(dxgi).unwrap() & FORMAT_IA_VERTEX_BUFFER,
            FORMAT_IA_VERTEX_BUFFER
        );
        assert_eq!(vertex_format_for_dxgi(dxgi), Some(format));
        assert!(vertex_format_supported(
            Some(FeatureLevel::Level9_1),
            format
        ));
        assert_eq!(format.bytes(), byte_size);
    }
    assert!(!vertex_format_supported(
        Some(FeatureLevel::Level9_1),
        VertexFormat::Uint1
    ));
    assert!(vertex_format_supported(None, VertexFormat::Uint1));
}

#[test]
fn format_queries_preserve_independent_texture_roles_from_the_backend() {
    let dev = device(&Cpu {
        modern: true,
        texture_roles: true,
        ..Default::default()
    });
    assert_eq!(
        dev.check_format_support(28),
        Ok(FORMAT_IA_VERTEX_BUFFER | FORMAT_TEXTURE2D | FORMAT_SHADER_SAMPLE | FORMAT_CPU_LOCKABLE),
    );
    assert_eq!(
        dev.check_format_support(55),
        Ok(FORMAT_TEXTURE2D | FORMAT_DEPTH_STENCIL)
    );
    assert_eq!(dev.check_multisample_quality_levels(28, 1), Ok(0));
    assert_eq!(dev.check_multisample_quality_levels(55, 1), Ok(1));
    assert_eq!(dev.check_multisample_quality_levels(55, 4), Ok(0));
    assert_eq!(dev.check_format_support(45), Ok(0));
    assert_eq!(dev.check_format_support(71), Ok(0));
}

#[test]
fn sampler_query_roles_require_usable_formats_and_the_relevant_shader_model() {
    use FeatureLevel::*;
    let support = FormatSupport::for_renderer(&Cpu {
        modern: true,
        texture_roles: true,
        sampler_instructions: true,
        ..Default::default()
    });
    let compare = FORMAT_SHADER_SAMPLE_COMPARISON;
    let gather = FORMAT_SHADER_GATHER;
    let gather_compare = FORMAT_SHADER_GATHER_COMPARISON;
    let flags = compare | gather | gather_compare;
    for format in [41, 46, 56] {
        assert_eq!(support.supports(Some(Level9_3), format) & flags, 0);
        assert_eq!(support.supports(Some(Level10_0), format) & flags, compare);
        assert_eq!(
            support.supports(Some(Level10_1), format) & flags,
            compare | gather
        );
        assert_eq!(support.supports(Some(Level11_0), format) & flags, flags);
    }
    assert_eq!(support.supports(Some(Level10_1), 28) & flags, 0);
    assert_eq!(support.supports(Some(Level11_0), 28) & flags, gather);
    for format in [21, 44, 45, 47, 87, 103] {
        assert_eq!(support.supports(Some(Level11_0), format) & flags, 0);
    }
}

#[test]
fn timestamp_queries_follow_markers_and_flag_clock_discontinuities() {
    use crate::graphics::GpuTimestamp;

    #[derive(Default)]
    struct Clock {
        frequency: u64,
        pending: Vec<GpuTimestamp>,
    }

    impl Renderer for Clock {
        fn timestamp_frequency(&self) -> Option<u64> {
            Some(self.frequency)
        }

        fn timestamp(&mut self) -> std::result::Result<GpuTimestamp, RenderError> {
            let marker = GpuTimestamp::default();
            self.pending.push(marker.clone());
            Ok(marker)
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    let mut clock = Clock::default();
    assert!(matches!(
        device(&clock).create_timestamp_query(),
        Err(Error::UNSUPPORTED)
    ));
    clock.frequency = 500;
    let dev = device(&clock);
    let context = dev.immediate_context();
    let point = dev.create_timestamp_query().unwrap();
    let interval = dev.create_timestamp_disjoint_query().unwrap();

    assert_eq!(context.get_timestamp_data(&point), Err(Error::INVALID_CALL));
    assert_eq!(
        context.end_timestamp_disjoint(&mut clock, &interval),
        Err(Error::INVALID_CALL)
    );
    context
        .begin_timestamp_disjoint(&mut clock, &interval)
        .unwrap();
    context.end_timestamp(&mut clock, &point).unwrap();
    assert_eq!(context.get_timestamp_data(&point), Ok(None));
    assert_eq!(context.get_timestamp_disjoint_data(&interval), Ok(None));
    clock.frequency = 600;
    context
        .end_timestamp_disjoint(&mut clock, &interval)
        .unwrap();
    clock.pending[2].finish(Ok(300));
    clock.pending[1].finish(Ok(250));
    assert_eq!(context.get_timestamp_data(&point), Ok(Some(250)));
    assert_eq!(context.get_timestamp_disjoint_data(&interval), Ok(None));
    clock.pending[0].finish(Ok(200));
    assert_eq!(
        context.get_timestamp_disjoint_data(&interval),
        Ok(Some(TimestampDisjointData {
            frequency: 500,
            disjoint: true,
        }))
    );

    let later = dev.create_timestamp_query().unwrap();
    context.end_timestamp(&mut clock, &point).unwrap();
    context.end_timestamp(&mut clock, &later).unwrap();
    clock.pending[4].finish(Ok(400));
    assert_eq!(context.get_timestamp_data(&later), Ok(None));
    clock.pending[3].finish(Ok(350));
    assert_eq!(context.get_timestamp_data(&point), Ok(Some(350)));
    assert_eq!(context.get_timestamp_data(&later), Ok(Some(400)));
}

#[test]
fn counted_queries_keep_u64_results_in_issue_order_and_replay_fresh_scopes() {
    use crate::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, InputElement, Texture2DDesc, TextureBind,
            TextureUsage, test_dxbc as fixtures,
        },
        graphics::{
            modern::{self, Viewport},
            programmable::Assembly,
        },
    };

    #[derive(Default)]
    struct Counter {
        pending: Vec<(u64, u64, GpuOcclusionCount)>,
        fail: bool,
    }

    impl Renderer for Counter {
        fn supports_counted_occlusion(&self) -> bool {
            true
        }

        fn finish_counted_occlusion(
            &mut self,
            scope: &modern::BufferMemory,
        ) -> std::result::Result<GpuOcclusionCount, RenderError> {
            let bytes = scope.cpu_contents().unwrap();
            let count = u64::from_le_bytes(bytes.as_ref().try_into().unwrap());
            let marker = GpuOcclusionCount::default();
            self.pending.push((scope.id(), count, marker.clone()));
            Ok(marker)
        }

        fn draw_modern(&mut self, draw: &modern::Draw<'_>) -> std::result::Result<(), RenderError> {
            if self.fail {
                return Err(RenderError::Unsupported);
            }
            for scope in draw.occlusion_counts {
                let bytes = scope.cpu_contents().unwrap();
                let old = u64::from_le_bytes(bytes.as_ref().try_into().unwrap());
                scope.replace_cpu_contents(Rc::from((old + 0x1_0000_0001).to_le_bytes()));
            }
            Ok(())
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    assert!(matches!(
        device(&Cpu::default()).create_occlusion_query(),
        Err(Error::UNSUPPORTED)
    ));
    let mut renderer = Counter::default();
    let dev = device(&renderer);
    let ctx = dev.immediate_context();
    let first = dev.create_occlusion_query().unwrap();
    let second = dev.create_occlusion_query().unwrap();
    assert_eq!(
        ctx.get_occlusion_query_data(&first),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ctx.end_occlusion_query(&mut renderer, &first),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(
        ctx.begin_occlusion_query(&device(&renderer).create_occlusion_query().unwrap()),
        Err(Error::INVALID_ARGUMENT)
    );
    let texture = dev
        .create_texture_2d(
            Texture2DDesc {
                width: 4,
                height: 4,
                mip_levels: 1,
                format: PixelFormat::Abgr8888,
                bind: TextureBind::RENDER_TARGET,
                usage: TextureUsage::Default,
            },
            None,
        )
        .unwrap();
    let view = dev.create_render_target_view(&texture).unwrap();
    let vertex = dev
        .create_vertex_shader(&fixtures::vertex_shader())
        .unwrap();
    let element = |semantic, offset| InputElement {
        semantic,
        semantic_index: 0,
        format: modern::VertexFormat::Float4,
        slot: 0,
        offset,
        per_instance: false,
    };
    let layout = dev
        .create_input_layout(&[element("POSITION", 0), element("COLOR", 16)], &vertex)
        .unwrap();
    let geometry = dev
        .create_buffer(
            BufferDesc {
                byte_width: 96,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(&[0; 96]),
        )
        .unwrap();
    let viewport = Viewport {
        x: 0.,
        y: 0.,
        width: 4.,
        height: 4.,
        near: 0.,
        far: 1.,
    };

    let mut deferred = dev.create_deferred_context().unwrap();
    deferred.set_vertex_shader(Some(&vertex)).unwrap();
    deferred.set_input_layout(Some(&layout)).unwrap();
    deferred
        .set_vertex_buffer(0, Some(&geometry), 32, 0)
        .unwrap();
    deferred.set_render_target(Some(&view)).unwrap();
    deferred.set_viewport(Some(viewport)).unwrap();
    deferred.set_topology(Some(Assembly::Triangles)).unwrap();
    deferred.begin_occlusion_query(&first).unwrap();
    assert_eq!(
        deferred.begin_occlusion_query(&first),
        Err(Error::INVALID_CALL)
    );
    deferred.draw(3, 0).unwrap();
    deferred.begin_occlusion_query(&second).unwrap();
    deferred.draw(3, 0).unwrap();
    deferred.end_occlusion_query(&first).unwrap();
    let commands = deferred.finish_command_list().unwrap();

    ctx.begin_occlusion_query(&first).unwrap();
    assert_eq!(
        ctx.execute_command_list(&mut renderer, &commands),
        Err(Error::INVALID_CALL)
    );
    assert_eq!(ctx.get_occlusion_query_data(&first), Ok(None));
    ctx.end_occlusion_query(&mut renderer, &first).unwrap();
    renderer.pending[0].2.finish(Ok(0));
    assert_eq!(ctx.get_occlusion_query_data(&first), Ok(Some(0)));

    renderer.fail = true;
    assert_eq!(
        ctx.execute_command_list(&mut renderer, &commands),
        Err(Error::UNSUPPORTED)
    );
    assert_eq!(
        ctx.get_occlusion_query_data(&first),
        Err(Error::INVALID_CALL)
    );
    renderer.fail = false;

    for start in [1, 3] {
        ctx.execute_command_list(&mut renderer, &commands).unwrap();
        let earlier = &renderer.pending[start];
        let later = &renderer.pending[start + 1];
        assert_ne!(earlier.0, later.0);
        assert_eq!(earlier.1, 0x2_0000_0002);
        assert_eq!(later.1, 0x1_0000_0001);
        later.2.finish(Ok(later.1));
        assert_eq!(ctx.get_occlusion_query_data(&second), Ok(None));
        earlier.2.finish(Ok(earlier.1));
        assert_eq!(ctx.get_occlusion_query_data(&first), Ok(Some(earlier.1)));
        assert_eq!(ctx.get_occlusion_query_data(&second), Ok(Some(later.1)));
    }
    assert_ne!(renderer.pending[1].0, renderer.pending[3].0);
}
