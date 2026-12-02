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
    loss: DeviceLoss,
    texture_roles: bool,
}

impl Renderer for Cpu {
    fn device_loss(&self) -> Option<DeviceLoss> {
        Some(self.loss.clone())
    }

    fn supports_modern_draw(&self) -> bool {
        self.modern
    }

    fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
        if self.texture_roles {
            return match format {
                PixelFormat::Abgr8888 => TextureSupport {
                    texture_2d: true,
                    shader_sample: true,
                    cpu_lockable: true,
                    ..Default::default()
                },
                PixelFormat::Z16 => TextureSupport {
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
    assert_eq!(dev.check_format_support(57), Ok(FORMAT_IA_INDEX_BUFFER));
    assert_eq!(dev.check_format_support(28), Ok(FORMAT_IA_VERTEX_BUFFER));
    assert_eq!(dev.check_format_support(87), Ok(0));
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
fn backend_with_no_modern_pipeline_does_not_advertise_formats() {
    let dev = device(&Cpu::default());
    assert_eq!(dev.check_format_support(42), Ok(0));
    assert_eq!(dev.check_format_support(87), Ok(0));
    assert_eq!(dev.check_multisample_quality_levels(28, 1), Ok(0));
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
    worker.markers[1].complete();
    assert_eq!(context.get_event_data(&query), Ok(false));
    worker.markers[2].complete();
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
