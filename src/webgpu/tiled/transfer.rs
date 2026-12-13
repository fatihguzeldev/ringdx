//! Page transfers in native byte order. Texture rows can cross both image
//! tile boundaries and 64 KiB boundaries in a reserved linear buffer.
use super::*;
use crate::graphics::{BufferImageCopy, modern::TextureAspect};

pub(in crate::webgpu) fn buffer_stripe(
    memory: &BufferMemory,
    offset: u32,
    count: &mut u32,
) -> (TileAccesses, u32) {
    if let Some(tiles) = memory.tiled_resource() {
        let in_tile = offset % TILE_BYTES;
        *count = (*count).min(TILE_BYTES - in_tile);
        (tiles.accesses(offset / TILE_BYTES), in_tile)
    } else {
        (TileAccesses::Single(Some(memory.clone())), offset)
    }
}

pub(in crate::webgpu) fn append(
    copies: &mut Vec<TileBufferCopy>,
    zero: &BufferMemory,
    (input, source_offset): (TileAccesses, u32),
    (output, destination_offset): (TileAccesses, u32),
    size: u32,
) -> Result<()> {
    for destination in output {
        let Some(memory) = destination.memory else {
            continue;
        };
        copies
            .try_reserve(input.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for source in input.iter() {
            copies.push(TileBufferCopy {
                source: source.memory.cloned().unwrap_or_else(|| zero.clone()),
                destination: memory.clone(),
                source_offset,
                destination_offset,
                size,
                predicates: source
                    .predicates
                    .iter()
                    .chain(&destination.predicates)
                    .cloned()
                    .collect(),
            });
        }
    }
    Ok(())
}

impl Renderer {
    pub(in crate::webgpu) fn transfer_reserved(
        &mut self,
        memory: &BufferMemory,
        image: &Image,
        layout: BufferImageCopy,
        size: u32,
        aspect: TextureAspect,
    ) -> Result<()> {
        // The depth bridge gathers/scatters its own packed surface. Only the
        // linear buffer pages are addressed here for depth/stencil copies.
        let color = aspect == TextureAspect::Color;
        let tile = image.tiled_resource().filter(|_| color);
        // Dense texture copies still use the format-specific transfer path.
        // Limit staging to the requested footprint, and scatter only actual
        // row bytes so padding and aliased buffer pages remain untouched.
        let scratch = tile.is_none().then(|| BufferMemory::zeroed(size));
        let dense = BufferImageCopy {
            offset: 0,
            ..layout
        };
        let block = image.format().block_extent();
        let region = layout.region;
        let stride = image.format().block_bytes();
        let rows = image.format().rows(region.bottom - region.top);
        let row_bytes = size - (rows - 1) * layout.pitch;
        let zero = BufferMemory::zeroed(TILE_BYTES);
        let mut copies = Vec::new();
        for row in 0..rows {
            let mut column = 0;
            while column < row_bytes {
                let at = row * layout.pitch + column;
                let mut bytes = row_bytes - column;
                let buffer = buffer_stripe(memory, layout.offset + at, &mut bytes);
                let texels = if let Some(image) = tile {
                    let x = region.left + column / stride * block;
                    let y = region.top + row * block;
                    let (page, offset, width) = image
                        .memory
                        .layout()
                        .row_span(image.subresource, [x, y, image.z])
                        .ok_or(RenderError::InvalidCall)?;
                    bytes = bytes.min(width.div_ceil(block) * stride);
                    (image.memory.accesses(page), offset)
                } else {
                    (TileAccesses::Single(scratch.clone()), at)
                };
                let (src, dst) = if layout.to_image {
                    (buffer, texels)
                } else {
                    (texels, buffer)
                };
                append(&mut copies, &zero, src, dst, bytes)?;
                column += bytes;
            }
        }
        let transfer = |renderer: &mut Self, buffer: &BufferMemory| {
            if color {
                renderer.transfer_image_bytes(buffer, image, dense)
            } else {
                renderer.transfer_depth_bytes(buffer, image, dense, aspect)
            }
        };
        if let Some(buffer) = &scratch
            && !layout.to_image
        {
            transfer(self, buffer)?;
        }
        self.copy_backing_page_buffers(&copies, None)?;
        if let Some(buffer) = &scratch
            && layout.to_image
        {
            transfer(self, buffer)?;
        }
        Ok(())
    }
}
