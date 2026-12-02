use crate::graphics::{PixelFormat, TypedFormat as F};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
#[repr(u32)]
pub(in crate::webgpu) enum Kind {
    Float = 0,
    Half = 1,
    Unorm = 2,
    Snorm = 3,
    Srgb = 4,
    Uint = 5,
    Sint = 6,
    MiniFloat = 7,
    OpaqueUnorm = 8,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(in crate::webgpu) struct ColorLayout {
    pub(in crate::webgpu) kind: Kind,
    pub(in crate::webgpu) widths: [u32; 4],
}

impl ColorLayout {
    pub(in crate::webgpu) fn select(format: PixelFormat) -> Option<Self> {
        use Kind::*;
        let (kind, widths) = match format {
            PixelFormat::Abgr8888 | PixelFormat::Argb8888 => (Unorm, [8; 4]),
            PixelFormat::Abgr8888Srgb | PixelFormat::Argb8888Srgb => (Srgb, [8; 4]),
            PixelFormat::Xrgb8888 => (Unorm, [8, 8, 8, 0]),
            PixelFormat::Xrgb8888Srgb => (Srgb, [8, 8, 8, 0]),
            PixelFormat::R8Unorm => (Unorm, [8, 0, 0, 0]),
            PixelFormat::Rg8Unorm => (Unorm, [8, 8, 0, 0]),
            PixelFormat::A8Unorm => (Unorm, [0, 0, 0, 8]),
            PixelFormat::Typed(format) => match format {
                F::Rgba32Float => (Float, [32; 4]),
                F::Rgba32Uint => (Uint, [32; 4]),
                F::Rgba32Sint => (Sint, [32; 4]),
                F::Rgb32Float => (Float, [32, 32, 32, 0]),
                F::Rgb32Uint => (Uint, [32, 32, 32, 0]),
                F::Rgb32Sint => (Sint, [32, 32, 32, 0]),
                F::Rgba16Float => (Half, [16; 4]),
                F::Rgba16Unorm => (Unorm, [16; 4]),
                F::Rgba16Snorm => (Snorm, [16; 4]),
                F::Rgba16Uint => (Uint, [16; 4]),
                F::Rgba16Sint => (Sint, [16; 4]),
                F::Rg32Float => (Float, [32, 32, 0, 0]),
                F::Rg32Uint => (Uint, [32, 32, 0, 0]),
                F::Rg32Sint => (Sint, [32, 32, 0, 0]),
                F::Rgb10A2Unorm | F::Rgb10A2XrBias => (Unorm, [10, 10, 10, 2]),
                F::Bgr565Unorm | F::Bgra5551Unorm | F::Bgra4444Unorm => {
                    (Unorm, format.packed16_channels().unwrap())
                }
                F::Rgb10A2Uint => (Uint, [10, 10, 10, 2]),
                F::Rg11B10Float => (MiniFloat, [11, 11, 10, 0]),
                F::Rgba8Unorm | F::Bgra8Unorm => (Unorm, [8; 4]),
                F::Bgrx8Unorm => (OpaqueUnorm, [8; 4]),
                F::Rgba8Snorm => (Snorm, [8; 4]),
                F::Rgba8Uint => (Uint, [8; 4]),
                F::Rgba8Sint => (Sint, [8; 4]),
                F::Rg16Float => (Half, [16, 16, 0, 0]),
                F::Rg16Unorm => (Unorm, [16, 16, 0, 0]),
                F::Rg16Snorm => (Snorm, [16, 16, 0, 0]),
                F::Rg16Uint => (Uint, [16, 16, 0, 0]),
                F::Rg16Sint => (Sint, [16, 16, 0, 0]),
                F::R32Float => (Float, [32, 0, 0, 0]),
                F::R32Uint => (Uint, [32, 0, 0, 0]),
                F::R32Sint => (Sint, [32, 0, 0, 0]),
                F::Rg8Unorm => (Unorm, [8, 8, 0, 0]),
                F::Rg8Snorm => (Snorm, [8, 8, 0, 0]),
                F::Rg8Uint => (Uint, [8, 8, 0, 0]),
                F::Rg8Sint => (Sint, [8, 8, 0, 0]),
                F::R16Float => (Half, [16, 0, 0, 0]),
                F::R16Unorm => (Unorm, [16, 0, 0, 0]),
                F::R16Snorm => (Snorm, [16, 0, 0, 0]),
                F::R16Uint => (Uint, [16, 0, 0, 0]),
                F::R16Sint => (Sint, [16, 0, 0, 0]),
                F::R8Unorm => (Unorm, [8, 0, 0, 0]),
                F::R8Snorm => (Snorm, [8, 0, 0, 0]),
                F::R8Uint => (Uint, [8, 0, 0, 0]),
                F::R8Sint => (Sint, [8, 0, 0, 0]),
                F::Rgb9E5Float => return None,
            },
            _ => return None,
        };
        Some(Self { kind, widths })
    }

    pub(super) fn words(self) -> u32 {
        self.widths.into_iter().sum::<u32>().div_ceil(32)
    }
}
