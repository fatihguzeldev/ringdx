use super::{Result, image};
use crate::graphics::{Image, RenderError, TypedFormat as F};
use wgpu::{TextureFormat as W, TextureFormatFeatureFlags as Flags};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    format: W,
    upload: Upload,
}

#[derive(Clone, Copy)]
enum Upload {
    Raw,
    Rgb32 { alpha: [u8; 4] },
    Norm16 { signed: bool },
    Packed16(F),
}

impl Layout {
    pub(super) fn select(format: F, features: wgpu::Features) -> Option<Self> {
        let normalized_16 = features.contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        let (format, upload) = match format {
            format if format.packed16_channels().is_some() => {
                (W::Rgba32Float, Upload::Packed16(format))
            }
            F::Rgb32Float => (
                W::Rgba32Float,
                Upload::Rgb32 {
                    alpha: 1f32.to_le_bytes(),
                },
            ),
            F::Rgb32Uint => (
                W::Rgba32Uint,
                Upload::Rgb32 {
                    alpha: 1u32.to_le_bytes(),
                },
            ),
            F::Rgb32Sint => (
                W::Rgba32Sint,
                Upload::Rgb32 {
                    alpha: 1i32.to_le_bytes(),
                },
            ),
            F::Rgba16Unorm if !normalized_16 => (W::Rgba32Float, Upload::Norm16 { signed: false }),
            F::Rgba16Snorm if !normalized_16 => (W::Rgba32Float, Upload::Norm16 { signed: true }),
            F::Rg16Unorm if !normalized_16 => (W::Rg32Float, Upload::Norm16 { signed: false }),
            F::Rg16Snorm if !normalized_16 => (W::Rg32Float, Upload::Norm16 { signed: true }),
            F::R16Unorm if !normalized_16 => (W::R32Float, Upload::Norm16 { signed: false }),
            F::R16Snorm if !normalized_16 => (W::R32Float, Upload::Norm16 { signed: true }),
            _ => (raw_format(format)?, Upload::Raw),
        };
        features
            .contains(format.required_features())
            .then_some(Self { format, upload })
    }

    pub(super) fn raw_surface(format: F, features: wgpu::Features) -> Option<W> {
        let layout = Self::select(format, features)?;
        match layout.upload {
            Upload::Raw => Some(layout.format),
            Upload::Norm16 { .. } => Some(match layout.format {
                W::R32Float => W::R16Uint,
                W::Rg32Float => W::Rg16Uint,
                W::Rgba32Float => W::Rgba16Uint,
                _ => unreachable!("normalized 16-bit expansion uses floating-point textures"),
            }),
            _ => None,
        }
    }

    pub(super) fn resident_format(format: F, features: wgpu::Features) -> Option<W> {
        Self::color_attachment(format, features)
            .map(|(native, _)| native)
            .or_else(|| Self::raw_surface(format, features))
            .or_else(|| {
                Self::select(format, features)
                    .filter(|layout| layout.rgb32_alpha().is_some())
                    .map(Self::format)
            })
    }

    pub(super) fn normalized16_signed(self) -> Option<bool> {
        match self.upload {
            Upload::Norm16 { signed } => Some(signed),
            _ => None,
        }
    }

    pub(super) fn rgb32_alpha(self) -> Option<[u8; 4]> {
        match self.upload {
            Upload::Rgb32 { alpha } => Some(alpha),
            _ => None,
        }
    }

    pub(super) fn color_attachment(format: F, features: wgpu::Features) -> Option<(W, Flags)> {
        let layout = Self::select(format, features)?;
        let support = layout.format.guaranteed_format_features(features);
        if !matches!(layout.upload, Upload::Raw | Upload::Packed16(_))
            || !support
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        {
            return None;
        }
        Some((layout.format, support.flags))
    }

    pub(super) const fn format(self) -> W {
        self.format
    }

    pub(super) fn filterable(self, features: wgpu::Features) -> bool {
        self.format
            .guaranteed_format_features(features)
            .flags
            .contains(Flags::FILTERABLE)
    }

    pub(super) fn memory_bytes(self, source: &Image) -> u64 {
        let width = u64::from(source.width());
        let height = u64::from(source.height());
        let block = self.format.block_copy_size(None).unwrap();
        width * height * u64::from(block)
    }

    pub(super) fn upload(
        self,
        queue: &crate::webgpu::Queue,
        source: &Image,
        target: wgpu::TexelCopyTextureInfo<'_>,
    ) -> Result<u64> {
        source
            .try_read(|raw| {
                let width = source.width();
                let height = source.height();
                match self.upload {
                    Upload::Raw => {
                        image::write(queue, target, raw, source.pitch(), width, height);
                        Ok(self.memory_bytes(source))
                    }
                    upload => {
                        let block = self.format.block_copy_size(None).unwrap();
                        let pitch = width.checked_mul(block).ok_or(RenderError::OutOfMemory)?;
                        let length = (pitch as usize)
                            .checked_mul(height as usize)
                            .ok_or(RenderError::OutOfMemory)?;
                        let source_bytes = (width * source.format().bytes_per_pixel()) as usize;
                        let mut decoded = Vec::new();
                        decoded
                            .try_reserve_exact(length)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        for row in raw.chunks_exact(source.pitch() as usize) {
                            let row = &row[..source_bytes];
                            match upload {
                                Upload::Raw => unreachable!("raw upload returned before expansion"),
                                Upload::Rgb32 { alpha } => append_rgb32(row, alpha, &mut decoded),
                                Upload::Packed16(format) => {
                                    append_packed16(format, row, &mut decoded);
                                }
                                Upload::Norm16 { signed } => {
                                    for component in row.chunks_exact(2) {
                                        let value = crate::graphics::typed_format::normalized_16(
                                            *component.first_chunk().unwrap(),
                                            signed,
                                        );
                                        decoded.extend_from_slice(&value.to_le_bytes());
                                    }
                                }
                            }
                        }
                        image::write(queue, target, &decoded, pitch, width, height);
                        Ok(decoded.len() as u64)
                    }
                }
            })
            .map_err(|error| match error {
                crate::graphics::ImageError::OutOfMemory => RenderError::OutOfMemory,
                crate::graphics::ImageError::InvalidLayout => RenderError::InvalidCall,
                crate::graphics::ImageError::ReadbackRequired
                | crate::graphics::ImageError::Busy => RenderError::WouldBlock,
            })?
    }
}

pub(super) fn raw_format(format: F) -> Option<W> {
    Some(match format {
        F::Rgba32Float => W::Rgba32Float,
        F::Rgba32Uint => W::Rgba32Uint,
        F::Rgba32Sint => W::Rgba32Sint,
        F::Rgba16Float => W::Rgba16Float,
        F::Rgba16Unorm => W::Rgba16Unorm,
        F::Rgba16Uint => W::Rgba16Uint,
        F::Rgba16Snorm => W::Rgba16Snorm,
        F::Rgba16Sint => W::Rgba16Sint,
        F::Rg32Float => W::Rg32Float,
        F::Rg32Uint => W::Rg32Uint,
        F::Rg32Sint => W::Rg32Sint,
        F::Rgb10A2Unorm | F::Rgb10A2XrBias => W::Rgb10a2Unorm,
        F::Rgb10A2Uint => W::Rgb10a2Uint,
        F::Rg11B10Float => W::Rg11b10Ufloat,
        F::Rgba8Unorm => W::Rgba8Unorm,
        F::Rgba8Uint => W::Rgba8Uint,
        F::Rgba8Snorm => W::Rgba8Snorm,
        F::Rgba8Sint => W::Rgba8Sint,
        F::Rg16Float => W::Rg16Float,
        F::Rg16Unorm => W::Rg16Unorm,
        F::Rg16Uint => W::Rg16Uint,
        F::Rg16Snorm => W::Rg16Snorm,
        F::Rg16Sint => W::Rg16Sint,
        F::R32Float => W::R32Float,
        F::R32Uint => W::R32Uint,
        F::R32Sint => W::R32Sint,
        F::Rg8Unorm => W::Rg8Unorm,
        F::Rg8Uint => W::Rg8Uint,
        F::Rg8Snorm => W::Rg8Snorm,
        F::Rg8Sint => W::Rg8Sint,
        F::R16Float => W::R16Float,
        F::R16Unorm => W::R16Unorm,
        F::R16Uint => W::R16Uint,
        F::R16Snorm => W::R16Snorm,
        F::R16Sint => W::R16Sint,
        F::R8Unorm => W::R8Unorm,
        F::R8Uint => W::R8Uint,
        F::Bgra8Unorm | F::Bgrx8Unorm => W::Bgra8Unorm,
        F::R8Snorm => W::R8Snorm,
        F::R8Sint => W::R8Sint,
        F::Rgb9E5Float => W::Rgb9e5Ufloat,
        F::Rgb32Float
        | F::Rgb32Uint
        | F::Rgb32Sint
        | F::Bgr565Unorm
        | F::Bgra5551Unorm
        | F::Bgra4444Unorm => return None,
    })
}

pub(super) fn append_rgb32(row: &[u8], alpha: [u8; 4], decoded: &mut Vec<u8>) {
    for pixel in row.chunks_exact(12) {
        decoded.extend_from_slice(pixel);
        decoded.extend_from_slice(&alpha);
    }
}

pub(super) fn append_packed16(format: F, row: &[u8], decoded: &mut Vec<u8>) {
    for word in row.chunks_exact(2) {
        decoded.extend_from_slice(bytemuck::bytes_of(
            &format.decode_packed16(u16::from_le_bytes(word.try_into().unwrap())),
        ));
    }
}
