use crate::graphics::{CompressedFormat::*, PixelFormat, TypedFormat, modern::TextureAspect};

pub(super) fn color(format: PixelFormat, aspect: TextureAspect, input: [f32; 4]) -> [f32; 4] {
    // Both stencil shader views expose the unsigned byte in green.
    if aspect == TextureAspect::Stencil {
        return [0., input[1].clamp(0., 255.), 0., 1.];
    }
    let (channels, minimum, maximum) = match format {
        PixelFormat::Z16 | PixelFormat::Z24S8 => (0x1, 0., [1.; 4]),
        PixelFormat::Rgb555 | PixelFormat::Rgb565 | PixelFormat::Bgr24 => (0x7, 0., [1.; 4]),
        PixelFormat::Z32Float | PixelFormat::Z32FloatS8 => (0x1, f32::MIN, [f32::MAX; 4]),
        PixelFormat::Compressed(Bc4Snorm) => (0x1, -1., [1.; 4]),
        PixelFormat::Compressed(Bc5Snorm) => (0x3, -1., [1.; 4]),
        PixelFormat::Compressed(Bc6hUf16) => (0x7, 0., [65504.; 4]),
        PixelFormat::Compressed(Bc6hSf16) => (0x7, -65504., [65504.; 4]),
        PixelFormat::Typed(typed) => typed_range(typed),
        _ => (format.unorm8_channels().unwrap_or(0xf), 0., [1.; 4]),
    };
    std::array::from_fn(|axis| {
        if channels & (1 << axis) != 0 {
            input[axis].clamp(minimum, maximum[axis])
        } else {
            if axis == 3 { 1. } else { 0. }
        }
    })
}

fn typed_range(format: TypedFormat) -> (u8, f32, [f32; 4]) {
    use TypedFormat::*;
    let (family, channels) = format.sampling_layout();
    let (minimum, maximum) = match family {
        Rgba8Uint => (0., [255.; 4]),
        Rgba16Uint => (0., [65535.; 4]),
        Rgba32Uint => (0., [u32::MAX as f32; 4]),
        Rgb10A2Uint => (0., [1023., 1023., 1023., 3.]),
        Rgba8Sint => (-128., [127.; 4]),
        Rgba16Sint => (-32768., [32767.; 4]),
        Rgba32Sint => (i32::MIN as f32, [i32::MAX as f32; 4]),
        Rgba32Float => (f32::MIN, [f32::MAX; 4]),
        Rgba16Float => (-65504., [65504.; 4]),
        Rg11B10Float => (0., [65024., 65024., 64512., 1.]),
        Rgb9E5Float => (0., [65408.; 4]),
        Rgba8Snorm | Rgba16Snorm => (-1., [1.; 4]),
        _ => (0., [1.; 4]),
    };
    (channels, minimum, maximum)
}
