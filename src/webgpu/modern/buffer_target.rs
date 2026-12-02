use super::super::{Renderer, Result, image};
use crate::graphics::{RenderError, modern::Draw};

impl Renderer {
    pub(super) fn copy_buffer_targets(&mut self, draw: &Draw<'_>, import: bool) -> Result<()> {
        self.flush()?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("D3D11 buffer render target transfer"),
            });
        let mut writes = Vec::new();
        for (slot, target) in draw.buffer_targets.iter().enumerate() {
            let Some(target) = target else { continue };
            let image = draw.targets[slot].ok_or(RenderError::InvalidCall)?;
            if image.height() != 1
                || image.sample_count() != 1
                || target
                    .offset
                    .checked_add(image.width() * image.format().bytes_per_pixel())
                    .is_none_or(|end| end > target.buffer.size())
                || !target
                    .offset
                    .is_multiple_of(image.format().bytes_per_pixel())
            {
                return Err(RenderError::InvalidCall);
            }
            if !import
                && draw.pipeline.pixel_target_write_masks()[slot]
                    & draw.color_outputs[slot].write_mask
                    == 0
            {
                continue;
            }
            let resident = self.realize(image, import)?;
            let texture = &resident.gpu.texture;
            if texture.format().block_copy_size(None) != Some(image.format().bytes_per_pixel()) {
                return Err(RenderError::Unsupported);
            }
            let buffer = self.realize_buffer_memory(&target.buffer)?;
            let buffer_info = wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: u64::from(target.offset),
                    bytes_per_row: None,
                    rows_per_image: None,
                },
            };
            let extent = image::extent(image.width(), 1);
            if import {
                encoder.copy_buffer_to_texture(buffer_info, texture.as_image_copy(), extent);
            } else {
                encoder.copy_texture_to_buffer(texture.as_image_copy(), buffer_info, extent);
            }
            writes.push((target, image, resident));
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.queue.submit([encoder.finish()]);
        for (target, image, resident) in writes {
            if import {
                resident.revision.set(image.mark_gpu_write());
            } else {
                self.mark_buffer_memory_written(&target.buffer);
            }
        }
        Ok(())
    }
}
