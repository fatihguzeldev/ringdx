use super::{Renderer, Result, image};
use crate::graphics::{Image, PixelFormat, Rect, RenderError};
use std::cell::OnceCell;

pub(super) struct PlaneWriter {
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    bindings: wgpu::BindGroupLayout,
    depth: [OnceCell<wgpu::RenderPipeline>; 2],
    stencil: [OnceCell<wgpu::RenderPipeline>; 9],
}
impl PlaneWriter {
    fn new(device: &wgpu::Device) -> Self {
        let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("depth plane"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        Self {
            module: device.create_shader_module(wgpu::include_wgsl!("depth_plane.wgsl")),
            bindings,
            layout,
            depth: Default::default(),
            stencil: Default::default(),
        }
    }
    fn pipeline(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        bit: Option<u32>,
    ) -> &wgpu::RenderPipeline {
        let cache = match bit {
            Some(index) => &self.stencil[index as usize],
            None => &self.depth[usize::from(format == wgpu::TextureFormat::Depth24PlusStencil8)],
        };
        cache.get_or_init(|| {
            let stencil = bit.map_or_else(Default::default, |i| {
                let face = wgpu::StencilFaceState {
                    pass_op: wgpu::StencilOperation::Replace,
                    ..Default::default()
                };
                wgpu::StencilState {
                    front: face,
                    back: face,
                    read_mask: 0xff,
                    write_mask: if i < 8 { 1 << i } else { 0xff },
                }
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("update one depth/stencil plane"),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: &self.module,
                    entry_point: Some("screen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(bit.is_none()),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil,
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.module,
                    entry_point: Some(if bit.is_some() { "stencil" } else { "depth" }),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}
impl Renderer {
    pub(super) fn upload_depth_plane(
        &mut self,
        target: &Image,
        rect: Rect,
        stencil: bool,
        words: &[u32],
    ) -> Result<()> {
        if !matches!(target.format(), PixelFormat::Z16 | PixelFormat::Z24S8)
            || (stencil && target.format() != PixelFormat::Z24S8)
            || rect.left >= rect.right
            || rect.top >= rect.bottom
            || rect.right > target.width()
            || rect.bottom > target.height()
        {
            return Err(RenderError::InvalidCall);
        }
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if words.len() as u64 != u64::from(w) * u64::from(h) {
            return Err(RenderError::InvalidCall);
        }
        self.live()?;
        let gpu = self.gpu(target)?;
        self.flush()?;
        let source = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("incoming depth plane"),
            size: image::extent(w, h),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Uint,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        image::write(
            &self.queue,
            source.as_image_copy(),
            bytemuck::cast_slice(words),
            w * 4,
            w,
            h,
        );
        let writer = self
            .plane_writer
            .get_or_init(|| PlaneWriter::new(&self.device));
        let view = source.create_view(&Default::default());
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &writer.bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &gpu.view,
                    depth_ops: (!stencil).then(|| super::ops(None)),
                    stencil_ops: stencil.then(|| super::ops(None)),
                }),
                ..Default::default()
            });
            pass.set_viewport(
                rect.left as f32,
                rect.top as f32,
                w as f32,
                h as f32,
                0.,
                1.,
            );
            pass.set_bind_group(0, &group, &[]);
            if stencil {
                // Clear only this rectangle, then replace each set bit. The attachment's
                // depth aspect is read-only for this entire pass.
                for bit in (0..=8).rev() {
                    pass.set_pipeline(writer.pipeline(
                        &self.device,
                        gpu.texture.format(),
                        Some(bit),
                    ));
                    pass.set_stencil_reference(if bit == 8 { 0 } else { 255 });
                    pass.draw(0..3, bit..bit + 1);
                }
            } else {
                pass.set_pipeline(writer.pipeline(&self.device, gpu.texture.format(), None));
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.stats.texture_uploads += 1;
        self.stats.texture_bytes_uploaded += words.len() as u64 * 4;
        self.mark(target);
        Ok(())
    }
}
