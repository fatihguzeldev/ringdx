use super::{GpuImage, Renderer, Result, image};
use crate::graphics::{Image, PixelFormat, RenderError};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn copy_cast(
        &mut self,
        source: &Image,
        source_gpu: &GpuImage,
        dest: &Image,
        dest_gpu: &GpuImage,
    ) -> Result<()> {
        let format = source_gpu.texture.format();
        let block = format
            .block_copy_size(None)
            .ok_or(RenderError::Unsupported)?;
        let dest_format = dest_gpu.texture.format();
        if format.block_dimensions() != (1, 1)
            || dest_gpu.texture.format().block_dimensions() != (1, 1)
        {
            return Err(RenderError::Unsupported);
        }
        let encoding = |image: &Image, format: wgpu::TextureFormat| match (format, image.format()) {
            (image::COLOR, PixelFormat::Abgr8888 | PixelFormat::Abgr8888Srgb) => 1,
            (image::COLOR, PixelFormat::Rg8Unorm) => 2,
            (image::COLOR, PixelFormat::R8Unorm) => 3,
            _ => 0,
        };
        let source_encoding = encoding(source, format);
        let dest_encoding = encoding(dest, dest_format);
        if let PixelFormat::Typed(typed) = dest.format()
            && typed.is_rgb32()
        {
            if block != 16 || dest_format.block_copy_size(None) != Some(16) {
                return Err(RenderError::Unsupported);
            }
            let alpha = if typed.is_integer() {
                1
            } else {
                1.0f32.to_bits()
            };
            return self.copy_cast_words(
                [source_gpu, dest_gpu],
                [dest.width(), dest.height()],
                [16, 16],
                [0, alpha],
            );
        }
        if source_encoding != 0 || dest_encoding != 0 {
            let dest_bytes = dest_format
                .block_copy_size(None)
                .ok_or(RenderError::Unsupported)?;
            return self.copy_cast_words(
                [source_gpu, dest_gpu],
                [dest.width(), dest.height()],
                [block, dest_bytes],
                [source_encoding, dest_encoding],
            );
        }
        if Some(block) != dest_format.block_copy_size(None)
            || block != source.format().block_bytes()
            || block != dest.format().block_bytes()
        {
            return Err(RenderError::Unsupported);
        }
        let pitch = (block * dest.width()).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let rows =
            (self.limits.max_buffer_size / u64::from(pitch)).min(u64::from(dest.height())) as u32;
        if rows == 0 {
            return Err(RenderError::OutOfMemory);
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D typeless cast transfer"),
            size: u64::from(pitch) * u64::from(rows),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for top in (0..dest.height()).step_by(rows as usize) {
            let mut from = source_gpu.texture.as_image_copy();
            from.origin.y = top;
            let mut to = dest_gpu.texture.as_image_copy();
            to.origin.y = top;
            let extent = image::extent(dest.width(), rows.min(dest.height() - top));
            image::copy_layer_via_buffer(&mut encoder, from, to, &buffer, pitch, extent);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    fn copy_cast_words(
        &mut self,
        [source, dest]: [&GpuImage; 2],
        [width, height]: [u32; 2],
        bytes: [u32; 2],
        encodings: [u32; 2],
    ) -> Result<()> {
        if bytes != [16, 16] && bytes.into_iter().any(|count| !matches!(count, 1 | 2 | 4)) {
            return Err(RenderError::Unsupported);
        }
        let pitches =
            bytes.map(|count| (count * width).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
        let max_buffer = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size);
        let rows =
            (max_buffer / u64::from(pitches[0].max(pitches[1]))).min(u64::from(height)) as u32;
        if rows == 0 {
            return Err(RenderError::OutOfMemory);
        }
        let buffers = pitches.map(|pitch| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D color cast rows"),
                size: u64::from(pitch) * u64::from(rows),
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let copy_info = |index: usize| wgpu::TexelCopyBufferInfo {
            buffer: &buffers[index],
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitches[index]),
                rows_per_image: None,
            },
        };
        let pipeline = self.cast_words.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::include_wgsl!("cast.wgsl"));
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Direct3D color cast texels"),
                    layout: None,
                    module: &module,
                    entry_point: Some("cast_pixels"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for top in (0..height).step_by(rows as usize) {
            let count = (height - top).min(rows);
            let extent = image::extent(width, count);
            let mut from = source.texture.as_image_copy();
            from.origin.y = top;
            encoder.copy_texture_to_buffer(from, copy_info(0), extent);
            let constants = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D color cast rows"),
                    contents: bytemuck::bytes_of(&[
                        [width, count, pitches[0] / 4, pitches[1] / 4],
                        [bytes[0], bytes[1], encodings[0], encodings[1]],
                    ]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D color cast resources"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffers[0].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: buffers[1].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: constants.as_entire_binding(),
                    },
                ],
            });
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                let pixels_per_invocation = (4 / bytes[1]).max(1);
                pass.dispatch_workgroups(
                    width.div_ceil(8 * pixels_per_invocation),
                    count.div_ceil(8),
                    1,
                );
            }
            let mut to = dest.texture.as_image_copy();
            to.origin.y = top;
            encoder.copy_buffer_to_texture(copy_info(1), to, extent);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }
}
