use super::{
    super::queries::{
        FORMAT_MULTISAMPLE_LOAD, FORMAT_MULTISAMPLE_RENDERTARGET, FORMAT_MULTISAMPLE_RESOLVE,
        FormatSupport,
    },
    FeatureLevel,
};

mod format_roles;

pub(super) use crate::graphics::modern::multisample::{
    EXTRA_FOUR_SAMPLE, REQUIRED_EIGHT_SAMPLE, REQUIRED_MULTISAMPLE_LOAD,
    REQUIRED_MULTISAMPLE_RESOLVE,
};

pub(super) fn formats_qualify(formats: &FormatSupport, level: FeatureLevel) -> bool {
    format_roles::qualify(
        |format| formats.supports(Some(level), format),
        |format| formats.supports2(Some(level), format),
    ) && sample_paths_qualify(
        |format| formats.supports(Some(level), format),
        |format| formats.supports_eight_dxgi(format),
    )
}

pub(super) fn inherited_graphics_formats_qualify(formats: &FormatSupport) -> bool {
    format_roles::qualify_inherited_graphics(|format| formats.supports(None, format))
}

pub(super) fn sample_paths_qualify(
    supports: impl Fn(u32) -> u32,
    eight_samples: impl Fn(u32) -> bool,
) -> bool {
    REQUIRED_EIGHT_SAMPLE.iter().copied().all(eight_samples)
        && REQUIRED_EIGHT_SAMPLE
            .iter()
            .chain(EXTRA_FOUR_SAMPLE)
            .all(|&format| supports(format) & FORMAT_MULTISAMPLE_RENDERTARGET != 0)
        && REQUIRED_MULTISAMPLE_LOAD
            .iter()
            .all(|&format| supports(format) & FORMAT_MULTISAMPLE_LOAD != 0)
        && REQUIRED_MULTISAMPLE_RESOLVE
            .iter()
            .all(|&format| supports(format) & FORMAT_MULTISAMPLE_RESOLVE != 0)
}
