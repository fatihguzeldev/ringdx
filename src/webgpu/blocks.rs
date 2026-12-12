mod decode;

use super::{Renderer, Result, compressed, image, programmable::textures::upload_packed_rgb};
use crate::graphics::{
    CompressedFormat, Image, PackedRgbFormat, PixelFormat, Rect, RenderError, TypedFormat,
    WeakImage, compressed as formats, modern::Predicate,
};
use std::{collections::HashMap, rc::Rc};

pub(super) fn supported(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::Compressed(_) | PixelFormat::PackedRgb(_)
    )
}

pub(super) fn video_packed_source(image: &Image) -> Option<Image> {
    (image.format() == PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm))
        .then(|| {
            image
                .reinterpret(PixelFormat::Typed(TypedFormat::Rgba8Uint))
                .ok()
        })
        .flatten()
}

pub(super) fn atlas_block_pitch(image: &Image) -> u32 {
    (image.width().div_ceil(4) * image.format().block_bytes())
        .next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

#[derive(Default)]
pub(super) struct Cache {
    surfaces: HashMap<u64, (WeakImage, u64, Rc<Surface>)>,
    decoders: [Option<wgpu::ComputePipeline>; 3],
}

pub(super) struct Surface {
    pub(super) raw: wgpu::Texture,
    decoded: Vec<(PixelFormat, wgpu::Texture)>,
}

impl Cache {
    pub(super) fn evict(&mut self, id: u64) {
        self.surfaces.remove(&id);
    }

    pub(super) fn prune(&mut self) {
        self.surfaces.retain(|_, (owner, revision, _)| {
            owner
                .upgrade()
                .is_some_and(|image| image.revision() == *revision)
        });
    }

    fn current(&self, image: &Image) -> Option<&Rc<Surface>> {
        self.surfaces
            .get(&image.id())
            .and_then(|(_, revision, surface)| (*revision == image.revision()).then_some(surface))
    }

    pub(super) fn decoded(&self, image: &Image) -> Result<wgpu::Texture> {
        let format = match image.format() {
            PixelFormat::Compressed(format) => PixelFormat::Compressed(decoded_storage(format)),
            format => format,
        };
        self.current(image)
            .and_then(|surface| surface.decoded.iter().find(|(kind, _)| *kind == format))
            .map(|(_, texture)| texture.clone())
            .ok_or(RenderError::WouldBlock)
    }
}

// Linear and sRGB forms decode to the same encoded texel bytes.
pub(super) fn decoded_storage(format: CompressedFormat) -> CompressedFormat {
    use CompressedFormat::*;
    match format {
        Bc1UnormSrgb => Bc1Unorm,
        Bc2UnormSrgb => Bc2Unorm,
        Bc3UnormSrgb => Bc3Unorm,
        Bc7UnormSrgb => Bc7Unorm,
        other => other,
    }
}

fn alternate_decoder(format: CompressedFormat) -> Option<CompressedFormat> {
    use CompressedFormat::*;
    Some(match format {
        Bc4Unorm => Bc4Snorm,
        Bc4Snorm => Bc4Unorm,
        Bc5Unorm => Bc5Snorm,
        Bc5Snorm => Bc5Unorm,
        Bc6hUf16 => Bc6hSf16,
        Bc6hSf16 => Bc6hUf16,
        _ => return None,
    })
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum CopyContents {
    Packed,
    Preserved,
    Replaced,
}

impl Renderer {
    pub(super) fn decoded_block_plane(&mut self, plane: &Image) -> Result<wgpu::Texture> {
        if let Ok(decoded) = self.block_surfaces.decoded(plane) {
            return Ok(decoded);
        }
        let source = video_packed_source(plane).ok_or(RenderError::WouldBlock)?;
        self.flush()?;
        let source = self.gpu(&source)?.texture;
        let decoded = block_texture(
            &self.device,
            "Direct3D expanded YUY2 plane",
            wgpu::TextureFormat::Rgba8Unorm,
            plane.width(),
            plane.height(),
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.decode_integer_blocks(
            &mut encoder,
            &source,
            &[(plane.format(), decoded.clone())],
            plane.bounds(),
        )?;
        self.queue.submit([encoder.finish()]);
        // The bounded sampled-view cache owns the expansion, not the raw block cache.
        Ok(decoded)
    }

    fn block_surface(&mut self, image: &Image, contents: CopyContents) -> Result<Rc<Surface>> {
        if let Some(surface) = self.block_surfaces.current(image) {
            return Ok(surface.clone());
        }
        let pixel_format = image.format();
        let raw = match pixel_format {
            PixelFormat::Compressed(_) if pixel_format.block_bytes() == 8 => {
                wgpu::TextureFormat::Rg32Uint
            }
            PixelFormat::Compressed(_) => wgpu::TextureFormat::Rgba32Uint,
            PixelFormat::PackedRgb(_) => wgpu::TextureFormat::R32Uint,
            _ => return Err(RenderError::InvalidCall),
        };
        let width = image.width().div_ceil(pixel_format.block_extent());
        let height = pixel_format.rows(image.height());
        let create = |label, format, width, height| {
            block_texture(&self.device, label, format, width, height)
        };
        let raw = create("Direct3D packed texture bytes", raw, width, height);
        if contents != CopyContents::Replaced {
            image
                .try_read(|bytes| {
                    image::write(
                        &self.queue,
                        raw.as_image_copy(),
                        bytes,
                        image.pitch(),
                        width,
                        height,
                    );
                })
                .map_err(|_| RenderError::WouldBlock)?;
            self.stats.texture_uploads += 1;
            self.stats.texture_bytes_uploaded +=
                u64::from(width) * u64::from(height) * u64::from(pixel_format.block_bytes());
        }
        if contents == CopyContents::Packed {
            return Ok(Rc::new(Surface {
                raw,
                decoded: Vec::new(),
            }));
        }
        // Signed BC views use a different decoder. Keep both interpretations
        // ordered with the raw copy so a later draw can bind either one.
        let mut decoded = Vec::with_capacity(2);
        match pixel_format {
            PixelFormat::Compressed(format) => {
                let format = decoded_storage(format);
                for format in std::iter::once(format).chain(alternate_decoder(format)) {
                    let pixel = PixelFormat::Compressed(format);
                    let layout = compressed::Layout::decoded(format);
                    let texture = create(
                        "Direct3D decoded block plane",
                        layout.format(),
                        image.width(),
                        image.height(),
                    );
                    if contents == CopyContents::Preserved {
                        self.stats.texture_bytes_uploaded +=
                            layout.upload(&self.queue, image, texture.as_image_copy())?;
                        self.stats.texture_uploads += 1;
                    }
                    decoded.push((pixel, texture));
                }
            }
            PixelFormat::PackedRgb(format) => {
                let texture = create(
                    "Direct3D expanded paired RGB plane",
                    wgpu::TextureFormat::Rgba8Unorm,
                    image.width(),
                    image.height(),
                );
                if contents == CopyContents::Preserved {
                    self.stats.texture_bytes_uploaded +=
                        upload_packed_rgb(&self.queue, image, texture.as_image_copy(), format)?;
                    self.stats.texture_uploads += 1;
                }
                decoded.push((pixel_format, texture));
            }
            _ => unreachable!(),
        }
        Ok(Rc::new(Surface { raw, decoded }))
    }

    pub(super) fn tiled_block_surface(
        &mut self,
        image: &Image,
        overwrite: Option<bool>,
    ) -> Result<Rc<Surface>> {
        let contents = match overwrite {
            Some(true) => CopyContents::Replaced,
            Some(false) => CopyContents::Preserved,
            None => CopyContents::Packed,
        };
        self.block_surface(image, contents)
    }

    pub(super) fn decode_tiled_block_destination(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surface: &Surface,
        area: Rect,
    ) -> Result<()> {
        self.decode_integer_blocks(encoder, &surface.raw, &surface.decoded, area)
    }

    pub(super) fn publish_tiled_block_destination(&mut self, image: &Image, surface: Rc<Surface>) {
        let revision = image.mark_gpu_write();
        self.block_surfaces
            .surfaces
            .insert(image.id(), (image.downgrade(), revision, surface));
    }

    pub(super) fn transfer_blocks(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
        image: &Image,
        layout: crate::graphics::BufferImageCopy,
        full: bool,
    ) -> Result<()> {
        self.block_surfaces.prune();
        let surface = self.tiled_block_surface(image, layout.to_image.then_some(full))?;
        let buffer = self.realize_buffer_memory(memory)?;
        let region = layout.region;
        let format = image.format();
        let mut raw = surface.raw.as_image_copy();
        raw.origin.x = region.left / format.block_extent();
        raw.origin.y = format.rows(region.top);
        let extent = image::extent(
            (region.right - region.left).div_ceil(format.block_extent()),
            format.rows(region.bottom - region.top),
        );
        let linear = wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: u64::from(layout.offset),
                bytes_per_row: Some(layout.pitch),
                rows_per_image: None,
            },
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if layout.to_image {
            encoder.copy_buffer_to_texture(linear, raw, extent);
            self.decode_integer_blocks(&mut encoder, &surface.raw, &surface.decoded, region)?;
        } else {
            encoder.copy_texture_to_buffer(raw, linear, extent);
        }
        self.queue.submit([encoder.finish()]);
        if layout.to_image {
            self.publish_tiled_block_destination(image, surface)
        } else {
            self.mark_buffer_memory_written(memory)
        }
        Ok(())
    }

    pub(super) fn copy_block_rect(
        &mut self,
        (source, region): (&Image, Rect),
        (dest, [x, y]): (&Image, [u32; 2]),
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        self.live()?;
        let format = source.format();
        let (width, height) = (
            region
                .right
                .checked_sub(region.left)
                .filter(|&n| n != 0)
                .ok_or(RenderError::InvalidCall)?,
            region
                .bottom
                .checked_sub(region.top)
                .filter(|&n| n != 0)
                .ok_or(RenderError::InvalidCall)?,
        );
        let integer_cast = formats::integer_copy_pair(format, dest.format());
        let to = if integer_cast {
            formats::integer_copy_dest(source, region, dest, [x, y])
                .map_err(|_| RenderError::InvalidCall)?
        } else {
            Rect {
                left: x,
                top: y,
                right: x.checked_add(width).ok_or(RenderError::InvalidCall)?,
                bottom: y.checked_add(height).ok_or(RenderError::InvalidCall)?,
            }
        };
        if !integer_cast && format != dest.format()
            || source.region_layout(region).is_err()
            || dest.region_layout(to).is_err()
        {
            return Err(RenderError::InvalidCall);
        }
        if source.leased() || dest.leased() {
            return Err(RenderError::WouldBlock);
        }
        self.flush()?;
        self.block_surfaces.prune();
        let dest_is_block = supported(dest.format());
        let source_contents = if dest_is_block {
            CopyContents::Preserved
        } else {
            CopyContents::Packed
        };
        let dest_contents = if predicate.is_none() && to == dest.bounds() {
            CopyContents::Replaced
        } else {
            CopyContents::Preserved
        };
        let src = supported(format)
            .then(|| self.block_surface(source, source_contents))
            .transpose()?;
        let dst = dest_is_block
            .then(|| self.block_surface(dest, dest_contents))
            .transpose()?;
        let ordinary_source;
        let ordinary_dest;
        let from = if let Some(surface) = &src {
            &surface.raw
        } else {
            ordinary_source = self.gpu(source)?;
            &ordinary_source.texture
        };
        let target = if let Some(surface) = &dst {
            &surface.raw
        } else {
            ordinary_dest = self.gpu(dest)?;
            &ordinary_dest.texture
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let to_blocks = formats::copy_rect_in_blocks(dest, to);
        self.encode_block_texture_copy(
            &mut encoder,
            (from, formats::copy_rect_in_blocks(source, region)),
            (target, [to_blocks.left, to_blocks.top]),
            predicate,
        )?;
        if let Some(dst) = &dst {
            if let Some(src) = &src {
                for (format, target) in &dst.decoded {
                    let input = src
                        .decoded
                        .iter()
                        .find_map(|(kind, texture)| (kind == format).then_some(texture))
                        .ok_or(RenderError::Unsupported)?;
                    self.encode_block_texture_copy(
                        &mut encoder,
                        (input, region),
                        (target, [x, y]),
                        predicate,
                    )?;
                }
            } else {
                self.decode_integer_blocks(&mut encoder, &dst.raw, &dst.decoded, to)?;
            }
        }
        self.queue.submit([encoder.finish()]);
        if let Some(dst) = dst {
            let revision = dest.mark_gpu_write();
            self.block_surfaces
                .surfaces
                .insert(dest.id(), (dest.downgrade(), revision, dst));
        } else {
            self.mark(dest);
        }
        Ok(())
    }

    fn encode_block_texture_copy(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        (from, rect): (&wgpu::Texture, Rect),
        (to, origin): (&wgpu::Texture, [u32; 2]),
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if predicate.is_some() || from == to || from.format() != to.format() {
            return self.encode_texture_byte_copy(encoder, (from, rect), (to, origin), predicate);
        }
        let mut from = from.as_image_copy();
        let mut to = to.as_image_copy();
        from.origin.x = rect.left;
        from.origin.y = rect.top;
        [to.origin.x, to.origin.y] = origin;
        encoder.copy_texture_to_texture(
            from,
            to,
            image::extent(rect.right - rect.left, rect.bottom - rect.top),
        );
        Ok(())
    }

    pub(in crate::webgpu) fn copy_compressed_atlas_plane(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        source: &Image,
        dest: &wgpu::Texture,
        [x, y, layer]: [u32; 3],
        scratch: Option<&wgpu::Buffer>,
    ) -> Result<()> {
        let pixels = image::extent(
            source.width().next_multiple_of(4),
            source.height().next_multiple_of(4),
        );
        let mut target = dest.as_image_copy();
        target.origin = wgpu::Origin3d { x, y, z: layer };
        if source.cpu_is_current() {
            return source
                .try_read(|bytes| {
                    image::write(
                        &self.queue,
                        target,
                        bytes,
                        source.pitch(),
                        pixels.width,
                        pixels.height,
                    );
                })
                .map_err(|_| RenderError::WouldBlock);
        }
        let raw = self.block_surface(source, CopyContents::Packed)?;
        let pitch = atlas_block_pitch(source);
        let scratch = scratch.ok_or(RenderError::OutOfMemory)?;
        let rows = (scratch.size() / u64::from(pitch)) as u32;
        if rows == 0 {
            return Err(RenderError::OutOfMemory);
        }
        let mut source = raw.raw.as_image_copy();
        let extent = raw.raw.size();
        let buffer = || wgpu::TexelCopyBufferInfo {
            buffer: scratch,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        };
        for start in (0..extent.height).step_by(rows as usize) {
            let count = rows.min(extent.height - start);
            source.origin.y = start;
            target.origin.y = y + start * 4;
            encoder.copy_texture_to_buffer(source, buffer(), image::extent(extent.width, count));
            encoder.copy_buffer_to_texture(
                buffer(),
                target,
                image::extent(pixels.width, count * 4),
            );
        }
        Ok(())
    }

    pub(super) fn queue_block_readback(
        &mut self,
        image: &Image,
    ) -> Result<super::readback::ImageReadback> {
        let surface = self
            .block_surfaces
            .current(image)
            .cloned()
            .ok_or(RenderError::WouldBlock)?;
        let revision = image.revision();
        let extent = surface.raw.size();
        let row_bytes = extent.width * image.format().block_bytes();
        let pitch = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = u64::from(pitch) * u64::from(extent.height);
        if size > self.limits.max_buffer_size {
            return Err(RenderError::OutOfMemory);
        }
        self.flush()?;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D packed image readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            surface.raw.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            extent,
        );
        self.queue.submit([encoder.finish()]);
        Ok(super::readback::ImageReadback::blocks(
            buffer,
            revision,
            row_bytes,
            pitch,
            extent.height,
        ))
    }
}

fn block_texture(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: image::extent(width, height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}
