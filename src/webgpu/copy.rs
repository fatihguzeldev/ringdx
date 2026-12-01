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
                    | PixelFormat::Abgr8888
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

impl Renderer {
    pub(super) fn copy_keyed(&mut self, blit: crate::graphics::SourceKeyBlit<'_>) -> Result<()> {
        use wgpu::util::DeviceExt;
        let src = blit.source_rect;
        let [x, y, right, bottom] = blit.destination_rect;
        if blit.source.format() != PixelFormat::Argb8888
            || blit.destination.format() != PixelFormat::Argb8888
            || blit.source.id() == blit.destination.id()
        {
            return Err(RenderError::Unsupported);
        }
        if src.left >= src.right
            || src.top >= src.bottom
            || src.right > blit.source.width()
            || src.bottom > blit.source.height()
            || x >= right
            || y >= bottom
            || blit.key.0 > blit.key.1
        {
            return Err(RenderError::InvalidCall);
        }
        let sw = src.right - src.left;
        let sh = src.bottom - src.top;
        for clip in blit.clips {
            if clip.left >= clip.right
                || clip.top >= clip.bottom
                || clip.right > blit.destination.width()
                || clip.bottom > blit.destination.height()
                || i64::from(clip.left) < i64::from(x)
                || i64::from(clip.top) < i64::from(y)
                || i64::from(clip.right) > i64::from(right)
                || i64::from(clip.bottom) > i64::from(bottom)
            {
                return Err(RenderError::InvalidCall);
            }
            // WGSL maps clipped coordinates using integer nearest sampling. Fall back
            // to DirectDraw's 64-bit math if an extreme guest rectangle would wrap.
            let dx = (i64::from(clip.right - 1) - i64::from(x)) as u64;
            let dy = (i64::from(clip.bottom - 1) - i64::from(y)) as u64;
            if dx * u64::from(sw) > u64::from(u32::MAX) || dy * u64::from(sh) > u64::from(u32::MAX)
            {
                return Err(RenderError::Unsupported);
            }
        }
        if blit.clips.is_empty() {
            return Ok(());
        }
        let source = self.gpu(blit.source)?;
        let dest = self.gpu(blit.destination)?;
        self.flush()?;
        let pipeline = self
            .key_pipeline
            .get_or_insert_with(|| super::composite::layer_pipeline(&self.device, "keyed_blit"));
        let mut params = [0u32; 28];
        params[..10].copy_from_slice(&[
            src.left,
            src.top,
            sw,
            sh,
            x as u32,
            y as u32,
            (i64::from(right) - i64::from(x)) as u32,
            (i64::from(bottom) - i64::from(y)) as u32,
            blit.key.0,
            blit.key.1,
        ]);
        let constants = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("DirectDraw source-key rectangles and bounds"),
                contents: bytemuck::cast_slice(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("DirectDraw source-key blit"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source.view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: constants.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("DirectDraw source-key blit"),
                color_attachments: &[Some(super::attachment(&dest.view, None))],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            for clip in blit.clips {
                pass.set_scissor_rect(
                    clip.left,
                    clip.top,
                    clip.right - clip.left,
                    clip.bottom - clip.top,
                );
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.mark(blit.destination);
        self.stats.source_key_blits += 1;
        Ok(())
    }
}
