use crate::graphics::{
    CompressedFormat as Bc, PackedRgbFormat, PixelFormat, TypedFormat as Typed, VideoFormat,
};

// Several typed plane views share a DXGI number. The first entry is the
// canonical interpretation for a standalone texture.
pub(crate) fn pixel_format(dxgi: u32) -> Option<PixelFormat> {
    TEXTURE_FORMATS
        .iter()
        .find(|(code, _)| *code == dxgi)
        .map(|&(_, format)| format)
}

pub(crate) fn dxgi_format(format: PixelFormat) -> Option<u32> {
    TEXTURE_FORMATS
        .iter()
        .find(|(_, value)| *value == format)
        .map(|&(code, _)| code)
}

const fn typed(format: Typed) -> (u32, PixelFormat) {
    (format as u32, PixelFormat::Typed(format))
}

const fn video(format: VideoFormat) -> (u32, PixelFormat) {
    (format as u32, PixelFormat::Video(format))
}

pub(crate) const TEXTURE_FORMATS: [(u32, PixelFormat); 86] = [
    (20, PixelFormat::Z32FloatS8),
    (28, PixelFormat::Abgr8888),
    (40, PixelFormat::Z32Float),
    (29, PixelFormat::Abgr8888Srgb),
    (45, PixelFormat::Z24S8),
    (49, PixelFormat::Rg8Unorm),
    (55, PixelFormat::Z16),
    (61, PixelFormat::R8Unorm),
    (65, PixelFormat::A8Unorm),
    (68, PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm)),
    (69, PixelFormat::PackedRgb(PackedRgbFormat::G8R8G8B8Unorm)),
    (87, PixelFormat::Argb8888),
    (88, PixelFormat::Xrgb8888),
    (91, PixelFormat::Argb8888Srgb),
    (93, PixelFormat::Xrgb8888Srgb),
    (Bc::Bc1Unorm as u32, PixelFormat::Compressed(Bc::Bc1Unorm)),
    (
        Bc::Bc1UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc1UnormSrgb),
    ),
    (Bc::Bc2Unorm as u32, PixelFormat::Compressed(Bc::Bc2Unorm)),
    (
        Bc::Bc2UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc2UnormSrgb),
    ),
    (Bc::Bc3Unorm as u32, PixelFormat::Compressed(Bc::Bc3Unorm)),
    (
        Bc::Bc3UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc3UnormSrgb),
    ),
    (Bc::Bc4Unorm as u32, PixelFormat::Compressed(Bc::Bc4Unorm)),
    (Bc::Bc4Snorm as u32, PixelFormat::Compressed(Bc::Bc4Snorm)),
    (Bc::Bc5Unorm as u32, PixelFormat::Compressed(Bc::Bc5Unorm)),
    (Bc::Bc5Snorm as u32, PixelFormat::Compressed(Bc::Bc5Snorm)),
    (Bc::Bc6hUf16 as u32, PixelFormat::Compressed(Bc::Bc6hUf16)),
    (Bc::Bc6hSf16 as u32, PixelFormat::Compressed(Bc::Bc6hSf16)),
    (Bc::Bc7Unorm as u32, PixelFormat::Compressed(Bc::Bc7Unorm)),
    (
        Bc::Bc7UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc7UnormSrgb),
    ),
    typed(Typed::Rgba32Float),
    typed(Typed::Rgba32Uint),
    typed(Typed::Rgba32Sint),
    typed(Typed::Rgb32Float),
    typed(Typed::Rgb32Uint),
    typed(Typed::Rgb32Sint),
    typed(Typed::Rgba16Float),
    typed(Typed::Rgba16Unorm),
    typed(Typed::Rgba16Uint),
    typed(Typed::Rgba16Snorm),
    typed(Typed::Rgba16Sint),
    typed(Typed::Rg32Float),
    typed(Typed::Rg32Uint),
    typed(Typed::Rg32Sint),
    typed(Typed::Rgb10A2Unorm),
    typed(Typed::Rgb10A2Uint),
    typed(Typed::Rgb10A2XrBias),
    typed(Typed::Rg11B10Float),
    typed(Typed::Rgba8Uint),
    typed(Typed::Rgba8Snorm),
    typed(Typed::Rgba8Sint),
    typed(Typed::Rg16Float),
    typed(Typed::Rg16Unorm),
    typed(Typed::Rg16Uint),
    typed(Typed::Rg16Snorm),
    typed(Typed::Rg16Sint),
    typed(Typed::R32Float),
    typed(Typed::R32Uint),
    typed(Typed::R32Sint),
    typed(Typed::Rg8Uint),
    typed(Typed::Rg8Snorm),
    typed(Typed::Rg8Sint),
    typed(Typed::R16Float),
    typed(Typed::R16Unorm),
    typed(Typed::R16Uint),
    typed(Typed::R16Snorm),
    typed(Typed::R16Sint),
    typed(Typed::R8Uint),
    typed(Typed::R8Snorm),
    typed(Typed::R8Sint),
    typed(Typed::Rgb9E5Float),
    typed(Typed::Bgr565Unorm),
    typed(Typed::Bgra5551Unorm),
    typed(Typed::Bgra4444Unorm),
    video(VideoFormat::Ayuv),
    video(VideoFormat::Y410),
    video(VideoFormat::Y416),
    video(VideoFormat::Nv12),
    video(VideoFormat::P010),
    video(VideoFormat::P016),
    video(VideoFormat::Yuy2),
    video(VideoFormat::Y210),
    video(VideoFormat::Y216),
    video(VideoFormat::Nv11),
    // These are the typed plane interpretations, not the legacy BGRA-backed formats.
    typed(Typed::Rgba8Unorm),
    typed(Typed::R8Unorm),
    typed(Typed::Rg8Unorm),
];

#[test]
fn plane_interpretations_do_not_shadow_standalone_formats() {
    for (code, format) in TEXTURE_FORMATS {
        assert_eq!(dxgi_format(format), Some(code));
    }
    assert_eq!(pixel_format(28), Some(PixelFormat::Abgr8888));
    assert_eq!(pixel_format(61), Some(PixelFormat::R8Unorm));
    assert_eq!(pixel_format(u32::MAX), None);
}

pub(crate) fn gather_format(format: u32) -> bool {
    matches!(
        format,
        2 | 10 | 11 | 13 | 16 | 21 | 24 | 26 | 28 | 29 | 31 | 34 | 35 | 37
        | 41 | 46 | 49 | 51 | 54 | 56 | 58 | 61 | 63 | 65 | 67..=69
        | 71 | 72 | 74 | 75 | 77 | 78 | 80 | 81 | 83..=88 | 91 | 93
        | 95 | 96 | 98..=105 | 107..=110 | 115
    )
}
