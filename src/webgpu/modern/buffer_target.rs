use super::super::{Renderer, Result, image};
use crate::graphics::{
    RenderError,
    modern::{BufferMemory, Draw},
};
use std::collections::HashMap;

impl Renderer {
    pub(super) fn copy_buffer_targets(&mut self, draw: &Draw<'_>, import: bool) -> Result<()> {
        self.flush()?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("D3D11 buffer render target transfer"),
            });
        let mut writes = Vec::new();
        let mut page_writes = HashMap::new();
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
            let bytes = image.width() * image.format().bytes_per_pixel();
            let scratch = target.buffer.tiled_resource().is_some().then(|| {
                let cached = &mut self.modern.tiled_buffer_target_scratch;
                if cached.as_ref().is_none_or(|memory| memory.size() < bytes) {
                    *cached = Some(BufferMemory::zeroed(bytes.next_power_of_two()));
                }
                cached.as_ref().unwrap().clone()
            });
            let resident = self.realize(image, import)?;
            let texture = &resident.gpu.texture;
            if texture.format().block_copy_size(None) != Some(image.format().bytes_per_pixel()) {
                return Err(RenderError::Unsupported);
            }
            let (memory, offset) = scratch
                .as_ref()
                .map_or((&target.buffer, target.offset), |scratch| (scratch, 0));
            let buffer = self.realize_buffer_memory(memory)?;
            let buffer_info = wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: u64::from(offset),
                    bytes_per_row: None,
                    rows_per_image: None,
                },
            };
            let extent = image::extent(image.width(), 1);
            if import {
                if let Some(scratch) = &scratch {
                    self.encode_tiled_buffer_range(
                        &mut encoder,
                        [(&target.buffer, target.offset), (scratch, 0)],
                        bytes,
                        None,
                        &mut page_writes,
                    )?;
                }
                encoder.copy_buffer_to_texture(buffer_info, texture.as_image_copy(), extent);
            } else {
                encoder.copy_texture_to_buffer(texture.as_image_copy(), buffer_info, extent);
                if let Some(scratch) = &scratch {
                    self.encode_tiled_buffer_range(
                        &mut encoder,
                        [(scratch, 0), (&target.buffer, target.offset)],
                        bytes,
                        draw.predicate,
                        &mut page_writes,
                    )?;
                }
            }
            writes.push((target, image, resident, scratch.is_some()));
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.queue.submit([encoder.finish()]);
        for (target, image, resident, tiled) in writes {
            if import {
                resident.revision.set(image.mark_gpu_write());
            } else if !tiled {
                self.mark_buffer_memory_written(&target.buffer);
            }
        }
        for memory in page_writes.values() {
            self.mark_buffer_memory_written(memory);
        }
        Ok(())
    }
}
