use crate::graphics::{CompressedFormat, PixelFormat, TypedFormat};

pub(super) fn color(format: PixelFormat, input: [f32; 4]) -> [f32; 4] {
    let (channels, minimum, maximum) = match format {
        PixelFormat::R8Unorm | PixelFormat::Z16 | PixelFormat::Z24S8 => (0x1, 0., [1.; 4]),
        PixelFormat::Rg8Unorm => (0x3, 0., [1.; 4]),
        PixelFormat::A8Unorm => (0x8, 0., [1.; 4]),
        PixelFormat::Rgb555
        | PixelFormat::Rgb565
        | PixelFormat::Bgr24
        | PixelFormat::Xrgb8888
        | PixelFormat::Xrgb8888Srgb => (0x7, 0., [1.; 4]),
        PixelFormat::Z32Float | PixelFormat::Z32FloatS8 => (0x1, f32::MIN, [f32::MAX; 4]),
        PixelFormat::Compressed(compressed) => compressed_range(compressed),
        PixelFormat::Typed(typed) => typed_range(typed),
        _ => (0xf, 0., [1.; 4]),
    };
    std::array::from_fn(|axis| {
        if channels & (1 << axis) != 0 {
            input[axis].clamp(minimum, maximum[axis])
        } else {
            if axis == 3 { 1. } else { 0. }
        }
    })
}

fn compressed_range(format: CompressedFormat) -> (u8, f32, [f32; 4]) {
    use CompressedFormat::*;
    match format {
        Bc4Unorm => (0x1, 0., [1.; 4]),
        Bc4Snorm => (0x1, -1., [1.; 4]),
        Bc5Unorm => (0x3, 0., [1.; 4]),
        Bc5Snorm => (0x3, -1., [1.; 4]),
        Bc6hUf16 => (0x7, 0., [65504.; 4]),
        Bc6hSf16 => (0x7, -65504., [65504.; 4]),
        _ => (0xf, 0., [1.; 4]),
    }
}

fn typed_range(format: TypedFormat) -> (u8, f32, [f32; 4]) {
    use TypedFormat::*;
    match format {
        R8Uint => (0x1, 0., [255.; 4]),
        Rg8Uint => (0x3, 0., [255.; 4]),
        Rgba8Uint => (0xf, 0., [255.; 4]),
        R16Uint => (0x1, 0., [65535.; 4]),
        Rg16Uint => (0x3, 0., [65535.; 4]),
        Rgba16Uint => (0xf, 0., [65535.; 4]),
        R32Uint => (0x1, 0., [u32::MAX as f32; 4]),
        Rg32Uint => (0x3, 0., [u32::MAX as f32; 4]),
        Rgb32Uint => (0x7, 0., [u32::MAX as f32; 4]),
        Rgba32Uint => (0xf, 0., [u32::MAX as f32; 4]),
        Rgb10A2Uint => (0xf, 0., [1023., 1023., 1023., 3.]),
        R8Sint => (0x1, -128., [127.; 4]),
        Rg8Sint => (0x3, -128., [127.; 4]),
        Rgba8Sint => (0xf, -128., [127.; 4]),
        R16Sint => (0x1, -32768., [32767.; 4]),
        Rg16Sint => (0x3, -32768., [32767.; 4]),
        Rgba16Sint => (0xf, -32768., [32767.; 4]),
        R32Sint => (0x1, i32::MIN as f32, [i32::MAX as f32; 4]),
        Rg32Sint => (0x3, i32::MIN as f32, [i32::MAX as f32; 4]),
        Rgb32Sint => (0x7, i32::MIN as f32, [i32::MAX as f32; 4]),
        Rgba32Sint => (0xf, i32::MIN as f32, [i32::MAX as f32; 4]),
        R32Float => (0x1, f32::MIN, [f32::MAX; 4]),
        Rg32Float => (0x3, f32::MIN, [f32::MAX; 4]),
        Rgb32Float => (0x7, f32::MIN, [f32::MAX; 4]),
        Rgba32Float => (0xf, f32::MIN, [f32::MAX; 4]),
        R16Float => (0x1, -65504., [65504.; 4]),
        Rg16Float => (0x3, -65504., [65504.; 4]),
        Rgba16Float => (0xf, -65504., [65504.; 4]),
        Rg11B10Float => (0x7, 0., [65024., 65024., 64512., 1.]),
        Rgb9E5Float => (0x7, 0., [65408.; 4]),
        R8Snorm | R16Snorm => (0x1, -1., [1.; 4]),
        Rg8Snorm | Rg16Snorm => (0x3, -1., [1.; 4]),
        Rgba8Snorm | Rgba16Snorm => (0xf, -1., [1.; 4]),
        R16Unorm => (0x1, 0., [1.; 4]),
        Rg16Unorm => (0x3, 0., [1.; 4]),
        Bgr565Unorm => (0x7, 0., [1.; 4]),
        _ => (0xf, 0., [1.; 4]),
    }
}
