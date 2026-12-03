use super::{
    super::queries::{
        FORMAT_MULTISAMPLE_LOAD, FORMAT_MULTISAMPLE_RENDERTARGET, FORMAT_MULTISAMPLE_RESOLVE,
        FormatSupport,
    },
    FeatureLevel,
};

mod format_roles;

// DXGI format IDs in Microsoft's FL11.0 format table. The required 8× set is
// also required at 4×. The 128-bit RGBA formats add mandatory 4× only.
pub(super) const REQUIRED_EIGHT_SAMPLE: &[u32] = &[
    10, 11, 12, 13, 14, 16, 17, 18, 20, 24, 25, 26, 28, 29, 30, 31, 32, 34, 35, 36, 37, 38, 40, 41,
    42, 43, 45, 49, 50, 51, 52, 54, 55, 56, 57, 58, 59, 61, 62, 63, 64, 65, 85, 87, 88, 91, 93,
];
const EXTRA_FOUR_SAMPLE: &[u32] = &[2, 3, 4];
pub(super) const REQUIRED_MULTISAMPLE_LOAD: &[u32] = &[
    2, 3, 4, 6, 7, 8, 10, 11, 12, 13, 14, 16, 17, 18, 21, 22, 24, 25, 26, 28, 29, 30, 31, 32, 34,
    35, 36, 37, 38, 41, 42, 43, 46, 47, 49, 50, 51, 52, 54, 56, 57, 58, 59, 61, 62, 63, 64, 65, 85,
    87, 88, 91, 93,
];
pub(super) const REQUIRED_MULTISAMPLE_RESOLVE: &[u32] = &[
    2, 6, 10, 11, 13, 16, 24, 26, 28, 29, 31, 34, 35, 37, 41, 49, 51, 54, 56, 58, 61, 63, 65, 85,
    86, 87, 88, 91, 93, 115,
];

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
