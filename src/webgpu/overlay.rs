use super::stream::{Stream, UploadContext};
use super::{Renderer, Result, image};
use crate::graphics::{
    PixelFormat, RenderError, TypedFormat,
    overlay::{Composite, Overlay, Quad},
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Cache {
    instances: Stream,
    pipelines: HashMap<(Composite, bool), wgpu::RenderPipeline>,
    fixed: Option<(wgpu::TextureView, wgpu::Sampler)>,
}

impl Cache {
    pub(super) fn len(&self) -> usize {
        self.pipelines.len()
    }
}

fn pipeline(device: &wgpu::Device, op: Composite, opaque: bool) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::include_wgsl!("overlay.wgsl"));
    let add = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    let blend = match op {
        Composite::SourceOver => Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        Composite::Copy => None,
        Composite::Min => {
            let component = wgpu::BlendComponent {
                operation: wgpu::BlendOperation::Min,
                ..add
            };
            Some(wgpu::BlendState {
                color: component,
                alpha: component,
            })
        }
        Composite::Add => Some(wgpu::BlendState {
            color: add,
            alpha: add,
        }),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ordered image overlay"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(if op == Composite::Min {
                "min_color"
            } else {
                "fs"
            }),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: image::COLOR,
                blend,
                write_mask: if opaque {
                    wgpu::ColorWrites::COLOR
                } else {
                    wgpu::ColorWrites::ALL
                },
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Renderer {
    pub(super) fn encode_overlay(&mut self, frame: &Overlay) -> Result<()> {
        if frame.spans.is_empty() {
            return Ok(());
        }
        let length = std::mem::size_of_val(frame.quads.as_slice()) as u64;
        if length == 0 || length > self.limits.max_storage_buffer_binding_size {
            return Err(RenderError::Unsupported);
        }
        let rgba = |f| matches!(f, PixelFormat::Argb8888 | PixelFormat::Abgr8888);
        for span in &frame.spans {
            if span.instances.end as usize > frame.quads.len()
                || span.instances.is_empty()
                || !rgba(span.target.format())
                || span.target.sample_count() != 1
                || span.source.as_ref().is_some_and(|s| {
                    s.id() == span.target.id()
                        || s.sample_count() != 1
                        || !(rgba(s.format())
                            || s.format() == PixelFormat::Typed(TypedFormat::R8Unorm))
                })
            {
                return Err(RenderError::InvalidCall);
            }
        }
        self.flush()?;
        // Resolve every fallible image access before touching the GPU stream mirror.
        // On an error no scatter update can be lost with an abandoned encoder.
        for span in &frame.spans {
            self.realize(&span.target, false)?;
            if let Some(source) = &span.source {
                self.realize(source, false)?;
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let stream = &mut self.overlay.instances;
        stream.reserve::<Quad>(
            frame
                .quads
                .len()
                .try_into()
                .map_err(|_| RenderError::OutOfMemory)?,
        )?;
        let packed = stream.append(&frame.quads);
        let (uploaded, patches) = stream.upload(
            &mut UploadContext {
                device: &self.device,
                queue: &self.queue,
                encoder: &mut encoder,
                limits: &self.limits,
                pipeline: &self.patch_pipeline,
            },
            wgpu::BufferUsages::STORAGE,
        );
        let data = stream.buffer.as_ref().unwrap();
        let (empty, sampler) = self
            .overlay
            .fixed
            .get_or_insert_with(|| {
                let dummy = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("untextured overlay"),
                    size: image::extent(1, 1),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: image::COLOR,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    ..Default::default()
                });
                (dummy.create_view(&Default::default()), sampler)
            })
            .clone();
        let mut passes = 0;
        let mut bindings = Vec::new();
        for spans in frame.spans.chunk_by(|a, b| a.target.id() == b.target.id()) {
            let target = &self.images[&spans[0].target.id()];
            bindings.clear();
            for span in spans {
                let view = span
                    .source
                    .as_ref()
                    .map_or(&empty, |s| &self.images[&s.id()].gpu.view);
                let pipeline = self
                    .overlay
                    .pipelines
                    .entry((span.composite, span.opaque))
                    .or_insert_with(|| pipeline(&self.device, span.composite, span.opaque));
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("overlay span"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: data,
                                offset: 0,
                                size: wgpu::BufferSize::new(length),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                    ],
                });
                bindings.push((pipeline.clone(), group));
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ordered image overlay"),
                color_attachments: &[Some(target.color_attachment(None))],
                ..Default::default()
            });
            for (span, (pipeline, group)) in spans.iter().zip(&bindings) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..6, span.instances.clone());
            }
            passes += 1;
        }
        self.queue.submit([encoder.finish()]);
        stream.rewind();
        for spans in frame.spans.chunk_by(|a, b| a.target.id() == b.target.id()) {
            self.mark(&spans[0].target);
        }
        self.stats.render_passes += passes;
        self.stats.batches += 1;
        self.stats.draws += frame.spans.len() as u64;
        self.stats.geometry_bytes_uploaded += uploaded;
        self.stats.geometry_bytes_packed += packed;
        self.stats.geometry_bytes_reused += length - packed;
        self.stats.geometry_patch_bytes_staged += patches;
        Ok(())
    }
}
