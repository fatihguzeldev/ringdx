use crate::shaders::dxbc::ComponentType;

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
    Bgr565Unorm = 85,
    Bgra5551Unorm = 86,
    Bgra4444Unorm = 115,
}

impl TypedFormat {
    pub(crate) const BUFFER_VIEWS: &[(Self, ComponentType, u32)] = {
        use ComponentType::*;
        use TypedFormat::*;
        &[
            (R32Float, Float, 4),
            (Rg32Float, Float, 4),
            (Rgb32Float, Float, 4),
            (Rgba32Float, Float, 4),
            (R32Uint, Uint, 4),
            (Rg32Uint, Uint, 4),
            (Rgb32Uint, Uint, 4),
            (Rgba32Uint, Uint, 4),
            (R32Sint, Sint, 4),
            (Rg32Sint, Sint, 4),
            (Rgb32Sint, Sint, 4),
            (Rgba32Sint, Sint, 4),
            (R16Float, Float, 2),
            (Rg16Float, Float, 2),
            (Rgba16Float, Float, 2),
            (R16Uint, Uint, 2),
            (Rg16Uint, Uint, 2),
            (Rgba16Uint, Uint, 2),
            (R16Sint, Sint, 2),
            (Rg16Sint, Sint, 2),
            (Rgba16Sint, Sint, 2),
            (R8Uint, Uint, 1),
            (Rg8Uint, Uint, 1),
            (Rgba8Uint, Uint, 1),
            (R8Sint, Sint, 1),
            (Rg8Sint, Sint, 1),
            (Rgba8Sint, Sint, 1),
        ]
    };

    pub(crate) fn buffer_view(self) -> Option<(ComponentType, u32)> {
        Self::BUFFER_VIEWS
            .iter()
            .find_map(|&(format, component, lane_bytes)| {
                (self == format).then_some((component, lane_bytes))
            })
    }

    pub(crate) const fn is_rgb32(self) -> bool {
        matches!(self, Self::Rgb32Float | Self::Rgb32Uint | Self::Rgb32Sint)
    }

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
            | Self::R16Sint
            | Self::Bgr565Unorm
            | Self::Bgra5551Unorm
            | Self::Bgra4444Unorm => 2,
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
                | Self::Bgra5551Unorm
                | Self::Bgra4444Unorm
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

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn integer_rtv_clear(value: f32, signed: bool) -> f64 {
    let rounded = value.round_ties_even();
    if !signed {
        return f64::from(rounded as u32);
    }
    let mut integer = rounded as i32;
    if value < -(1 << 24) as f32 && value > i32::MIN as f32 {
        // D3D11 fills integer bits below a negative clear value's significand with ones.
        let exponent = ((value.to_bits() >> 23) & 0xff) - (127 + 23);
        integer |= (1i32 << exponent) - 1;
    }
    f64::from(integer)
}

#[cfg(test)]
#[test]
fn integer_rtv_clears_preserve_ties_limits_and_low_bits() {
    for (source, signed, expected) in [
        (1.5, false, 2.0),
        (2.5, false, 2.0),
        (-3.5, true, -4.0),
        (-4.5, true, -4.0),
        (f32::NAN, true, 0.0),
        (-100.0, false, 0.0),
        (f32::INFINITY, false, f64::from(u32::MAX)),
        (f32::NEG_INFINITY, true, f64::from(i32::MIN)),
        (33_554_432.0, false, 33_554_432.0),
        (-33_554_432.0, true, -33_554_429.0),
    ] {
        assert_eq!(integer_rtv_clear(source, signed), expected);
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

#[cfg(any(target_arch = "wasm32", test))]
impl TypedFormat {
    pub(crate) fn packed16_channels(self) -> Option<[u32; 4]> {
        match self {
            Self::Bgr565Unorm => Some([5, 6, 5, 0]),
            Self::Bgra5551Unorm => Some([5, 5, 5, 1]),
            Self::Bgra4444Unorm => Some([4; 4]),
            _ => None,
        }
    }

    pub(crate) fn decode_packed16(self, word: u16) -> [f32; 4] {
        let widths = self.packed16_channels().unwrap();
        let mut color = [0., 0., 0., 1.];
        let mut offset = 0;
        for lane in [2, 1, 0, 3] {
            let width = widths[lane];
            if width != 0 {
                let maximum = (1u16 << width) - 1;
                color[lane] = f32::from((word >> offset) & maximum) / f32::from(maximum);
            }
            offset += width;
        }
        color
    }

    pub(crate) fn encode_packed16(self, color: [f32; 4]) -> u16 {
        let widths = self.packed16_channels().unwrap();
        let mut word = 0;
        let mut offset = 0;
        for lane in [2, 1, 0, 3] {
            let width = widths[lane];
            if width != 0 {
                let maximum = (1u16 << width) - 1;
                let value = f64::from(color[lane].clamp(0., 1.)) * f64::from(maximum);
                word |= (value.round_ties_even() as u16) << offset;
            }
            offset += width;
        }
        word
    }
}

#[cfg(test)]
mod tests {
    use super::TypedFormat;

    #[test]
    fn packed_colors_round_trip_without_changing_bits() {
        for format in [
            TypedFormat::Bgr565Unorm,
            TypedFormat::Bgra5551Unorm,
            TypedFormat::Bgra4444Unorm,
        ] {
            for word in 0..=u16::MAX {
                assert_eq!(format.encode_packed16(format.decode_packed16(word)), word);
            }
        }
    }
}
