use crate::shaders::VertexFormat::{self, *};
use half::f16;

pub(super) fn component_mask(format: VertexFormat) -> u8 {
    match format {
        Float1 => 1,
        Float2 | Short2 | Short2N | UShort2N | Float16x2 => 3,
        Float3 | UDec3 | Dec3N => 7,
        _ => 15,
    }
}

pub(super) fn attribute(format: VertexFormat, bytes: &[u8]) -> [f32; 4] {
    let mut result = [0., 0., 0., 1.];
    for (i, v) in result.iter_mut().enumerate() {
        if component_mask(format) & (1 << i) == 0 {
            continue;
        }
        let word = || u16::from_le_bytes(bytes[2 * i..2 * i + 2].try_into().unwrap());
        *v = match format {
            Float1 | Float2 | Float3 | Float4 => {
                f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
            }
            Color => f32::from(bytes[[2, 1, 0, 3][i]]) / 255.,
            UByte4 => f32::from(bytes[i]),
            UByte4N => f32::from(bytes[i]) / 255.,
            Short2 | Short4 => f32::from(word() as i16),
            Short2N | Short4N => (f32::from(word() as i16) / 32767.).max(-1.),
            UShort2N | UShort4N => f32::from(word()) / 65535.,
            Float16x2 | Float16x4 => f16::from_bits(word()).to_f32(),
            UDec3 | Dec3N => {
                let packed = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                let field = (packed >> (10 * i)) & 1023;
                if format == UDec3 {
                    field as f32
                } else {
                    (((field << 22) as i32 >> 22) as f32 / 511.).max(-1.)
                }
            }
        }
    }
    result
}

pub(super) fn write_attribute(format: VertexFormat, bytes: &mut [u8], value: [f32; 4], mask: u8) {
    for (i, v) in value.into_iter().enumerate() {
        if component_mask(format) & mask & (1 << i) == 0 {
            continue;
        }
        match format {
            Float1 | Float2 | Float3 | Float4 => {
                bytes[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes())
            }
            Color => bytes[[2, 1, 0, 3][i]] = (v.clamp(0., 1.) * 255.).round() as u8,
            UByte4 => bytes[i] = v.round() as u8,
            UByte4N => bytes[i] = (v.clamp(0., 1.) * 255.).round() as u8,
            UDec3 | Dec3N => {
                let field = if format == UDec3 {
                    v.clamp(0., 1023.).round() as u32
                } else {
                    ((v.clamp(-1., 1.) * 511.).round() as i32 as u32) & 1023
                };
                let packed = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                bytes[..4].copy_from_slice(
                    &((packed & !(1023 << (10 * i))) | field << (10 * i)).to_le_bytes(),
                );
            }
            _ => {
                let word = match format {
                    Short2 | Short4 => v.round() as i16 as u16,
                    Short2N | Short4N => (v.clamp(-1., 1.) * 32767.).round() as i16 as u16,
                    UShort2N | UShort4N => (v.clamp(0., 1.) * 65535.).round() as u16,
                    Float16x2 | Float16x4 => f16::from_f32(v).to_bits(),
                    _ => unreachable!(),
                };
                bytes[2 * i..2 * i + 2].copy_from_slice(&word.to_le_bytes());
            }
        }
    }
}
