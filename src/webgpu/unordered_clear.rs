use super::{
    Renderer, Result,
    tiled::{TileGuard, TileGuards},
};
use crate::graphics::{
    Image, PixelFormat, Rect, RenderError,
    modern::{BufferMemory, Predicate},
};
use std::{collections::HashMap, ops::Range};

impl Renderer {
    pub(super) fn clear_texture_words(
        &mut self,
        images: &[Image],
        pattern: &[u32],
        predicate: Option<&Predicate>,
        rects: &[Rect],
    ) -> Result<()> {
        let [first, ..] = images else {
            return Err(RenderError::InvalidCall);
        };
        if images.iter().any(|image| {
            image.format() != first.format()
                || image.bounds() != first.bounds()
                || image.sample_count() != 1
                || image.tiled_resource().is_some() != first.tiled_resource().is_some()
                || image.leased()
        }) {
            return Err(RenderError::InvalidCall);
        }
        let overwrite = rects.is_empty();
        let full = [first.bounds()];
        let rects = if overwrite { &full[..] } else { rects };
        if rects.iter().any(|rect| {
            rect.left >= rect.right
                || rect.top >= rect.bottom
                || rect.right > first.width()
                || rect.bottom > first.height()
        }) {
            return Err(RenderError::InvalidCall);
        }
        let predicate = match predicate.and_then(Predicate::known_passes).transpose()? {
            Some(false) => return Ok(()),
            Some(true) => None,
            None => predicate,
        };
        if first.tiled_resource().is_some() {
            return self.clear_sparse_texture_words(images, pattern, predicate, rects);
        }
        let mut native = [0; 4];
        let words = match (first.format(), pattern) {
            (PixelFormat::Abgr8888, [color]) => {
                let [r, g, b, a] = color.to_le_bytes();
                native[0] = u32::from_le_bytes([b, g, r, a]);
                1
            }
            (PixelFormat::R8Unorm, [color]) => {
                native[0] = u32::from_le_bytes([0, 0, *color as u8, 255]);
                1
            }
            (PixelFormat::Rg8Unorm, [color]) => {
                let [r, g, ..] = color.to_le_bytes();
                native[0] = u32::from_le_bytes([0, g, r, 255]);
                1
            }
            (PixelFormat::A8Unorm, [color]) => {
                native[0] = u32::from_le_bytes([0, 0, 0, *color as u8]);
                1
            }
            (PixelFormat::Typed(_), pattern) if (1..=4).contains(&pattern.len()) => {
                native[..pattern.len()].copy_from_slice(pattern);
                pattern.len()
            }
            _ => return Err(RenderError::InvalidCall),
        };
        let textures = images
            .iter()
            .map(|image| self.realize(image, overwrite && predicate.is_none()))
            .collect::<Result<Vec<_>>>()?;
        let format = textures[0].gpu.texture.format();
        let bytes = format
            .block_copy_size(None)
            .ok_or(RenderError::Unsupported)?;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let width = rects
            .iter()
            .map(|rect| rect.right - rect.left)
            .max()
            .unwrap();
        let height = rects
            .iter()
            .map(|rect| rect.bottom - rect.top)
            .max()
            .unwrap();
        let pitch = (width * bytes).next_multiple_of(alignment);
        let limit = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size)
            .min(16 << 20);
        let rows = height.min((limit / u64::from(pitch)) as u32);
        if rows == 0 {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let scratch = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D unordered texture clear rows"),
            size: u64::from(pitch * rows),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let linear = wgpu::TexelCopyBufferInfo {
            buffer: &scratch,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        };
        let pattern = &native[..words];
        if predicate.is_none() {
            self.encode_buffer_clear(&mut encoder, &scratch, 0..pitch * rows, pattern, None)?;
        }
        for texture in textures {
            for rect in rects {
                for top in (rect.top..rect.bottom).step_by(rows as usize) {
                    let height = rows.min(rect.bottom - top);
                    let extent = super::image::extent(rect.right - rect.left, height);
                    let target = wgpu::TexelCopyTextureInfo {
                        texture: &texture.gpu.texture,
                        mip_level: 0,
                        aspect: wgpu::TextureAspect::All,
                        origin: wgpu::Origin3d {
                            x: rect.left,
                            y: top,
                            z: 0,
                        },
                    };
                    if let Some(predicate) = predicate {
                        encoder.copy_texture_to_buffer(target, linear, extent);
                        self.encode_buffer_clear(
                            &mut encoder,
                            &scratch,
                            0..pitch * height,
                            pattern,
                            Some(predicate),
                        )?;
                    }
                    encoder.copy_buffer_to_texture(linear, target, extent);
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        for image in images {
            self.mark(image);
        }
        Ok(())
    }

    fn clear_sparse_texture_words(
        &mut self,
        images: &[Image],
        pattern: &[u32],
        predicate: Option<&Predicate>,
        rects: &[Rect],
    ) -> Result<()> {
        if !(1..=4).contains(&pattern.len()) {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let mut guards = TileGuards::default();
        let mut pages = HashMap::<_, ClearPage>::new();
        for image in images {
            let tile = image.tiled_resource().ok_or(RenderError::InvalidCall)?;
            let bytes_per_texel = image.format().bytes_per_pixel();
            for rect in rects {
                for y in rect.top..rect.bottom {
                    let mut x = rect.left;
                    while x < rect.right {
                        let (index, offset, width) = tile
                            .memory
                            .layout()
                            .row_span(tile.subresource, [x, y, tile.z])
                            .ok_or(RenderError::InvalidCall)?;
                        let width = width.min(rect.right - x);
                        for access in tile.memory.accesses(index) {
                            let Some(memory) = access.memory else {
                                continue;
                            };
                            let guard = guards
                                .evaluate(self, predicate.into_iter().chain(&access.predicates))?;
                            if matches!(guard, TileGuard::Skip) {
                                continue;
                            }
                            let predicate = guard.predicate();
                            let condition = predicate.map(|guard| {
                                let (scope, expected) = guard.gpu_scope();
                                (scope.id(), expected)
                            });
                            pages.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                            let page = pages.entry((memory.id(), condition)).or_insert_with(|| {
                                ClearPage {
                                    memory,
                                    predicate: predicate.cloned(),
                                    ranges: Vec::new(),
                                }
                            });
                            page.ranges
                                .try_reserve(1)
                                .map_err(|_| RenderError::OutOfMemory)?;
                            page.ranges.push(offset..offset + width * bytes_per_texel);
                        }
                        x += width;
                    }
                }
            }
        }
        if pages.is_empty() {
            return Ok(());
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Direct3D clear mapped unordered texture tiles"),
            });
        for page in pages.values_mut() {
            let buffer = self.realize_buffer_memory(&page.memory)?;
            page.ranges.sort_unstable_by_key(|range| range.start);
            let mut ranges = page.ranges.drain(..).peekable();
            while let Some(mut range) = ranges.next() {
                while let Some(next) = ranges.next_if(|next| next.start <= range.end) {
                    range.end = range.end.max(next.end);
                }
                self.encode_buffer_clear(
                    &mut encoder,
                    &buffer,
                    range,
                    pattern,
                    page.predicate.as_ref(),
                )?;
            }
        }
        self.queue.submit([encoder.finish()]);
        for page in pages.values() {
            self.mark_buffer_memory_written(&page.memory);
        }
        for image in images {
            image.mark_gpu_write();
        }
        Ok(())
    }
}

struct ClearPage {
    memory: BufferMemory,
    predicate: Option<Predicate>,
    ranges: Vec<Range<u32>>,
}
