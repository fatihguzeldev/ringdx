use super::pipeline::Shaders;
use crate::graphics::{Image, PixelFormat, RenderError, TypedFormat};

pub(super) const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

#[derive(Clone)]
pub(super) struct GpuImage {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub sampled: Option<wgpu::BindGroup>,
}

impl GpuImage {
    pub fn srgb_view(&self) -> wgpu::TextureView {
        self.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(COLOR.add_srgb_suffix()),
            usage: Some(
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            ),
            ..Default::default()
        })
    }

    pub fn new(
        device: &wgpu::Device,
        shaders: &Shaders,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Self {
        let texture = surface_texture(device, extent(width, height), format, 1);
        let view = texture.create_view(&Default::default());
        let sampled = (format == COLOR).then(|| shaders.texture(device, &view));
        Self {
            texture,
            view,
            sampled,
        }
    }

    pub(super) fn prepare_xr_present(
        &mut self,
        device: &wgpu::Device,
        shaders: &Shaders,
        format: PixelFormat,
    ) {
        if format == PixelFormat::Typed(TypedFormat::Rgb10A2XrBias) && self.sampled.is_none() {
            self.sampled = Some(shaders.texture(device, &self.view));
        }
    }

    pub(super) fn multisampled(
        device: &wgpu::Device,
        image: &Image,
        format: wgpu::TextureFormat,
    ) -> Self {
        let texture = surface_texture(
            device,
            extent(image.width(), image.height()),
            format,
            image.sample_count(),
        );
        let view = texture.create_view(&Default::default());
        Self {
            texture,
            view,
            sampled: None,
        }
    }
}

fn surface_texture(
    device: &wgpu::Device,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    samples: u32,
) -> wgpu::Texture {
    let allowed = format
        .guaranteed_format_features(device.features())
        .allowed_usages;
    let mut usage = (allowed & wgpu::TextureUsages::RENDER_ATTACHMENT)
        | wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_DST
        | wgpu::TextureUsages::COPY_SRC;
    if samples == 1 && allowed.contains(wgpu::TextureUsages::STORAGE_BINDING) {
        usage |= wgpu::TextureUsages::STORAGE_BINDING;
    }
    let srgb = [COLOR.add_srgb_suffix()];
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("legacy surface"),
        size,
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: if format == COLOR { &srgb } else { &[] },
    })
}

pub(super) fn copy_layer_via_buffer(
    encoder: &mut wgpu::CommandEncoder,
    source: wgpu::TexelCopyTextureInfo<'_>,
    target: wgpu::TexelCopyTextureInfo<'_>,
    buffer: &wgpu::Buffer,
    pitch: u32,
    extent: wgpu::Extent3d,
) {
    let bridge = wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(pitch),
            rows_per_image: None,
        },
    };
    encoder.copy_texture_to_buffer(source, bridge, extent);
    encoder.copy_buffer_to_texture(bridge, target, extent);
}

pub(super) fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

pub(super) fn format(image: &Image) -> Result<wgpu::TextureFormat, RenderError> {
    Ok(match image.format() {
        PixelFormat::Z16 => wgpu::TextureFormat::Depth16Unorm,
        PixelFormat::Z24S8 => wgpu::TextureFormat::Depth24PlusStencil8,
        PixelFormat::Z32Float => wgpu::TextureFormat::Depth32Float,
        PixelFormat::Z32FloatS8 => wgpu::TextureFormat::Depth32FloatStencil8,
        PixelFormat::Typed(format @ TypedFormat::Rgb10A2XrBias) => {
            super::typed::raw_format(format).ok_or(RenderError::Unsupported)?
        }
        f if matches!(
            f,
            PixelFormat::Index8
                | PixelFormat::Compressed(_)
                | PixelFormat::PackedRgb(_)
                | PixelFormat::Typed(_)
        ) || f.lockable_plane() =>
        {
            return Err(RenderError::Unsupported);
        }
        _ => COLOR,
    })
}

#[derive(Clone, Copy)]
pub(super) enum UploadTarget<'a> {
    Surface(
        &'a GpuImage,
        &'a std::cell::OnceCell<super::depth::Transfer>,
    ),
    ColorLayer(wgpu::TexelCopyTextureInfo<'a>),
}

pub(super) fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    destination: UploadTarget<'_>,
    region: crate::graphics::Rect,
) -> Result<u64, RenderError> {
    let pitch = image.pitch() as usize;
    let width = (region.right - region.left) as usize;
    let height = (region.bottom - region.top) as usize;
    let block = image.format().bytes_per_pixel() as usize;
    let start = region.top as usize * pitch + region.left as usize * block;
    let mut target = match destination {
        UploadTarget::Surface(gpu, _) => gpu.texture.as_image_copy(),
        UploadTarget::ColorLayer(target) => target,
    };
    target.origin.x = region.left;
    target.origin.y = region.top;
    image
        .try_read(|bytes| {
            let bytes = &bytes[start..start + (height - 1) * pitch + width * block];
            let transferred = match image.format() {
                PixelFormat::Z24S8 => {
                    let UploadTarget::Surface(gpu, transfer) = destination else {
                        return Err(RenderError::Unsupported);
                    };
                    // Portable depth24plus has no CPU-copy layout. A uniform packed surface
                    // can be restored exactly by clearing the two aspects.
                    let value = &bytes[..4];
                    if !bytes
                        .chunks(pitch)
                        .all(|row| row[..width * 4].chunks_exact(4).all(|p| p == value))
                    {
                        return transfer
                            .get_or_init(|| super::depth::Transfer::new(device))
                            .upload(device, queue, gpu, bytes, pitch as u32)
                            .map(|()| (width * height * 5) as u64);
                    }
                    let n = u32::from_le_bytes(value.try_into().unwrap());
                    let mut encoder = device.create_command_encoder(&Default::default());
                    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &gpu.view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear((n >> 8) as f32 / 16777215.),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(n & 255),
                                store: wgpu::StoreOp::Store,
                            }),
                        }),
                        ..Default::default()
                    }));
                    queue.submit([encoder.finish()]);
                    0
                }
                PixelFormat::Z16 | PixelFormat::Argb8888 | PixelFormat::Argb8888Srgb => {
                    let mut dest = target;
                    if image.format() == PixelFormat::Z16 {
                        dest.aspect = wgpu::TextureAspect::DepthOnly;
                    }
                    let block = image.format().bytes_per_pixel() as usize;
                    if pitch.is_multiple_of(block) && (height == 1 || pitch / 2 <= width * block) {
                        write(
                            queue,
                            dest,
                            bytes,
                            pitch as u32,
                            width as u32,
                            height as u32,
                        );
                        bytes.len() as u64
                    } else {
                        let row = width * block;
                        let mut packed = Vec::new();
                        packed
                            .try_reserve_exact(row * height)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        for line in bytes.chunks(pitch) {
                            packed.extend_from_slice(&line[..row]);
                        }
                        write(
                            queue,
                            dest,
                            &packed,
                            row as u32,
                            width as u32,
                            height as u32,
                        );
                        packed.len() as u64
                    }
                }
                PixelFormat::Z32Float | PixelFormat::Z32FloatS8 => {
                    let UploadTarget::Surface(gpu, transfer) = destination else {
                        return Err(RenderError::Unsupported);
                    };
                    transfer
                        .get_or_init(|| super::depth::Transfer::new(device))
                        .upload(device, queue, gpu, bytes, pitch as u32)?;
                    (width * height * block) as u64
                }
                PixelFormat::Typed(format)
                    if format.packed16_channels().is_some() || format.is_rgb32() =>
                {
                    let row_bytes = width * 16;
                    let mut converted = Vec::new();
                    converted
                        .try_reserve_exact(row_bytes * height)
                        .map_err(|_| RenderError::OutOfMemory)?;
                    let alpha = super::typed::Layout::select(format, device.features())
                        .and_then(super::typed::Layout::rgb32_alpha);
                    for row in bytes.chunks(pitch) {
                        let row = &row[..width * block];
                        if let Some(alpha) = alpha {
                            super::typed::append_rgb32(row, alpha, &mut converted);
                        } else {
                            super::typed::append_packed16(format, row, &mut converted);
                        }
                    }
                    write(
                        queue,
                        target,
                        &converted,
                        row_bytes as u32,
                        width as u32,
                        height as u32,
                    );
                    converted.len() as u64
                }
                PixelFormat::Typed(_) => {
                    write(
                        queue,
                        target,
                        bytes,
                        pitch as u32,
                        width as u32,
                        height as u32,
                    );
                    bytes.len() as u64
                }
                pixel_format => {
                    let mut bgra = Vec::new();
                    bgra.try_reserve_exact(width * height * 4)
                        .map_err(|_| RenderError::OutOfMemory)?;
                    let bytes_per_pixel = pixel_format.bytes_per_pixel() as usize;
                    for row in bytes.chunks(pitch) {
                        for pixel in row[..width * bytes_per_pixel].chunks_exact(bytes_per_pixel) {
                            bgra.extend_from_slice(
                                &if pixel_format.is_bump() {
                                    pixel_format.bump_bgra(pixel)
                                } else {
                                    pixel_format.bgra(pixel, &[])
                                }
                                .ok_or(RenderError::Unsupported)?,
                            );
                        }
                    }
                    write(
                        queue,
                        target,
                        &bgra,
                        width as u32 * 4,
                        width as u32,
                        height as u32,
                    );
                    bgra.len() as u64
                }
            };
            Ok(transferred)
        })
        .map_err(|_| RenderError::WouldBlock)?
}

pub(super) fn write(
    queue: &wgpu::Queue,
    dest: wgpu::TexelCopyTextureInfo<'_>,
    bytes: &[u8],
    pitch: u32,
    width: u32,
    height: u32,
) {
    queue.write_texture(
        dest,
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(pitch),
            rows_per_image: None,
        },
        extent(width, height),
    );
}

pub(super) fn green_bits(format: PixelFormat) -> u8 {
    match format {
        PixelFormat::Rgb555 => 5,
        PixelFormat::Rgb565 => 6,
        _ => 0,
    }
}
