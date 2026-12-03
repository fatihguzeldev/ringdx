use super::{GpuImage, image};
use crate::graphics::PixelFormat;

pub(super) fn native_clear_value(format: PixelFormat, depth: f32) -> f32 {
    let scale = match format {
        PixelFormat::Z16 => 65_535.0f64,
        PixelFormat::Z24S8 => 16_777_215.0f64,
        _ => return depth,
    };
    let quantized = (f64::from(depth) * scale + 0.5).floor() / scale;
    let encoded = quantized as f32;
    // Native clears can truncate at the D16 boundary. The next f32 remains
    // well below the following D16 midpoint and avoids truncating to the lower code.
    if format == PixelFormat::Z16 && f64::from(encoded) < quantized {
        encoded.next_up()
    } else {
        encoded
    }
}

/// Depth24PlusStencil8 has no portable linear depth representation. Convert between
/// native D24S8 words and the browser's depth representation on the GPU.
pub(super) struct Transfer {
    pack: wgpu::RenderPipeline,
    unpack: wgpu::RenderPipeline,
    unpack_float: [std::cell::OnceCell<wgpu::RenderPipeline>; 2],
    module: wgpu::ShaderModule,
    field: [std::cell::OnceCell<wgpu::RenderPipeline>; 2],
}
impl Transfer {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D packed depth transfer"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../graphics/depth24.wgsl"),
                    include_str!("depth.wgsl"),
                )
                .into(),
            ),
        });
        Self {
            pack: Self::pipeline(device, &module, None),
            unpack: Self::pipeline(
                device,
                &module,
                Some(wgpu::TextureFormat::Depth24PlusStencil8),
            ),
            unpack_float: Default::default(),
            module,
            field: Default::default(),
        }
    }

    fn pipeline(
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        unpack: Option<wgpu::TextureFormat>,
    ) -> wgpu::RenderPipeline {
        let colors = [Some(wgpu::ColorTargetState {
            format: wgpu::TextureFormat::R32Uint,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("packed depth conversion"),
            layout: None,
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("screen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: unpack.map(|format| wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(match unpack {
                    None => "pack",
                    Some(wgpu::TextureFormat::Depth24PlusStencil8) => "unpack",
                    Some(_) => "unpack_float",
                }),
                targets: if unpack.is_some() { &[] } else { &colors },
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        })
    }
    fn copy_field(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        src: &GpuImage,
        dst: &GpuImage,
        rects: &[crate::graphics::Rect],
    ) {
        let format = dst.texture.format();
        let index = usize::from(format == wgpu::TextureFormat::Depth24PlusStencil8);
        let pipeline = self.field[index].get_or_init(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("viewport background depth"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &self.module,
                    entry_point: Some("screen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.module,
                    entry_point: Some("copy_depth"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let view = src.texture.create_view(&wgpu::TextureViewDescriptor {
            aspect: wgpu::TextureAspect::DepthOnly,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &dst.view,
                depth_ops: Some(super::ops(None)),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        for r in rects {
            pass.set_scissor_rect(r.left, r.top, r.right - r.left, r.bottom - r.top);
            pass.draw(0..3, 0..1);
        }
    }
    fn words(device: &wgpu::Device, gpu: &GpuImage, usage: wgpu::TextureUsages) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("native packed D24S8"),
            size: gpu.texture.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Uint,
            usage,
            view_formats: &[],
        })
    }
    pub fn upload(
        &self,
        device: &wgpu::Device,
        queue: &crate::webgpu::Queue,
        gpu: &GpuImage,
        bytes: &[u8],
        pitch: u32,
    ) -> super::Result<()> {
        let format = gpu.texture.format();
        use wgpu::TextureFormat::{Depth24PlusStencil8, Depth32Float, Depth32FloatStencil8};
        let (stride, stencil_at) = match format {
            Depth24PlusStencil8 => (4, Some(0)),
            Depth32Float => (4, None),
            Depth32FloatStencil8 => (8, Some(4)),
            _ => return Err(crate::graphics::RenderError::Unsupported),
        };
        let (w, h) = (gpu.texture.width(), gpu.texture.height());
        let packed = Self::words(
            device,
            gpu,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let mut words = Vec::new();
        if let Some(stencil_at) = stencil_at {
            let mut stencil = Vec::new();
            stencil
                .try_reserve_exact((w * h) as usize)
                .map_err(|_| crate::graphics::RenderError::OutOfMemory)?;
            if stride == 8 {
                words
                    .try_reserve_exact((w * h * 4) as usize)
                    .map_err(|_| crate::graphics::RenderError::OutOfMemory)?;
            }
            for row in bytes.chunks(pitch as usize) {
                let row = &row[..w as usize * stride];
                stencil.extend(row[stencil_at..].iter().step_by(stride));
                if stride == 8 {
                    for texel in row.chunks_exact(stride) {
                        words.extend_from_slice(&texel[..4]);
                    }
                }
            }
            let mut dest = gpu.texture.as_image_copy();
            dest.aspect = wgpu::TextureAspect::StencilOnly;
            image::write(queue, dest, &stencil, w, w, h);
        }
        let (words, pitch) = if stride == 8 {
            (words.as_slice(), w * 4)
        } else {
            (bytes, pitch)
        };
        image::write(queue, packed.as_image_copy(), words, pitch, w, h);
        let unpack = if format == Depth24PlusStencil8 {
            &self.unpack
        } else {
            self.unpack_float[usize::from(format == Depth32FloatStencil8)]
                .get_or_init(|| Self::pipeline(device, &self.module, Some(format)))
        };
        let view = packed.create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &unpack.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &gpu.view,
                    depth_ops: Some(super::ops(Some(1.))),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(unpack);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        Ok(())
    }

    pub fn pack(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        gpu: &GpuImage,
    ) -> wgpu::Texture {
        let tex = Self::words(
            device,
            gpu,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let view = tex.create_view(&Default::default());
        let aspect = |aspect| {
            gpu.texture.create_view(&wgpu::TextureViewDescriptor {
                aspect,
                ..Default::default()
            })
        };
        let depth = aspect(wgpu::TextureAspect::DepthOnly);
        let stencil = aspect(wgpu::TextureAspect::StencilOnly);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pack.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&depth),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&stencil),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(super::attachment(
                &view,
                Some(wgpu::Color::TRANSPARENT),
            ))],
            ..Default::default()
        });
        pass.set_pipeline(&self.pack);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        tex
    }
}

impl super::Renderer {
    pub(super) fn copy_depth_field(
        &mut self,
        src: &crate::graphics::Image,
        dst: &crate::graphics::Image,
        rects: &[crate::graphics::Rect],
    ) -> super::Result<()> {
        if !src.format().is_depth()
            || !dst.format().is_depth()
            || rects.iter().any(|r| {
                r.left >= r.right
                    || r.top >= r.bottom
                    || r.right > src.width().min(dst.width())
                    || r.bottom > src.height().min(dst.height())
            })
        {
            return Err(crate::graphics::RenderError::InvalidCall);
        }
        self.live()?;
        if rects.is_empty() || src.id() == dst.id() {
            return Ok(());
        }
        let source = self.gpu(src)?;
        let target = self.gpu(dst)?;
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.depth_transfer
            .get_or_init(|| Transfer::new(&self.device))
            .copy_field(&self.device, &mut encoder, &source, &target, rects);
        self.queue.submit([encoder.finish()]);
        self.mark(dst);
        Ok(())
    }
}
