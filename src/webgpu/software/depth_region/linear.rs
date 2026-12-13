//! Linear footprints expose one aspect at a time. Bind only the rows in a
//! physical slab so large placed buffers need no full-size storage binding.
use super::*;
use crate::graphics::{BufferImageCopy, modern::BufferMemory};

impl Renderer {
    pub(in crate::webgpu) fn transfer_depth_bytes(
        &mut self,
        memory: &BufferMemory,
        image: &Image,
        layout: BufferImageCopy,
        aspect: TextureAspect,
    ) -> Result<()> {
        let size = layout
            .plane_byte_len(image, aspect)
            .ok_or(RenderError::InvalidCall)?;
        if layout
            .offset
            .checked_add(size)
            .is_none_or(|n| n > memory.size())
        {
            return Err(RenderError::InvalidCall);
        }
        let [word, mask, shift, _] = plane(image.format(), aspect)?;
        if memory.tiled_resource().is_some() {
            return self.transfer_reserved(memory, image, layout, size, aspect);
        }
        let row_size = size - (image.height() - 1) * layout.pitch;
        let lanes = 4 / (row_size / image.width());
        self.flush()?;
        let linear = self.realize_buffer_memory(memory)?;
        let mut surface = Surface::prepare(self, image, image.bounds(), layout.to_image)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if !layout.to_image || image.tiled_resource().is_some() && image.format().has_stencil() {
            surface.read(self, &mut encoder)?;
        }
        let pipeline = self.software.depth_plane.get_or_insert_with(|| {
            kernel(
                &self.device,
                "Depth/stencil plane transfer",
                include_str!("linear.wgsl"),
                "transfer",
            )
        });
        let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
        let limit = self.limits.max_storage_buffer_binding_size;
        let pitch = u64::from(layout.pitch);
        for slab in surface.packed.slabs() {
            let mut row = 0;
            while row < slab.rows {
                let offset = u64::from(layout.offset) + u64::from(slab.first_row + row) * pitch;
                let prefix = offset % alignment;
                let first = prefix + u64::from(row_size).next_multiple_of(4);
                let more = limit.checked_sub(first).ok_or(RenderError::Unsupported)? / pitch;
                let rows = u64::from(slab.rows - row).min(more + 1);
                let params = uniform(
                    &self.device,
                    &[
                        image.width(),
                        rows as u32,
                        row,
                        layout.pitch / 4,
                        word,
                        mask,
                        shift,
                        depth_words(image.format()),
                        lanes,
                        u32::from(layout.to_image),
                        (prefix / 4) as u32,
                        0,
                    ],
                );
                let bytes = wgpu::BufferBinding {
                    buffer: &linear,
                    offset: offset - prefix,
                    size: wgpu::BufferSize::new(first + (rows - 1) * pitch),
                };
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: slab.words.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Buffer(bytes),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: params.as_entire_binding(),
                        },
                    ],
                });
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(
                    image.width().div_ceil(8 * lanes),
                    (rows as u32).div_ceil(8),
                    1,
                );
                row += rows as u32;
            }
        }
        if layout.to_image {
            surface.write(self, encoder, image, aspect, None)
        } else {
            self.queue.submit([encoder.finish()]);
            self.mark_buffer_memory_written(memory);
            Ok(())
        }
    }
}
