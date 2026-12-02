use super::{GpuImage, Renderer, Result, image};
use crate::graphics::{Image, RenderError};

impl Renderer {
    pub(super) fn copy_cast(
        &mut self,
        source: &Image,
        source_gpu: &GpuImage,
        dest: &Image,
        dest_gpu: &GpuImage,
    ) -> Result<()> {
        let format = source_gpu.texture.format();
        let block = format
            .block_copy_size(None)
            .ok_or(RenderError::Unsupported)?;
        if Some(block) != dest_gpu.texture.format().block_copy_size(None)
            || format.block_dimensions() != (1, 1)
            || dest_gpu.texture.format().block_dimensions() != (1, 1)
            || block != source.format().block_bytes()
            || block != dest.format().block_bytes()
            || format == image::COLOR
            || dest_gpu.texture.format() == image::COLOR
        {
            return Err(RenderError::Unsupported);
        }
        let pitch = (block * dest.width()).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let rows =
            (self.limits.max_buffer_size / u64::from(pitch)).min(u64::from(dest.height())) as u32;
        if rows == 0 {
            return Err(RenderError::OutOfMemory);
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D typeless cast transfer"),
            size: u64::from(pitch) * u64::from(rows),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for top in (0..dest.height()).step_by(rows as usize) {
            let mut from = source_gpu.texture.as_image_copy();
            from.origin.y = top;
            let mut to = dest_gpu.texture.as_image_copy();
            to.origin.y = top;
            let extent = image::extent(dest.width(), rows.min(dest.height() - top));
            image::copy_layer_via_buffer(&mut encoder, from, to, &buffer, pitch, extent);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }
}
