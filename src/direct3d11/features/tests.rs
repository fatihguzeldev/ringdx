use super::*;
use crate::graphics::{Clear, Draw, RenderError};

const LIMITS: DeviceLimits = DeviceLimits {
    texture_2d: 16_384,
    texture_3d: 2048,
    texture_array_layers: 2048,
    buffer_bytes: 1 << 30,
    streams: 32,
    stride: 2048,
    render_targets: 8,
    multisample_four: true,
};

#[test]
fn creation_respects_request_order_and_the_distinct_default_order() {
    assert_eq!(
        select(None, |level| matches!(
            level,
            FeatureLevel::Level11_0 | FeatureLevel::Level11_1
        )),
        Ok(FeatureLevel::Level11_0)
    );
    let explicitly_ascending = [0x9100, 0xb100, 0xb000];
    assert_eq!(
        select(Some(&explicitly_ascending), |level| level
            >= FeatureLevel::Level11_0),
        Ok(FeatureLevel::Level11_1)
    );
    assert_eq!(
        select(Some(&explicitly_ascending), |_| true),
        Ok(FeatureLevel::Level9_1)
    );
}

#[test]
fn validates_every_request_even_after_an_eligible_candidate() {
    assert_eq!(select(Some(&[]), |_| true), Err(Error::INVALID_ARGUMENT));
    assert_eq!(
        select(Some(&[0xb000, 0x1000]), |_| true),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        select(Some(&[0xc200]), |_| true),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(select(Some(&[0xc100]), |_| false), Err(Error::UNSUPPORTED));
}

#[test]
fn level_eleven_one_requires_each_mandatory_reported_option() {
    let mut options = [true; 14];
    options[11] = false;
    options[12] = false;
    assert!(required_d3d11_1_options(options));
    for index in (0..11).chain(std::iter::once(13)) {
        let mut missing = options;
        missing[index] = false;
        assert!(!required_d3d11_1_options(missing), "missing option {index}");
    }
}

#[test]
fn compute_and_tessellation_distinguish_qualified_level_11_from_level_10() {
    let v11 = FeatureLevel::Level11_0;
    let v10 = FeatureLevel::Level10_0;
    let mut coverage = Coverage(v11.required_paths());
    assert!(coverage.qualifies(v11, LIMITS));
    for required in [
        Path::Tessellation,
        Path::Compute,
        Path::CountedOcclusion,
        Path::TextureTransfers,
        Path::BufferMapping,
        Path::RasterAndOutputMerger,
        Path::TextureAddressing,
    ] {
        let bit = required.bit();
        coverage.0 &= !bit;
        assert!(!coverage.qualifies(v11, LIMITS));
        coverage.0 |= bit;
    }
    let lower = Coverage(v10.required_paths());
    assert!(lower.qualifies(v10, LIMITS));
    assert!(!lower.qualifies(v11, LIMITS));
}

#[test]
fn numeric_limits_and_mandatory_format_paths_are_independent_gates() {
    let v11 = FeatureLevel::Level11_0;
    let complete = Coverage(v11.required_paths());
    let limits = DeviceLimits {
        texture_2d: 16_383,
        ..LIMITS
    };
    assert!(!complete.qualifies(v11, limits));
    let limits = DeviceLimits {
        streams: 31,
        ..LIMITS
    };
    assert!(!complete.qualifies(v11, limits));
    let limits = DeviceLimits {
        buffer_bytes: (128 << 20) - 1,
        ..LIMITS
    };
    assert!(!complete.qualifies(v11, limits));
    let missing_formats = Coverage(v11.required_paths() & !Path::CoreResourcesAndFormats.bit());
    assert!(!missing_formats.qualifies(v11, LIMITS));
    assert!(!Coverage::RINGDX.qualifies(FeatureLevel::Level9_1, LIMITS));
}

#[test]
fn a_qualified_path_still_needs_a_nonfallback_draw_backend() {
    struct Candidate {
        fallback: Option<bool>,
        draws: bool,
    }
    impl Renderer for Candidate {
        fn is_fallback_adapter(&self) -> Option<bool> {
            self.fallback
        }
        fn supports_modern_draw(&self) -> bool {
            self.draws
        }
        fn supports_queue_completion(&self) -> bool {
            true
        }
        fn device_limits(&self) -> DeviceLimits {
            LIMITS
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    let level = FeatureLevel::Level11_0;
    let coverage = Coverage(level.required_paths());
    let requested = [level as u32];
    let gpu = Candidate {
        fallback: Some(false),
        draws: true,
    };
    let formats = super::super::queries::FormatSupport::for_renderer(&gpu);
    for (fallback, draws) in [(Some(true), true), (None, true), (Some(false), false)] {
        assert_eq!(
            qualify_with(
                &Candidate { fallback, draws },
                &coverage,
                Some(&requested),
                &formats,
                |_, _| true
            ),
            Err(Error::UNSUPPORTED)
        );
    }
    assert_eq!(
        qualify_with(&gpu, &coverage, Some(&requested), &formats, |_, _| true),
        Ok(level)
    );
    assert_eq!(
        qualify_feature_level(&gpu, Some(&requested)),
        Err(Error::UNSUPPORTED)
    );
}

#[test]
fn standard_dx11_bytecode_follows_the_selected_feature_level() {
    let v9 = FeatureLevel::Level9_3;
    let v10 = FeatureLevel::Level10_0;
    let v10_1 = FeatureLevel::Level10_1;
    let v11 = FeatureLevel::Level11_0;
    assert!(!v9.accepts_standard_shader_model((4, 0)));
    assert!(v10.accepts_standard_shader_model((4, 0)));
    assert!(!v10.accepts_standard_shader_model((4, 1)));
    assert!(v10_1.accepts_standard_shader_model((4, 1)));
    assert!(!v10_1.accepts_standard_shader_model((5, 0)));
    assert!(v11.accepts_standard_shader_model((5, 0)));
    assert!(!v11.accepts_standard_shader_model((5, 1)));
}

#[test]
fn level_nine_one_requires_the_full_format_floor_independently_of_optional_msaa() {
    use crate::direct3d11::queries::{FORMAT_IA_VERTEX_BUFFER, FORMAT_MIP_AUTOGEN, FormatSupport};

    let level = FeatureLevel::Level9_1;
    let format_support = FormatSupport::default();
    let provided = |format| format_support.supports(Some(level), format);
    assert!(!level9_1::formats_qualify(provided));

    let color = level9_1::REQUIRED_FORMATS
        .iter()
        .find(|&&(format, _)| format == 28)
        .unwrap()
        .1;
    assert!(color & FORMAT_IA_VERTEX_BUFFER != 0);
    assert!(color & FORMAT_MIP_AUTOGEN != 0);
    let full = |format| {
        level9_1::REQUIRED_FORMATS
            .iter()
            .find(|&&(required, _)| required == format)
            .map_or(0, |&(_, bits)| bits)
    };
    assert!(level9_1::formats_qualify(full));
    for missing in [13, 29, 45, 55, 61, 65, 71, 78, 93] {
        assert!(!level9_1::formats_qualify(|format| {
            if format == missing { 0 } else { full(format) }
        }));
    }

    let limits = DeviceLimits {
        multisample_four: false,
        ..LIMITS
    };
    let exact = Coverage(level.required_paths());
    assert!(exact.qualifies(level, limits));
    assert_eq!(level.minimum_limits().texture_cube, 512);
}

#[test]
fn feature_level_eleven_requires_every_mandatory_sample_format_and_operation() {
    use crate::direct3d11::queries::{
        FORMAT_MULTISAMPLE_LOAD, FORMAT_MULTISAMPLE_RENDERTARGET, FORMAT_MULTISAMPLE_RESOLVE,
    };
    let all =
        FORMAT_MULTISAMPLE_RENDERTARGET | FORMAT_MULTISAMPLE_LOAD | FORMAT_MULTISAMPLE_RESOLVE;
    assert!(level11_0::sample_paths_qualify(|_| all, |_| true));
    for &format in level11_0::REQUIRED_EIGHT_SAMPLE {
        assert!(!level11_0::sample_paths_qualify(
            |_| all,
            |candidate| candidate != format
        ));
    }
    assert!(level11_0::sample_paths_qualify(
        |_| all,
        |format| format != 2
    ));
    for (format, bit) in [
        (2, FORMAT_MULTISAMPLE_RENDERTARGET),
        (47, FORMAT_MULTISAMPLE_LOAD),
        (115, FORMAT_MULTISAMPLE_RESOLVE),
    ] {
        assert!(!level11_0::sample_paths_qualify(
            |candidate| if candidate == format { all & !bit } else { all },
            |_| true,
        ));
    }
}
