use super::pipeline::Shaders;
use crate::graphics::{Image, PixelFormat, RenderError};

pub(super) const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

#[derive(Clone)]
pub(super) struct GpuImage {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub sampled: Option<wgpu::BindGroup>,
}

impl GpuImage {
    pub fn new(
        device: &wgpu::Device,
        shaders: &Shaders,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Self {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("legacy surface"),
            size: extent(width, height),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let sampled = (!format.is_depth_stencil_format()).then(|| shaders.texture(device, &view));
        Self {
            texture,
            view,
            sampled,
        }
    }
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
        PixelFormat::Index8 => return Err(RenderError::Unsupported),
        _ => COLOR,
    })
}

pub(super) fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    gpu: &GpuImage,
    transfer: &std::cell::OnceCell<super::depth::Transfer>,
    region: crate::graphics::Rect,
) -> Result<u64, RenderError> {
    let pitch = image.pitch() as usize;
    let width = (region.right - region.left) as usize;
    let height = (region.bottom - region.top) as usize;
    let block = image.format().bytes_per_pixel() as usize;
    let start = region.top as usize * pitch + region.left as usize * block;
    let mut target = gpu.texture.as_image_copy();
    target.origin.x = region.left;
    target.origin.y = region.top;
    image
        .try_read(|bytes| {
            let bytes = &bytes[start..start + (height - 1) * pitch + width * block];
            let transferred = match image.format() {
                PixelFormat::Z24S8 => {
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
                PixelFormat::Z16 | PixelFormat::Argb8888 => {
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
                pixel_format => {
                    let mut bgra = Vec::new();
                    bgra.try_reserve_exact(width * height * 4)
                        .map_err(|_| RenderError::OutOfMemory)?;
                    let bytes_per_pixel = pixel_format.bytes_per_pixel() as usize;
                    for row in bytes.chunks(pitch) {
                        for pixel in row[..width * bytes_per_pixel].chunks_exact(bytes_per_pixel) {
                            let bgr = match pixel_format {
                                PixelFormat::Xrgb8888 | PixelFormat::Bgr24 => {
                                    [pixel[0], pixel[1], pixel[2]]
                                }
                                PixelFormat::Rgb555 | PixelFormat::Rgb565 => {
                                    let p = u32::from(u16::from_le_bytes([pixel[0], pixel[1]]));
                                    let green_bits = if pixel_format == PixelFormat::Rgb565 {
                                        6
                                    } else {
                                        5
                                    };
                                    let green_mask = (1 << green_bits) - 1;
                                    [
                                        (((p & 31) * 255 + 15) / 31) as u8,
                                        ((((p >> 5) & green_mask) * 255 + green_mask / 2)
                                            / green_mask)
                                            as u8,
                                        ((((p >> (5 + green_bits)) & 31) * 255 + 15) / 31) as u8,
                                    ]
                                }
                                _ => return Err(RenderError::Unsupported),
                            };
                            bgra.extend_from_slice(&[bgr[0], bgr[1], bgr[2], 255]);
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
