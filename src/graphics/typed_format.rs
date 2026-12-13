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
    Rgba8Unorm = 28,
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
    Rg8Unorm = 49,
    Rg8Uint = 50,
    Rg8Snorm = 51,
    Rg8Sint = 52,
    R16Float = 54,
    R16Unorm = 56,
    R16Uint = 57,
    R16Snorm = 58,
    R16Sint = 59,
    R8Unorm = 61,
    R8Uint = 62,
    R8Snorm = 63,
    R8Sint = 64,
    Rgb9E5Float = 67,
    Bgr565Unorm = 85,
    Bgra5551Unorm = 86,
    Bgra8Unorm = 87,
    Bgrx8Unorm = 88,
    Rgb10A2XrBias = 89,
    Bgra4444Unorm = 115,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum BufferEncoding {
    Scalar = 0,
    Unorm = 1,
    Snorm = 2,
    PackedUnorm = 3,
    PackedUint = 4,
    PackedFloat = 5,
    BgraUnorm = 6,
}

#[derive(Clone, Copy)]
pub(crate) struct BufferTexel {
    pub(crate) component: ComponentType,
    pub(crate) lane_bytes: u32,
    pub(crate) lanes: u32,
    pub(crate) encoding: BufferEncoding,
}

impl BufferTexel {
    pub(crate) fn buffer_layout(self, stride: u32) -> u32 {
        stride | self.lane_bytes << 7 | (self.encoding as u32) << 10
    }

    pub(crate) fn writable(self) -> bool {
        match self.encoding {
            BufferEncoding::BgraUnorm => false,
            BufferEncoding::Scalar if self.lane_bytes == 4 => self.lanes != 3,
            _ => true,
        }
    }

    // D3D12_CLEAR_DATA retains each channel's low bits. Extend signed
    // channels back to 32 bits before hardware or software raster clamping.
    pub(crate) fn integer_clear_channels(self, channels: [u32; 4]) -> [u32; 4] {
        if self.encoding == BufferEncoding::PackedUint {
            return std::array::from_fn(|i| channels[i] & if i == 3 { 3 } else { 1023 });
        }
        let shift = 32 - self.lane_bytes * 8;
        if self.component == ComponentType::Sint {
            channels.map(|v| ((v << shift) as i32 >> shift) as u32)
        } else {
            channels.map(|v| v & (u32::MAX >> shift))
        }
    }

    pub(crate) fn clear_pattern(self, values: [u32; 4], convert_float: bool) -> ([u32; 4], usize) {
        let values = if self.encoding == BufferEncoding::BgraUnorm {
            [
                values[2],
                values[1],
                values[0],
                if self.lanes == 4 {
                    values[3]
                } else {
                    1.0f32.to_bits()
                },
            ]
        } else {
            values
        };
        let widths = match self.encoding {
            BufferEncoding::BgraUnorm => [8; 4],
            BufferEncoding::PackedUnorm | BufferEncoding::PackedUint => [10, 10, 10, 2],
            BufferEncoding::PackedFloat => [11, 11, 10, 0],
            _ => std::array::from_fn(|lane| {
                if (lane as u32) < self.lanes {
                    self.lane_bytes * 8
                } else {
                    0
                }
            }),
        };
        let mut words = [0; 4];
        let mut offset = 0;
        for (source, width) in values
            .into_iter()
            .zip(widths)
            .filter(|&(_, width)| width != 0)
        {
            let mask = u32::MAX >> (32 - width);
            let channel = if convert_float {
                self.encode_clear_float(source, width)
            } else {
                source
            };
            words[offset / 32] |= (channel & mask) << (offset % 32);
            offset += width as usize;
        }
        // Narrow texels repeat to one word. Their byte alignment follows the
        // element stride even when the view starts partway through a word.
        if offset < 32 {
            words[0] *= u32::MAX / ((1u32 << offset) - 1);
        }
        (words, offset.div_ceil(32))
    }

    fn encode_clear_float(self, source: u32, width: u32) -> u32 {
        let float = f32::from_bits(source);
        let mask = u32::MAX >> (32 - width);
        match self.component {
            ComponentType::Uint => return (float.round_ties_even() as u32).min(mask),
            ComponentType::Sint => {
                let maximum = (mask >> 1) as i32;
                return ((float.round_ties_even() as i32).clamp(-maximum - 1, maximum)) as u32;
            }
            ComponentType::Float => {}
        }
        match self.encoding {
            BufferEncoding::Scalar => {
                if width == 32 {
                    source
                } else {
                    encode_mini_float(source, 10, true)
                }
            }
            BufferEncoding::PackedFloat => encode_mini_float(source, width - 5, false),
            BufferEncoding::Snorm => {
                let magnitude = encode_unorm(float.abs(), (1 << (width - 1)) - 1);
                if float < 0.0 {
                    magnitude.wrapping_neg()
                } else {
                    magnitude
                }
            }
            _ => encode_unorm(float, (1 << width) - 1),
        }
    }
}

fn encode_unorm(value: f32, maximum: u32) -> u32 {
    (f64::from(value.clamp(0.0, 1.0)) * f64::from(maximum)).round_ties_even() as u32
}

fn encode_mini_float(bits: u32, fraction: u32, signed: bool) -> u32 {
    let mantissa = bits & 0x7f_ffff;
    let exponent = (bits >> 23) & 255;
    let negative = bits >> 31;
    if !signed && negative != 0 && (exponent != 255 || mantissa == 0) {
        return 0;
    }
    let sign = if signed {
        negative << (5 + fraction)
    } else {
        0
    };
    let infinity = 31 << fraction;
    if exponent == 255 {
        return sign | infinity | (u32::from(mantissa != 0) << (fraction - 1));
    }
    let mut shift = 23 - fraction;
    let (base, significand) = if exponent < 113 {
        shift += 113 - exponent;
        (0, mantissa | 0x80_0000)
    } else if exponent <= 142 {
        ((exponent - 112) << fraction, mantissa)
    } else {
        return sign | (infinity - 1);
    };
    if shift > 24 {
        return sign;
    }
    let mut encoded = base + (significand >> shift);
    if !signed {
        let halfway = 1 << (shift - 1);
        let remainder = significand & ((halfway * 2) - 1);
        encoded += u32::from(remainder > halfway || (remainder == halfway && encoded & 1 != 0));
    }
    sign | encoded.min(infinity - 1)
}

impl TypedFormat {
    pub(crate) const BUFFER_VIEWS: &[(Self, ComponentType, u32, BufferEncoding)] = {
        use BufferEncoding::*;
        use ComponentType::*;
        use TypedFormat::*;
        &[
            (R32Float, Float, 4, Scalar),
            (Rg32Float, Float, 4, Scalar),
            (Rgb32Float, Float, 4, Scalar),
            (Rgba32Float, Float, 4, Scalar),
            (R32Uint, Uint, 4, Scalar),
            (Rg32Uint, Uint, 4, Scalar),
            (Rgb32Uint, Uint, 4, Scalar),
            (Rgba32Uint, Uint, 4, Scalar),
            (R32Sint, Sint, 4, Scalar),
            (Rg32Sint, Sint, 4, Scalar),
            (Rgb32Sint, Sint, 4, Scalar),
            (Rgba32Sint, Sint, 4, Scalar),
            (R16Float, Float, 2, Scalar),
            (Rg16Float, Float, 2, Scalar),
            (Rgba16Float, Float, 2, Scalar),
            (R16Uint, Uint, 2, Scalar),
            (Rg16Uint, Uint, 2, Scalar),
            (Rgba16Uint, Uint, 2, Scalar),
            (R16Sint, Sint, 2, Scalar),
            (Rg16Sint, Sint, 2, Scalar),
            (Rgba16Sint, Sint, 2, Scalar),
            (R8Uint, Uint, 1, Scalar),
            (Rg8Uint, Uint, 1, Scalar),
            (Rgba8Uint, Uint, 1, Scalar),
            (R8Sint, Sint, 1, Scalar),
            (Rg8Sint, Sint, 1, Scalar),
            (Rgba8Sint, Sint, 1, Scalar),
            (R8Unorm, Float, 1, Unorm),
            (Rg8Unorm, Float, 1, Unorm),
            (Rgba8Unorm, Float, 1, Unorm),
            (R8Snorm, Float, 1, Snorm),
            (Rg8Snorm, Float, 1, Snorm),
            (Rgba8Snorm, Float, 1, Snorm),
            (R16Unorm, Float, 2, Unorm),
            (Rg16Unorm, Float, 2, Unorm),
            (Rgba16Unorm, Float, 2, Unorm),
            (R16Snorm, Float, 2, Snorm),
            (Rg16Snorm, Float, 2, Snorm),
            (Rgba16Snorm, Float, 2, Snorm),
            (Rgb10A2Unorm, Float, 0, PackedUnorm),
            (Rgb10A2Uint, Uint, 0, PackedUint),
            (Rg11B10Float, Float, 0, PackedFloat),
            (Bgra8Unorm, Float, 1, BgraUnorm),
            (Bgrx8Unorm, Float, 1, BgraUnorm),
        ]
    };

    pub(crate) fn buffer_view(self) -> Option<BufferTexel> {
        let &(_, component, lane_bytes, encoding) = Self::BUFFER_VIEWS
            .iter()
            .find(|&&(format, ..)| format == self)?;
        let lanes = match self {
            Self::Rgb10A2Unorm | Self::Rgb10A2Uint => 4,
            Self::Rg11B10Float | Self::Bgrx8Unorm => 3,
            _ => self.bytes_per_pixel() / lane_bytes,
        };
        Some(BufferTexel {
            component,
            lane_bytes,
            lanes,
            encoding,
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) const fn is_rgb32(self) -> bool {
        matches!(self, Self::Rgb32Float | Self::Rgb32Uint | Self::Rgb32Sint)
    }

    pub(crate) const fn displayable(self) -> bool {
        matches!(
            self,
            Self::Rgba16Float | Self::Rgb10A2Unorm | Self::Rgb10A2XrBias
        )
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
            | Self::Rgb10A2XrBias
            | Self::Rg11B10Float
            | Self::Rgba8Unorm
            | Self::Bgra8Unorm
            | Self::Bgrx8Unorm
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
            Self::Rg8Unorm
            | Self::Rg8Uint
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
            Self::R8Unorm | Self::R8Uint | Self::R8Snorm | Self::R8Sint => 1,
        }
    }

    /// Canonical format for sampler borders and present channels.
    pub(crate) const fn sampling_layout(self) -> (Self, u8) {
        use TypedFormat::*;
        match self {
            R8Unorm => (Rgba8Unorm, 1),
            Rg8Unorm => (Rgba8Unorm, 3),
            R8Snorm => (Rgba8Snorm, 1),
            Rg8Snorm => (Rgba8Snorm, 3),
            R8Uint => (Rgba8Uint, 1),
            Rg8Uint => (Rgba8Uint, 3),
            R8Sint => (Rgba8Sint, 1),
            Rg8Sint => (Rgba8Sint, 3),
            R16Unorm => (Rgba16Unorm, 1),
            Rg16Unorm => (Rgba16Unorm, 3),
            R16Snorm => (Rgba16Snorm, 1),
            Rg16Snorm => (Rgba16Snorm, 3),
            R16Float => (Rgba16Float, 1),
            Rg16Float => (Rgba16Float, 3),
            R16Uint => (Rgba16Uint, 1),
            Rg16Uint => (Rgba16Uint, 3),
            R16Sint => (Rgba16Sint, 1),
            Rg16Sint => (Rgba16Sint, 3),
            R32Float => (Rgba32Float, 1),
            Rg32Float => (Rgba32Float, 3),
            Rgb32Float => (Rgba32Float, 7),
            R32Uint => (Rgba32Uint, 1),
            Rg32Uint => (Rgba32Uint, 3),
            Rgb32Uint => (Rgba32Uint, 7),
            R32Sint => (Rgba32Sint, 1),
            Rg32Sint => (Rgba32Sint, 3),
            Rgb32Sint => (Rgba32Sint, 7),
            Bgr565Unorm | Bgrx8Unorm => (Rgba8Unorm, 7),
            Rgb10A2Unorm | Bgra5551Unorm | Bgra4444Unorm | Bgra8Unorm => (Rgba8Unorm, 15),
            Rg11B10Float | Rgb9E5Float => (self, 7),
            _ => (self, 15),
        }
    }

    pub const fn lacks_alpha(self) -> bool {
        self.sampling_layout().1 & 8 == 0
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

impl TypedFormat {
    pub(crate) fn packed16_channels(self) -> Option<[u32; 4]> {
        match self {
            Self::Bgr565Unorm => Some([5, 6, 5, 0]),
            Self::Bgra5551Unorm => Some([5, 5, 5, 1]),
            Self::Bgra4444Unorm => Some([4; 4]),
            _ => None,
        }
    }

    #[cfg(any(target_arch = "wasm32", test))]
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
