use super::{Renderer, Result, depth, image};
use crate::graphics::{DeviceLoss, Image, PixelFormat, RenderError, TypedFormat};

pub(super) type QueryReadback<T> = Box<dyn FnOnce(Result<T>) + Send>;

pub(super) struct MapTransfer {
    buffer: wgpu::Buffer,
    ready: futures_channel::oneshot::Receiver<Result<()>>,
}

impl MapTransfer {
    pub(super) fn new(buffer: wgpu::Buffer) -> Self {
        let (done, ready) = futures_channel::oneshot::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |status| {
                let _ = done.send(status.map_err(|_| RenderError::DeviceLost));
            });
        Self { buffer, ready }
    }

    pub(super) fn poll(&mut self) -> Result<bool> {
        self.ready
            .try_recv()
            .map_err(|_| RenderError::DeviceLost)?
            .transpose()
            .map(|status| status.is_some())
    }

    pub(super) async fn wait(&mut self, device_loss: &DeviceLoss) -> Result<()> {
        device_loss
            .while_live(&mut self.ready)
            .await?
            .map_err(|_| RenderError::DeviceLost)?
    }

    pub(super) fn read<T>(self, decode: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
        let result = {
            let bytes = self
                .buffer
                .slice(..)
                .get_mapped_range()
                .map_err(|_| RenderError::DeviceLost)?;
            decode(&bytes)
        };
        self.buffer.unmap();
        result
    }
}

pub(super) struct ImageReadback {
    map: MapTransfer,
    revision: u64,
    layout: PixelLayout,
}

enum PixelLayout {
    Blocks {
        row: u32,
        pitch: u32,
        rows: u32,
    },
    Linear {
        row: u32,
        pitch: u32,
        depth_size: u64,
        stencil_pitch: u32,
        packed16: Option<TypedFormat>,
        rgb32: bool,
        separate_stencil: bool,
    },
}

impl ImageReadback {
    pub(super) fn blocks(
        buffer: wgpu::Buffer,
        revision: u64,
        row: u32,
        pitch: u32,
        rows: u32,
    ) -> Self {
        Self {
            map: MapTransfer::new(buffer),
            revision,
            layout: PixelLayout::Blocks { row, pitch, rows },
        }
    }
}

impl Renderer {
    pub(super) fn query_snapshot<const N: usize, T: 'static>(
        &self,
        source: wgpu::Buffer,
        decode: fn([u8; N]) -> T,
    ) -> impl FnOnce(QueryReadback<T>) + use<N, T> {
        let device = self.device.clone();
        let queue = self.queue.clone();
        move |complete| {
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D query readback"),
                size: N as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(&source, 0, &staging, 0, N as u64);
            queue.submit([encoder.finish()]);
            let data = staging.clone();
            staging
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |status| {
                    let mapped = status.is_ok();
                    let value = status.map_err(|_| RenderError::DeviceLost).and_then(|()| {
                        let bytes = data
                            .slice(..)
                            .get_mapped_range()
                            .map_err(|_| RenderError::DeviceLost)?;
                        let mut value = [0; N];
                        value.copy_from_slice(&bytes);
                        Ok(value)
                    });
                    if mapped {
                        data.unmap();
                    }
                    complete(value.map(decode));
                });
        }
    }

    pub async fn readback(&mut self, image: &Image) -> Result<()> {
        if let Some(mut pending) = self.image_readback(image)? {
            pending.map.wait(&self.device_loss).await?;
            self.finish_image_readback(image, pending)?;
        }
        Ok(())
    }

    pub(super) fn poll_image_readback(&mut self, image: &Image) -> Result<()> {
        let Some(mut pending) = self.image_readback(image)? else {
            return Ok(());
        };
        if pending.map.poll()? {
            return self.finish_image_readback(image, pending);
        }
        if self.image_readbacks.len() == self.image_readbacks.capacity() {
            self.prune_image_readbacks();
            self.image_readbacks
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
        }
        self.image_readbacks
            .insert(image.id(), (image.downgrade(), pending));
        Err(RenderError::WouldBlock)
    }

    pub(super) fn prune_image_readbacks(&mut self) {
        self.image_readbacks.retain(|_, (owner, pending)| {
            owner
                .upgrade()
                .is_some_and(|image| image.revision() == pending.revision)
        });
    }

    fn image_readback(&mut self, image: &Image) -> Result<Option<ImageReadback>> {
        self.live()?;
        if image.format().is_depth() && image.sample_count() != 1 {
            return Err(RenderError::Unsupported);
        }
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        let pending = self.image_readbacks.remove(&image.id());
        if image.cpu_is_current() {
            return Ok(None);
        }
        if let Some((owner, pending)) = pending
            && owner.same_interpretation(image)
            && pending.revision == image.revision()
        {
            return Ok(Some(pending));
        }
        if super::blocks::supported(image.format()) {
            self.queue_block_readback(image).map(Some)
        } else {
            self.queue_image_readback(image).map(Some)
        }
    }

    fn queue_image_readback(&mut self, image: &Image) -> Result<ImageReadback> {
        let gpu = self.gpu(image)?;
        self.flush()?;
        let revision = image.revision();
        let separate_stencil = image.format() == PixelFormat::Z32FloatS8;
        let depth =
            matches!(image.format(), PixelFormat::Z16 | PixelFormat::Z32Float) || separate_stencil;

        let packed16 = match image.format() {
            PixelFormat::Typed(format) if format.packed16_channels().is_some() => Some(format),
            _ => None,
        };
        let rgb32 = matches!(image.format(), PixelFormat::Typed(format) if format.is_rgb32());
        let pixel_bytes = if packed16.is_some() || rgb32 {
            16
        } else if separate_stencil {
            4
        } else if depth || matches!(image.format(), PixelFormat::Typed(_)) {
            image.format().bytes_per_pixel()
        } else {
            4
        };
        let row = image.width() * pixel_bytes;
        let pitch = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let depth_size = u64::from(pitch) * u64::from(image.height());
        let stencil_pitch = image
            .width()
            .next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let stencil_size = u64::from(stencil_pitch) * u64::from(image.height());
        let unused = self.images.get(&image.id()).and_then(|r| r.unused.get());
        let size = depth_size
            + if separate_stencil || unused.is_some() {
                stencil_size
            } else {
                0
            };
        if size > self.limits.max_buffer_size {
            return Err(RenderError::OutOfMemory);
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("explicit surface readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let packed = (image.format() == PixelFormat::Z24S8).then(|| {
            self.depth_transfer
                .get_or_init(|| depth::Transfer::new(&self.device))
                .pack(&self.device, &mut encoder, &gpu)
        });
        let mut source = packed.as_ref().unwrap_or(&gpu.texture).as_image_copy();
        if depth {
            source.aspect = wgpu::TextureAspect::DepthOnly
        }
        encoder.copy_texture_to_buffer(
            source,
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            image::extent(image.width(), image.height()),
        );
        if separate_stencil || unused.is_some() {
            if let Some(plane) = unused {
                source = plane.as_image_copy();
            } else {
                source.aspect = wgpu::TextureAspect::StencilOnly;
            }
            encoder.copy_texture_to_buffer(
                source,
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: depth_size,
                        bytes_per_row: Some(stencil_pitch),
                        rows_per_image: None,
                    },
                },
                image::extent(image.width(), image.height()),
            );
        }
        self.queue.submit([encoder.finish()]);
        Ok(ImageReadback {
            map: MapTransfer::new(buffer),
            revision,
            layout: PixelLayout::Linear {
                row,
                pitch,
                depth_size,
                stencil_pitch,
                packed16,
                rgb32,
                separate_stencil,
            },
        })
    }

    fn finish_image_readback(&mut self, image: &Image, pending: ImageReadback) -> Result<()> {
        self.live()?;
        if image.leased() || image.revision() != pending.revision {
            return Err(RenderError::WouldBlock);
        }
        let accepted = pending.map.read(|bytes| {
            let plane = match pending.layout {
                PixelLayout::Linear {
                    depth_size,
                    stencil_pitch,
                    separate_stencil: false,
                    ..
                } if bytes.len() > depth_size as usize => {
                    Some((&bytes[depth_size as usize..], stencil_pitch as usize))
                }
                _ => None,
            };
            let native = pending.layout.decode(image, bytes)?;
            Ok(if plane.is_some() {
                image.accept_native_readback(pending.revision, native, plane)
            } else {
                image.accept_readback(pending.revision, native)
            })
        })?;
        if !accepted {
            return Err(RenderError::WouldBlock);
        }
        self.stats.readbacks += 1;
        Ok(())
    }
}

impl PixelLayout {
    fn decode(self, image: &Image, bytes: &[u8]) -> Result<Vec<u8>> {
        let Self::Linear {
            row,
            pitch,
            depth_size,
            stencil_pitch,
            packed16,
            rgb32,
            separate_stencil,
        } = self
        else {
            let Self::Blocks { row, pitch, rows } = self else {
                unreachable!()
            };
            let length = image.pitch() as usize * rows as usize;
            let mut raw = Vec::new();
            raw.try_reserve_exact(length)
                .map_err(|_| RenderError::OutOfMemory)?;
            raw.resize(length, 0);
            for (source, dest) in bytes
                .chunks_exact(pitch as usize)
                .zip(raw.chunks_exact_mut(image.pitch() as usize))
            {
                dest[..row as usize].copy_from_slice(&source[..row as usize]);
            }
            return Ok(raw);
        };
        let length = image.pitch() as usize * image.height() as usize;
        let mut native = Vec::new();
        native
            .try_reserve_exact(length)
            .map_err(|_| RenderError::OutOfMemory)?;
        native.resize(length, 0);
        for (y, (src, dst)) in bytes[..depth_size as usize]
            .chunks_exact(pitch as usize)
            .zip(native.chunks_exact_mut(image.pitch() as usize))
            .enumerate()
        {
            let green = image::green_bits(image.format());
            if separate_stencil {
                let stencil = depth_size as usize + y * stencil_pitch as usize;
                for ((depth, dest), &stencil) in src
                    .chunks_exact(4)
                    .zip(dst.chunks_exact_mut(8))
                    .zip(&bytes[stencil..stencil + image.width() as usize])
                {
                    dest[..4].copy_from_slice(depth);
                    dest[4] = stencil;
                }
            } else if let Some(format) = packed16 {
                for (raw, dest) in src.chunks_exact(16).zip(dst.chunks_exact_mut(2)) {
                    let color = std::array::from_fn(|lane| {
                        f32::from_le_bytes(raw[lane * 4..][..4].try_into().unwrap())
                    });
                    let bits = format.encode_packed16(color);
                    dest.copy_from_slice(&bits.to_le_bytes());
                }
            } else if rgb32 {
                for (raw, dest) in src.chunks_exact(16).zip(dst.chunks_exact_mut(12)) {
                    dest.copy_from_slice(&raw[..12]);
                }
            } else if green != 0 {
                for (p, q) in src
                    .chunks_exact(4)
                    .take(image.width() as usize)
                    .zip(dst.chunks_exact_mut(2))
                {
                    let channel =
                        |c: u8, bits: u8| (u16::from(c) * ((1u16 << bits) - 1) + 127) / 255;
                    let word = channel(p[0], 5)
                        | (channel(p[1], green) << 5)
                        | (channel(p[2], 5) << (5 + green));
                    q.copy_from_slice(&word.to_le_bytes());
                }
            } else if matches!(
                image.format(),
                PixelFormat::Abgr8888 | PixelFormat::Abgr8888Srgb
            ) {
                for (p, q) in src
                    .chunks_exact(4)
                    .take(image.width() as usize)
                    .zip(dst.chunks_exact_mut(4))
                {
                    q.copy_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
            } else if image.format() == PixelFormat::Bgr24 {
                for (p, q) in src
                    .chunks_exact(4)
                    .take(image.width() as usize)
                    .zip(dst.chunks_exact_mut(3))
                {
                    q.copy_from_slice(&p[..3])
                }
            } else if matches!(
                image.format(),
                PixelFormat::R8Unorm | PixelFormat::Rg8Unorm | PixelFormat::A8Unorm
            ) {
                let channels: &[usize] = match image.format() {
                    PixelFormat::R8Unorm => &[2],
                    PixelFormat::Rg8Unorm => &[2, 1],
                    _ => &[3],
                };
                for (pixel, native) in src
                    .chunks_exact(4)
                    .take(image.width() as usize)
                    .zip(dst.chunks_exact_mut(channels.len()))
                {
                    for (&channel, native) in channels.iter().zip(native) {
                        *native = pixel[channel];
                    }
                }
            } else {
                dst[..row as usize].copy_from_slice(&src[..row as usize]);
            }
        }
        Ok(native)
    }
}
