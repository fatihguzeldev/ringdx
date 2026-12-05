use super::{Renderer, Result};
use crate::graphics::{Image, Rect, RenderError, modern::Predicate};

impl Renderer {
    pub(in crate::webgpu) fn copy_texture_predicated(
        &mut self,
        source: (&Image, Rect),
        dest: (&Image, [u32; 2]),
        predicate: &Predicate,
    ) -> Result<()> {
        if source.0.sample_count() != 1
            || source.0.format().is_depth()
            || dest.0.format().is_depth()
        {
            if source.1 != source.0.bounds() || dest.1 != [0, 0] {
                return Err(RenderError::InvalidCall);
            }
            if source.0.format().depth_color_compatible(dest.0.format()) {
                return self.copy_depth_color(source.0, dest.0, Some(predicate));
            }
            if self.uses_packed_sample_copy(source.0, dest.0) {
                return self.copy_software_surface(source.0, dest.0, Some(predicate));
            }
            return self.copy_texture_samples_predicated(source.0, dest.0, predicate);
        }
        if [source.0, dest.0]
            .into_iter()
            .any(|plane| super::super::blocks::supported(plane.format()))
        {
            return self.copy_block_rect(source, dest, Some(predicate));
        }
        self.gated_texture_bytes(source, dest, predicate, false)
    }

    pub(in crate::webgpu) fn resolve_predicated(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: &Predicate,
    ) -> Result<()> {
        if self.uses_software_resolve(source) || dest.tiled_resource().is_some() {
            return self.resolve_software_surface(source, dest, Some(predicate));
        }
        self.gated_texture_bytes((source, source.bounds()), (dest, [0, 0]), predicate, true)
    }

    fn gated_texture_bytes(
        &mut self,
        (source, region): (&Image, Rect),
        (dest, [x, y]): (&Image, [u32; 2]),
        predicate: &Predicate,
        resolve: bool,
    ) -> Result<()> {
        if source.format() != dest.format()
            || !resolve && source.sample_count() != dest.sample_count()
            || region.left >= region.right
            || region.top >= region.bottom
            || region.right > source.width()
            || region.bottom > source.height()
            || x.checked_add(region.right - region.left)
                .is_none_or(|end| end > dest.width())
            || y.checked_add(region.bottom - region.top)
                .is_none_or(|end| end > dest.height())
        {
            return Err(RenderError::InvalidCall);
        }
        let src = self.realize(source, false)?;
        let dst = self.realize(dest, false)?;
        if !resolve && (src.multisampled_color.is_some() || dst.multisampled_color.is_some())
            || resolve && src.multisampled_color.is_none()
            || src.gpu.texture.sample_count() != 1
            || dst.gpu.texture.sample_count() != 1
        {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.encode_texture_byte_copy(
            &mut encoder,
            (&src.gpu.texture, region),
            (&dst.gpu.texture, [x, y]),
            Some(predicate),
        )?;
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }

    pub(in crate::webgpu) fn encode_texture_byte_copy(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        (source, region): (&wgpu::Texture, Rect),
        (dest, [x, y]): (&wgpu::Texture, [u32; 2]),
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let aspect = wgpu::TextureAspect::All;
        let format = source.format();
        let bpp = format
            .block_copy_size(Some(aspect))
            .ok_or(RenderError::Unsupported)?;
        let (block_x, block_y) = format.block_dimensions();
        if dest.format().block_dimensions() != (block_x, block_y)
            || dest.format().block_copy_size(Some(aspect)) != Some(bpp)
        {
            return Err(RenderError::InvalidCall);
        }
        let extent =
            super::super::image::extent(region.right - region.left, region.bottom - region.top);
        let pitch = (extent.width.div_ceil(block_x) * bpp)
            .next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let rows = extent.height.div_ceil(block_y);
        let limit = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size)
            .min(16 << 20);
        let tile_rows = rows.min((limit / u64::from(pitch)) as u32);
        if tile_rows == 0 {
            return Err(RenderError::Unsupported);
        }
        let scratch = |label| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: u64::from(pitch) * u64::from(tile_rows),
                usage: wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let before = predicate.map(|_| scratch("Direct3D predicated texture destination bytes"));
        let input = scratch("Direct3D predicated texture source bytes");
        let tile_count = rows.div_ceil(tile_rows);
        let reverse = source == dest && y > region.top;
        for index in 0..tile_count {
            let index = if reverse {
                tile_count - 1 - index
            } else {
                index
            };
            let row = index * tile_rows;
            let tile = wgpu::Extent3d {
                height: (extent.height - row * block_y).min(tile_rows * block_y),
                ..extent
            };
            let address = |tex, x, y| wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                aspect,
                origin: wgpu::Origin3d {
                    x,
                    y: y + row * block_y,
                    z: 0,
                },
            };
            let from = address(source, region.left, region.top);
            let to = address(dest, x, y);
            let linear = |buffer| wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            };
            encoder.copy_texture_to_buffer(from, linear(&input), tile);
            let output = if let Some(before) = &before {
                encoder.copy_texture_to_buffer(to, linear(before), tile);
                self.encode_unaligned_buffer_copy(
                    encoder,
                    (&input, 0),
                    (before, 0),
                    pitch * tile.height.div_ceil(block_y),
                    predicate,
                )?;
                before
            } else {
                &input
            };
            encoder.copy_buffer_to_texture(linear(output), to, tile);
        }
        Ok(())
    }
}
