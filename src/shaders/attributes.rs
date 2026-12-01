use super::{AttributeFormat, ShaderError, ShaderVector};

impl AttributeFormat {
    /// Expand one checked little-endian element to a D3D input register.
    pub fn unpack(self, bytes: &[u8]) -> Result<ShaderVector, ShaderError> {
        use AttributeFormat::*;
        let src = bytes
            .get(..usize::from(self.bytes()))
            .ok_or_else(|| ShaderError::invalid(0, "short vertex attribute"))?;
        let mut value = [0., 0., 0., 1.];
        for (i, x) in value[..self.components()].iter_mut().enumerate() {
            let word = || u16::from_le_bytes(src[2 * i..2 * i + 2].try_into().unwrap());
            *x = match self {
                Float1 | Float2 | Float3 | Float4 => {
                    f32::from_le_bytes(src[4 * i..4 * i + 4].try_into().unwrap())
                }
                Ubyte4 => f32::from(src[i]),
                Ubyte4N => f32::from(src[i]) / 255.,
                D3dColor => f32::from(src[[2, 1, 0, 3][i]]) / 255.,
                Short2 | Short4 => f32::from(word() as i16),
                Ushort2N | Ushort4N => f32::from(word()) / 65535.,
                Short2N | Short4N => (f32::from(word() as i16) / 32767.).max(-1.),
                Float16Two | Float16Four => half::f16::from_bits(word()).to_f32(),
                Udec3 | Dec3N => {
                    let data = u32::from_le_bytes(src.try_into().unwrap());
                    let lane = (data >> (i * 10)) & 1023;
                    if self == Udec3 {
                        lane as f32
                    } else {
                        ((if lane & 512 != 0 {
                            lane as i32 - 1024
                        } else {
                            lane as i32
                        }) as f32
                            / 511.)
                            .max(-1.)
                    }
                }
            }
        }
        Ok(value)
    }
    /// Update written lanes only, preserving padding and all unselected bits.
    pub fn pack(self, bytes: &mut [u8], value: ShaderVector, lanes: u8) -> Result<(), ShaderError> {
        use AttributeFormat::*;
        let dst = bytes
            .get_mut(..usize::from(self.bytes()))
            .ok_or_else(|| ShaderError::invalid(0, "short vertex destination"))?;
        for (i, &x) in value[..self.components()].iter().enumerate() {
            if lanes & (1 << i) == 0 {
                continue;
            }
            match self {
                Float1 | Float2 | Float3 | Float4 => {
                    dst[4 * i..4 * i + 4].copy_from_slice(&x.to_le_bytes())
                }
                D3dColor | Ubyte4N => {
                    let slot = if self == D3dColor { [2, 1, 0, 3][i] } else { i };
                    dst[slot] = (x.clamp(0., 1.) * 255.).round() as u8;
                }
                Ubyte4 => dst[i] = x.round() as u8,
                Udec3 | Dec3N => {
                    let raw = if self == Udec3 {
                        x.clamp(0., 1023.).round() as u32
                    } else {
                        (x.clamp(-1., 1.) * 511.).round() as i32 as u32
                    };
                    let shift = 10 * i;
                    let prev = u32::from_le_bytes(dst[..4].try_into().unwrap());
                    dst[..4].copy_from_slice(
                        &((prev & !(1023 << shift)) | ((raw & 1023) << shift)).to_le_bytes(),
                    );
                }
                _ => {
                    let encoded = match self {
                        Short2 | Short4 => x.round() as i16 as u16,
                        Short2N | Short4N => (x.clamp(-1., 1.) * 32767.).round() as i16 as u16,
                        Ushort2N | Ushort4N => (x.clamp(0., 1.) * 65535.).round() as u16,
                        Float16Two | Float16Four => half::f16::from_f32(x).to_bits(),
                        _ => unreachable!(),
                    };
                    dst[2 * i..2 * i + 2].copy_from_slice(&encoded.to_le_bytes())
                }
            }
        }
        Ok(())
    }
}
