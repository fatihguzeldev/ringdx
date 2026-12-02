use super::{Renderer, Result, compressed, image, programmable::textures::upload_packed_rgb};
use crate::graphics::{
    CompressedFormat, Image, PixelFormat, Rect, RenderError, WeakImage, modern::Predicate,
};
use std::{collections::HashMap, rc::Rc};

pub(super) fn supported(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::Compressed(_) | PixelFormat::PackedRgb(_)
    )
}

#[derive(Default)]
pub(super) struct Cache {
    surfaces: HashMap<u64, (WeakImage, u64, Rc<Surface>)>,
}

struct Surface {
    raw: wgpu::Texture,
    decoded: Vec<(PixelFormat, wgpu::Texture)>,
}

impl Cache {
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
fn decoded_storage(format: CompressedFormat) -> CompressedFormat {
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

impl Renderer {
    fn block_surface(&self, image: &Image) -> Result<Rc<Surface>> {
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
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: image::extent(width, height),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let raw = create("Direct3D packed texture bytes", raw, width, height);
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
                    layout.upload(&self.queue, image, texture.as_image_copy())?;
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
                upload_packed_rgb(&self.queue, image, texture.as_image_copy(), format)?;
                decoded.push((pixel_format, texture));
            }
            _ => unreachable!(),
        }
        Ok(Rc::new(Surface { raw, decoded }))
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
        let to = Rect {
            left: x,
            top: y,
            right: x.checked_add(width).ok_or(RenderError::InvalidCall)?,
            bottom: y.checked_add(height).ok_or(RenderError::InvalidCall)?,
        };
        if format != dest.format()
            || source.id() == dest.id()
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
        let src = self.block_surface(source)?;
        let dst = self.block_surface(dest)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut copy =
            |from: &wgpu::Texture, to: &wgpu::Texture, rect: Rect, origin| -> Result<()> {
                if let Some(predicate) = predicate {
                    return self.encode_gated_texture_copy(
                        &mut encoder,
                        (from, rect),
                        (to, origin),
                        predicate,
                    );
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
            };
        let block_x = format.block_extent();
        copy(
            &src.raw,
            &dst.raw,
            Rect {
                left: region.left / block_x,
                right: region.right.div_ceil(block_x),
                top: format.rows(region.top),
                bottom: format.rows(region.bottom),
            },
            [x / block_x, format.rows(y)],
        )?;
        for (format, target) in &dst.decoded {
            let input = src
                .decoded
                .iter()
                .find_map(|(kind, texture)| (kind == format).then_some(texture))
                .ok_or(RenderError::Unsupported)?;
            copy(input, target, region, [x, y])?;
        }
        self.queue.submit([encoder.finish()]);
        let revision = dest.mark_gpu_write();
        self.block_surfaces
            .surfaces
            .insert(dest.id(), (dest.downgrade(), revision, dst));
        Ok(())
    }

    pub(super) async fn read_block_surface(&mut self, image: &Image) -> Result<()> {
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
        let (done, wait) = futures_channel::oneshot::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = done.send(result);
            });
        wait.await
            .map_err(|_| RenderError::DeviceLost)?
            .map_err(|_| RenderError::DeviceLost)?;
        let bytes = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|_| RenderError::DeviceLost)?;
        let length = image.pitch() as usize * extent.height as usize;
        let mut raw = Vec::new();
        raw.try_reserve_exact(length)
            .map_err(|_| RenderError::OutOfMemory)?;
        raw.resize(length, 0);
        for (source, dest) in bytes
            .chunks_exact(pitch as usize)
            .zip(raw.chunks_exact_mut(image.pitch() as usize))
        {
            dest[..row_bytes as usize].copy_from_slice(&source[..row_bytes as usize]);
        }
        drop(bytes);
        buffer.unmap();
        self.live()?;
        if !image.accept_readback(revision, raw) {
            return Err(RenderError::WouldBlock);
        }
        self.stats.readbacks += 1;
        Ok(())
    }
}
