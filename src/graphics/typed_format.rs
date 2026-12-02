#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum TypedFormat {
    Rgba32Float = 2,
    Rgba32Uint = 3,
    Rgba32Sint = 4,
    Rgb32Float = 6,
    Rgb32Uint = 7,
    Rgb32Sint = 8,
    Rgba16Float = 10,
    Rgba16Unorm = 11,
    Rgba16Uint = 12,
    Rgba16Snorm = 13,
    Rgba16Sint = 14,
    Rg32Float = 16,
    Rg32Uint = 17,
    Rg32Sint = 18,
    Rgb10A2Unorm = 24,
    Rgb10A2Uint = 25,
    Rg11B10Float = 26,
    Rgba8Uint = 30,
    Rgba8Snorm = 31,
    Rgba8Sint = 32,
    Rg16Float = 34,
    Rg16Unorm = 35,
    Rg16Uint = 36,
    Rg16Snorm = 37,
    Rg16Sint = 38,
    R32Float = 41,
    R32Uint = 42,
    R32Sint = 43,
    Rg8Uint = 50,
    Rg8Snorm = 51,
    Rg8Sint = 52,
    R16Float = 54,
    R16Unorm = 56,
    R16Uint = 57,
    R16Snorm = 58,
    R16Sint = 59,
    R8Uint = 62,
    R8Snorm = 63,
    R8Sint = 64,
    Rgb9E5Float = 67,
}

impl TypedFormat {
    pub const fn is_integer(self) -> bool {
        matches!(
            self,
            Self::Rgba32Uint
                | Self::Rgba32Sint
                | Self::Rgb32Uint
                | Self::Rgb32Sint
                | Self::Rgba16Uint
                | Self::Rgba16Sint
                | Self::Rg32Uint
                | Self::Rg32Sint
                | Self::Rgb10A2Uint
                | Self::Rgba8Uint
                | Self::Rgba8Sint
                | Self::Rg16Uint
                | Self::Rg16Sint
                | Self::R32Uint
                | Self::R32Sint
                | Self::Rg8Uint
                | Self::Rg8Sint
                | Self::R16Uint
                | Self::R16Sint
                | Self::R8Uint
                | Self::R8Sint
        )
    }

    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgba32Float | Self::Rgba32Uint | Self::Rgba32Sint => 16,
            Self::Rgb32Float | Self::Rgb32Uint | Self::Rgb32Sint => 12,
            Self::Rgba16Float
            | Self::Rgba16Unorm
            | Self::Rgba16Uint
            | Self::Rgba16Snorm
            | Self::Rgba16Sint
            | Self::Rg32Float
            | Self::Rg32Uint
            | Self::Rg32Sint => 8,
            Self::Rgb10A2Unorm
            | Self::Rgb10A2Uint
            | Self::Rg11B10Float
            | Self::Rgba8Uint
            | Self::Rgba8Snorm
            | Self::Rgba8Sint
            | Self::Rg16Float
            | Self::Rg16Unorm
            | Self::Rg16Uint
            | Self::Rg16Snorm
            | Self::Rg16Sint
            | Self::R32Float
            | Self::R32Uint
            | Self::R32Sint
            | Self::Rgb9E5Float => 4,
            Self::Rg8Uint
            | Self::Rg8Snorm
            | Self::Rg8Sint
            | Self::R16Float
            | Self::R16Unorm
            | Self::R16Uint
            | Self::R16Snorm
            | Self::R16Sint => 2,
            Self::R8Uint | Self::R8Snorm | Self::R8Sint => 1,
        }
    }

    pub const fn lacks_alpha(self) -> bool {
        !matches!(
            self,
            Self::Rgba32Float
                | Self::Rgba32Uint
                | Self::Rgba32Sint
                | Self::Rgba16Float
                | Self::Rgba16Unorm
                | Self::Rgba16Uint
                | Self::Rgba16Snorm
                | Self::Rgba16Sint
                | Self::Rgb10A2Unorm
                | Self::Rgb10A2Uint
                | Self::Rgba8Uint
                | Self::Rgba8Snorm
                | Self::Rgba8Sint
        )
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn normalized_16(bytes: [u8; 2], signed: bool) -> f32 {
    if signed {
        f32::from(i16::from_le_bytes(bytes).max(-32767)) / 32767.0
    } else {
        f32::from(u16::from_le_bytes(bytes)) / 65535.0
    }
}

#[cfg(test)]
#[test]
fn normalized_16_expansion_keeps_single_step_and_signed_endpoints() {
    assert_eq!(normalized_16(i16::MIN.to_le_bytes(), true), -1.0);
    assert_eq!(normalized_16(i16::MAX.to_le_bytes(), true), 1.0);
    assert_eq!(normalized_16(65535u16.to_le_bytes(), false), 1.0);
    assert!(normalized_16(32768u16.to_le_bytes(), false) > 0.5);
    assert!(normalized_16(32767u16.to_le_bytes(), false) < 0.5);
}
