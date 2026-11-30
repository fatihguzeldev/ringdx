use super::{GpuImage, WebGpu, extent, pipeline::fullscreen_pipeline};
use crate::graphics::{Rect, Texture};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Planes(HashMap<(wgpu::TextureFormat, &'static str), wgpu::RenderPipeline>);

impl Planes {
    fn get(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        entry: &'static str,
        output: Option<wgpu::TextureFormat>,
    ) -> &wgpu::RenderPipeline {
        self.0.entry((format, entry)).or_insert_with(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ringdx depth/stencil transfer"),
                source: wgpu::ShaderSource::Wgsl(include_str!("depth.wgsl").into()),
            });
            let depth = output.is_none().then(|| {
                let face = wgpu::StencilFaceState {
                    pass_op: wgpu::StencilOperation::Replace,
                    ..Default::default()
                };
                wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(entry == "write_depth"),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: if entry == "write_stencil" {
                        wgpu::StencilState {
                            front: face,
                            back: face,
                            read_mask: 255,
                            write_mask: 255,
                        }
                    } else {
                        Default::default()
                    },
                    bias: Default::default(),
                }
            });
            fullscreen_pipeline(
                device,
                "ringdx depth/stencil plane",
                1,
                (&shader, &shader),
                entry,
                output,
                depth,
            )
        })
    }
}

impl WebGpu {
    pub(super) fn write_plane(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &Texture,
        rect: Rect,
        stencil: bool,
        values: &[u32],
    ) {
        let target = self.image(texture);
        let size = extent(rect.width(), rect.height());
        let input = GpuImage::new(
            &self.device,
            size,
            wgpu::TextureFormat::R32Uint,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            "ringdx plane upload",
        );
        self.queue.write_texture(
            input.texture.as_image_copy(),
            bytemuck::cast_slice(values),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(rect.width() * 4),
                rows_per_image: Some(rect.height()),
            },
            size,
        );
        let entry = if stencil {
            "write_stencil"
        } else {
            "write_depth"
        };
        let pipeline = self
            .plane_pipelines
            .get(&self.device, target.format, entry, None);
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ringdx plane upload"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[binding(0, &input.view)],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ringdx write depth/stencil"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.view,
                depth_ops: (!stencil).then_some(load_store()),
                stencil_ops: stencil.then_some(load_store()),
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.set_viewport(
            rect.left as f32,
            rect.top as f32,
            rect.width() as f32,
            rect.height() as f32,
            0.,
            1.,
        );
        if stencil {
            let mut references = [false; 256];
            for &v in values {
                references[v as usize] = true;
            }
            for (value, _) in references
                .iter()
                .enumerate()
                .filter(|(_, present)| **present)
            {
                let reference = value as u32;
                pass.set_stencil_reference(reference);
                pass.draw(0..3, reference..reference + 1);
            }
        } else {
            pass.draw(0..3, 0..1);
        }
    }

    pub(super) fn read_planes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &Texture,
    ) -> GpuImage {
        let input = self.image(texture);
        let output = GpuImage::new(
            &self.device,
            input.texture.size(),
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "ringdx packed depth readback",
        );
        let entry = match input.format {
            wgpu::TextureFormat::Depth16Unorm => "read16",
            wgpu::TextureFormat::Depth24PlusStencil8 => "read24",
            _ => "read32",
        };
        let pipeline =
            self.plane_pipelines
                .get(&self.device, input.format, entry, Some(output.format));
        let view = |aspect| {
            input.texture.create_view(&wgpu::TextureViewDescriptor {
                aspect,
                format: input.format.aspect_specific_format(aspect),
                ..Default::default()
            })
        };
        let depth = view(wgpu::TextureAspect::DepthOnly);
        let stencil = (entry == "read24").then(|| view(wgpu::TextureAspect::StencilOnly));
        let mut entries = vec![binding(1, &depth)];
        if let Some(view) = stencil.as_ref() {
            entries.push(binding(2, view));
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ringdx depth readback"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ringdx pack depth/stencil"),
            color_attachments: &[Some(
                output.color_attachment(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
            )],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        output
    }
}

fn binding(index: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding: index,
        resource: wgpu::BindingResource::TextureView(view),
    }
}
fn load_store<T>() -> wgpu::Operations<T> {
    wgpu::Operations {
        load: wgpu::LoadOp::Load,
        store: wgpu::StoreOp::Store,
    }
}
