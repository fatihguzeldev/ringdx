use super::{Renderer, Result, image};
use crate::graphics::{Image, PixelFormat, Rect, RenderError};

impl Renderer {
    /// Copy native-format color pixels in command order, including overlapping aliases.
    pub fn copy_rect(
        &mut self,
        source: &Image,
        region: Rect,
        dest: &Image,
        x: u32,
        y: u32,
    ) -> Result<()> {
        if source.format() != dest.format()
            || !matches!(
                source.format(),
                PixelFormat::Rgb555
                    | PixelFormat::Rgb565
                    | PixelFormat::Bgr24
                    | PixelFormat::Xrgb8888
                    | PixelFormat::Argb8888
            )
        {
            return Err(RenderError::Unsupported);
        }
        let width = region
            .right
            .checked_sub(region.left)
            .ok_or(RenderError::InvalidCall)?;
        let height = region
            .bottom
            .checked_sub(region.top)
            .ok_or(RenderError::InvalidCall)?;
        if width == 0
            || height == 0
            || region.right > source.width()
            || region.bottom > source.height()
            || x.checked_add(width).is_none_or(|n| n > dest.width())
            || y.checked_add(height).is_none_or(|n| n > dest.height())
        {
            return Err(RenderError::InvalidCall);
        }
        let src = self.gpu(source)?;
        let dst = self.gpu(dest)?;
        self.flush()?;
        let mut input = src.texture.as_image_copy();
        input.origin = wgpu::Origin3d {
            x: region.left,
            y: region.top,
            z: 0,
        };
        let mut output = dst.texture.as_image_copy();
        output.origin = wgpu::Origin3d { x, y, z: 0 };
        let extent = image::extent(width, height);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if source.id() == dest.id() {
            if region.left == x && region.top == y {
                return Ok(());
            }
            // WebGPU forbids a copy between two regions of the same texture subresource.
            let scratch = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("overlapping surface copy"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: image::COLOR,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            encoder.copy_texture_to_texture(input, scratch.as_image_copy(), extent);
            encoder.copy_texture_to_texture(scratch.as_image_copy(), output, extent);
        } else {
            encoder.copy_texture_to_texture(input, output, extent);
        }
        let command = encoder.finish();
        dest.copy_unused_bits(source, region, x, y)
            .map_err(|_| RenderError::WouldBlock)?;
        self.queue.submit([command]);
        self.mark(dest);
        Ok(())
    }
}
