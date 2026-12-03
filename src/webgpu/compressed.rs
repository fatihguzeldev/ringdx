use super::{Result, image};
use crate::graphics::{
    CompressedFormat as Format, Image, ImageError, RenderError, compressed_decode::DecodedFormat,
};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    format: Format,
    native: bool,
}

impl Layout {
    pub(super) const fn decoded(format: Format) -> Self {
        Self {
            format,
            native: false,
        }
    }

    pub(super) fn select(
        format: Format,
        features: wgpu::Features,
        dimension: wgpu::TextureDimension,
        width: u32,
        height: u32,
    ) -> Self {
        let native = features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
            && (dimension != wgpu::TextureDimension::D3
                || features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC_SLICED_3D))
            && width.is_multiple_of(4)
            && height.is_multiple_of(4);
        Self { format, native }
    }

    pub(super) const fn format(self) -> wgpu::TextureFormat {
        use wgpu::TextureFormat as W;
        if self.native {
            match self.format {
                Format::Bc1Unorm => W::Bc1RgbaUnorm,
                Format::Bc1UnormSrgb => W::Bc1RgbaUnormSrgb,
                Format::Bc2Unorm => W::Bc2RgbaUnorm,
                Format::Bc2UnormSrgb => W::Bc2RgbaUnormSrgb,
                Format::Bc3Unorm => W::Bc3RgbaUnorm,
                Format::Bc3UnormSrgb => W::Bc3RgbaUnormSrgb,
                Format::Bc4Unorm => W::Bc4RUnorm,
                Format::Bc4Snorm => W::Bc4RSnorm,
                Format::Bc5Unorm => W::Bc5RgUnorm,
                Format::Bc5Snorm => W::Bc5RgSnorm,
                Format::Bc6hUf16 => W::Bc6hRgbUfloat,
                Format::Bc6hSf16 => W::Bc6hRgbFloat,
                Format::Bc7Unorm => W::Bc7RgbaUnorm,
                Format::Bc7UnormSrgb => W::Bc7RgbaUnormSrgb,
            }
        } else {
            match self.format.decoded() {
                DecodedFormat::R8 => W::R8Unorm,
                DecodedFormat::Rg8 => W::Rg8Unorm,
                DecodedFormat::Rgba8 if self.format.is_srgb() => W::Rgba8UnormSrgb,
                DecodedFormat::Rgba8 => W::Rgba8Unorm,
                DecodedFormat::R16Float => W::R16Float,
                DecodedFormat::Rg16Float => W::Rg16Float,
                DecodedFormat::Rgba16Float => W::Rgba16Float,
            }
        }
    }

    pub(super) fn memory_bytes(self, source: &Image) -> u64 {
        let width = u64::from(source.width());
        let height = u64::from(source.height());
        if self.native {
            width.div_ceil(4) * height.div_ceil(4) * u64::from(self.format.block_bytes())
        } else {
            width * height * self.format.decoded().bytes_per_pixel() as u64
        }
    }

    pub(super) fn upload(
        self,
        queue: &crate::webgpu::Queue,
        source: &Image,
        target: wgpu::TexelCopyTextureInfo<'_>,
    ) -> Result<u64> {
        let readable = source
            .try_read(|raw| {
                let width = source.width();
                let height = source.height();
                if self.native {
                    image::write(
                        queue,
                        target,
                        raw,
                        source.pitch(),
                        width.next_multiple_of(4),
                        height.next_multiple_of(4),
                    );
                    Ok(self.memory_bytes(source))
                } else {
                    let (decoded, pitch) = self.format.decode(
                        raw,
                        source.pitch() as usize,
                        width as usize,
                        height as usize,
                    )?;
                    image::write(queue, target, &decoded, pitch as u32, width, height);
                    Ok(decoded.len() as u64)
                }
            })
            .map_err(map_error)?;
        readable.map_err(map_error)
    }
}

fn map_error(error: ImageError) -> RenderError {
    match error {
        ImageError::OutOfMemory => RenderError::OutOfMemory,
        ImageError::InvalidLayout => RenderError::InvalidCall,
        ImageError::ReadbackRequired | ImageError::Busy => RenderError::WouldBlock,
    }
}
