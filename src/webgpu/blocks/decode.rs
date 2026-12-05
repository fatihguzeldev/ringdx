use super::{Renderer, Result, image};
use crate::graphics::{CompressedFormat, PackedRgbFormat, PixelFormat, Rect, RenderError};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(in crate::webgpu) fn decode_integer_blocks(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        raw: &wgpu::Texture,
        decoded: &[(PixelFormat, wgpu::Texture)],
        region: Rect,
    ) -> Result<()> {
        let source = raw.create_view(&Default::default());
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        for (format, target) in decoded {
            let (mode, bytes) = match format {
                PixelFormat::Compressed(CompressedFormat::Bc1Unorm) => (1, 4u32),
                PixelFormat::Compressed(CompressedFormat::Bc2Unorm) => (2, 4),
                PixelFormat::Compressed(CompressedFormat::Bc3Unorm) => (3, 4),
                PixelFormat::Compressed(CompressedFormat::Bc4Unorm) => (4, 1),
                PixelFormat::Compressed(CompressedFormat::Bc4Snorm) => (5, 2),
                PixelFormat::Compressed(CompressedFormat::Bc5Unorm) => (6, 2),
                PixelFormat::Compressed(CompressedFormat::Bc5Snorm) => (7, 4),
                PixelFormat::Compressed(CompressedFormat::Bc6hUf16) => (8, 8),
                PixelFormat::Compressed(CompressedFormat::Bc6hSf16) => (9, 8),
                PixelFormat::Compressed(CompressedFormat::Bc7Unorm) => (11, 4),
                PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm)
                    if raw.format() == wgpu::TextureFormat::Rgba8Uint =>
                {
                    (10, 4)
                }
                _ => return Err(RenderError::Unsupported),
            };
            let (decoder, entry, code) = match mode {
                8 | 9 => (
                    1,
                    "decode_bc6h",
                    concat!(include_str!("decode.wgsl"), include_str!("bc6h.wgsl")),
                ),
                11 => (
                    2,
                    "decode_bc7",
                    concat!(include_str!("decode.wgsl"), include_str!("bc7.wgsl")),
                ),
                _ => (0, "decode_blocks", include_str!("decode.wgsl")),
            };
            let block_dispatch = decoder != 0;
            let pipeline = self.block_surfaces.decoders[decoder].get_or_insert_with(|| {
                let module = self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("D3D11 block texture interpretation"),
                        source: wgpu::ShaderSource::Wgsl(code.into()),
                    });
                self.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("D3D11 block texture interpretation"),
                        layout: None,
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            });
            let layout = pipeline.get_bind_group_layout(0);
            let pitch = (width * bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let max_size = self
                .limits
                .max_buffer_size
                .min(self.limits.max_storage_buffer_binding_size)
                .min(16 << 20);
            let row_limit = (max_size / u64::from(pitch)) as u32;
            let tile_rows = if block_dispatch && row_limit < height {
                row_limit / 4 * 4
            } else {
                height.min(row_limit)
            };
            if tile_rows == 0 {
                return Err(RenderError::OutOfMemory);
            }
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("D3D11 block texture decoded rows"),
                size: u64::from(pitch) * u64::from(tile_rows),
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            for first in (0..height).step_by(tile_rows as usize) {
                let count = tile_rows.min(height - first);
                let params = [
                    [region.left, region.top + first, width, count],
                    [pitch / 4, mode, bytes, 0],
                ];
                let uniforms = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("D3D11 block decode tile"),
                        contents: bytemuck::bytes_of(&params),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("D3D11 block decode bindings"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&source),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: uniforms.as_entire_binding(),
                        },
                    ],
                });
                {
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    let [groups_x, groups_y] = if block_dispatch {
                        [width.div_ceil(32), count.div_ceil(32)]
                    } else {
                        [(width * bytes).div_ceil(32), count.div_ceil(8)]
                    };
                    pass.dispatch_workgroups(groups_x, groups_y, 1);
                }
                let mut to = target.as_image_copy();
                to.origin.x = region.left;
                to.origin.y = region.top + first;
                encoder.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(pitch),
                            rows_per_image: None,
                        },
                    },
                    to,
                    image::extent(width, count),
                );
            }
        }
        Ok(())
    }
}
