use super::{CompressedFormat as Format, ImageError};

#[derive(Clone, Copy)]
pub(crate) enum DecodedFormat {
    R8,
    Rg8,
    Rgba8,
    R16Float,
    Rg16Float,
    Rgba16Float,
}

impl Format {
    pub(crate) const fn decoded(self) -> DecodedFormat {
        match self {
            Self::Bc4Unorm => DecodedFormat::R8,
            Self::Bc4Snorm => DecodedFormat::R16Float,
            Self::Bc5Unorm => DecodedFormat::Rg8,
            Self::Bc5Snorm => DecodedFormat::Rg16Float,
            Self::Bc6hUf16 | Self::Bc6hSf16 => DecodedFormat::Rgba16Float,
            _ => DecodedFormat::Rgba8,
        }
    }

    pub(crate) fn decode(
        self,
        source: &[u8],
        pitch: usize,
        width: usize,
        height: usize,
    ) -> Result<(Vec<u8>, usize), ImageError> {
        let block_bytes = self.block_bytes() as usize;
        let columns = width.div_ceil(4);
        let rows = height.div_ceil(4);
        let required = rows
            .checked_sub(1)
            .and_then(|rows| rows.checked_mul(pitch))
            .and_then(|last| last.checked_add(columns * block_bytes))
            .ok_or(ImageError::InvalidLayout)?;
        if columns == 0 || pitch < columns * block_bytes || source.len() < required {
            return Err(ImageError::InvalidLayout);
        }
        let bpp = self.decoded().bytes_per_pixel();
        let output_pitch = width.checked_mul(bpp).ok_or(ImageError::InvalidLayout)?;
        let length = output_pitch
            .checked_mul(height)
            .ok_or(ImageError::InvalidLayout)?;
        let mut output = Vec::new();
        output
            .try_reserve_exact(length)
            .map_err(|_| ImageError::OutOfMemory)?;
        output.resize(length, 0);
        let mut block = [0u8; 16 * 8];
        for by in 0..rows {
            for bx in 0..columns {
                let start = by * pitch + bx * block_bytes;
                self.decode_block(&source[start..start + block_bytes], &mut block);
                let used = (width - bx * 4).min(4) * bpp;
                for line in 0..(height - by * 4).min(4) {
                    let dest = (by * 4 + line) * output_pitch + bx * 4 * bpp;
                    let from = line * 4 * bpp;
                    output[dest..dest + used].copy_from_slice(&block[from..from + used]);
                }
            }
        }
        Ok((output, output_pitch))
    }

    fn decode_block(self, source: &[u8], dest: &mut [u8; 128]) {
        match self {
            Self::Bc1Unorm | Self::Bc1UnormSrgb => bcdec_rs::bc1(source, dest, 16),
            Self::Bc2Unorm | Self::Bc2UnormSrgb => bcdec_rs::bc2(source, dest, 16),
            Self::Bc3Unorm | Self::Bc3UnormSrgb => bcdec_rs::bc3(source, dest, 16),
            Self::Bc4Unorm => bcdec_rs::bc4(source, dest, 4, false),
            Self::Bc5Unorm => bcdec_rs::bc5(source, dest, 8, false),
            Self::Bc4Snorm | Self::Bc5Snorm => {
                let mut values = [0.0; 32];
                let count = if self == Self::Bc4Snorm {
                    bcdec_rs::bc4_float(source, &mut values, 4, true);
                    16
                } else {
                    bcdec_rs::bc5_float(source, &mut values, 8, true);
                    32
                };
                for (value, bytes) in values[..count].iter().zip(dest.chunks_exact_mut(2)) {
                    bytes.copy_from_slice(&half::f16::from_f32(*value).to_bits().to_le_bytes());
                }
            }
            Self::Bc6hUf16 | Self::Bc6hSf16 => {
                let mut values = [0u16; 48];
                bcdec_rs::bc6h_half(source, &mut values, 12, self == Self::Bc6hSf16);
                for (rgb, dest) in values.chunks_exact(3).zip(dest.chunks_exact_mut(8)) {
                    for (value, bytes) in rgb
                        .iter()
                        .copied()
                        .chain([0x3c00])
                        .zip(dest.chunks_exact_mut(2))
                    {
                        bytes.copy_from_slice(&value.to_le_bytes());
                    }
                }
            }
            Self::Bc7Unorm | Self::Bc7UnormSrgb => bcdec_rs::bc7(source, dest, 16),
        }
    }
}

impl DecodedFormat {
    pub(crate) const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::R8 => 1,
            Self::Rg8 | Self::R16Float => 2,
            Self::Rgba8 | Self::Rg16Float => 4,
            Self::Rgba16Float => 8,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bc1_edge_mip_decodes_only_its_logical_texels() {
        // RGB565 endpoints are pure red and blue. Index zero selects endpoint zero.
        let red = [0x00, 0xf8, 0x1f, 0x00, 0, 0, 0, 0];
        let (bytes, pitch) = Format::Bc1Unorm.decode(&red, 8, 2, 1).unwrap();
        assert_eq!(pitch, 8);
        assert_eq!(bytes, [255, 0, 0, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn bc5_signed_endpoints_keep_their_sign_and_channel_order() {
        // Index zero selects -127 in red and +127 in green.
        let block = [0x81, 127, 0, 0, 0, 0, 0, 0, 127, 0x81, 0, 0, 0, 0, 0, 0];
        let (bytes, pitch) = Format::Bc5Snorm.decode(&block, 16, 1, 1).unwrap();
        assert_eq!(pitch, 4);
        assert_eq!(bytes, [0x00, 0xbc, 0x00, 0x3c]);
    }

    #[test]
    fn bc6h_reserved_modes_return_black_rgb_and_one_alpha() {
        let block = [0x13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let (bytes, pitch) = Format::Bc6hSf16.decode(&block, 16, 1, 1).unwrap();
        assert_eq!(pitch, 8);
        assert_eq!(bytes, [0, 0, 0, 0, 0, 0, 0, 0x3c]);
    }
}
