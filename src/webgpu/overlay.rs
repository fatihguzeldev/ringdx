mod filters;
mod lookup;
mod packing;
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
    tables: lookup::Tables,
    filters: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    pipelines: HashMap<(Composite, wgpu::ColorWrites, bool), wgpu::RenderPipeline>,
    fixed: Option<(wgpu::TextureView, wgpu::Sampler)>,
}

impl Cache {
    pub(super) fn len(&self) -> usize {
        self.pipelines.len() + self.filters.len()
    }
}

fn pipeline(
    device: &wgpu::Device,
    op: Composite,
    write_mask: wgpu::ColorWrites,
    planar: bool,
) -> wgpu::RenderPipeline {
    let module = if planar {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("planar image overlay"),
            source: wgpu::ShaderSource::Wgsl(crate::graphics::overlay::PLANAR_SHADER.into()),
        })
    } else {
        device.create_shader_module(wgpu::include_wgsl!("overlay.wgsl"))
    };
    let add = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    let blend = match op {
        Composite::SourceOver
        | Composite::SubpixelRed
        | Composite::SubpixelGreen
        | Composite::SubpixelBlue => Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        Composite::Copy => None,
        Composite::DestinationIn | Composite::DestinationOut => {
            let component = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: if op == Composite::DestinationIn {
                    wgpu::BlendFactor::SrcAlpha
                } else {
                    wgpu::BlendFactor::OneMinusSrcAlpha
                },
                operation: wgpu::BlendOperation::Add,
            };
            Some(wgpu::BlendState {
                color: component,
                alpha: component,
            })
        }
        Composite::Min | Composite::Max => {
            let component = wgpu::BlendComponent {
                operation: if op == Composite::Min {
                    wgpu::BlendOperation::Min
                } else {
                    wgpu::BlendOperation::Max
                },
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
            entry_point: Some(match (planar, op == Composite::Min) {
                (true, true) => "planar_min",
                (true, false) => "planar",
                (false, true) => "min_color",
                (false, false) => "fs",
            }),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: image::COLOR,
                blend,
                write_mask,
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
        let color = |f| rgba(f) || f == PixelFormat::A8Unorm;
        let float = PixelFormat::Typed(TypedFormat::Rgba16Float);
        let mut params = Vec::new();
        self.overlay.tables.collect();
        for span in &frame.spans {
            if let Some(filter) = &span.filter {
                let valid_extent = |[w, h]: [u32; 2], image: &crate::graphics::Image| {
                    w > 0 && h > 0 && w <= image.width() && h <= image.height()
                };
                if !valid_extent(filter.extent, &span.target)
                    || span
                        .source
                        .as_ref()
                        .is_none_or(|s| !valid_extent(filter.input_pixels[0], s))
                    || filter.stages.is_empty()
                    || filter.second.as_ref().is_some_and(|s| {
                        !valid_extent(filter.input_pixels[1], s)
                            || s.id() == span.target.id()
                            || s.sample_count() != 1
                            || !(color(s.format()) || s.format() == float)
                    })
                {
                    return Err(RenderError::InvalidCall);
                }
                let data = packing::pack(filter)?;
                if std::mem::size_of_val(data.as_slice()) as u64
                    > self.limits.max_storage_buffer_binding_size
                {
                    return Err(RenderError::Unsupported);
                }
                params.push((data, self.lookup_view(&filter.stages)?));
            }
            if let Some(chroma) = span.chroma.as_deref() {
                let Some(luma) = &span.source else {
                    return Err(RenderError::InvalidCall);
                };
                if span.filter.is_some()
                    || span.mask.is_some()
                    || !chroma.valid_for(luma, Some(&span.target))
                {
                    return Err(RenderError::InvalidCall);
                }
            }
            if span.instances.end as usize > frame.quads.len()
                || span.instances.is_empty() != span.filter.is_some()
                || !(rgba(span.target.format())
                    || span.filter.is_none() && span.target.format() == PixelFormat::A8Unorm
                    || span.filter.is_some() && span.target.format() == float)
                || span.target.sample_count() != 1
                || span.mask.as_ref().is_some_and(|m| {
                    span.filter.is_some()
                        || span.source.is_none()
                        || m.id() == span.target.id()
                        || m.sample_count() != 1
                        || m.format() != PixelFormat::Typed(TypedFormat::R8Unorm)
                })
                || span.source.as_ref().is_some_and(|s| {
                    s.id() == span.target.id()
                        || s.sample_count() != 1
                        || !(span.chroma.is_some()
                            || color(s.format())
                            || s.format() == float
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
            if let Some(other) = span.filter.as_ref().and_then(|p| p.second.as_ref()) {
                self.realize(other, false)?;
            }
            if let Some(source) = &span.source {
                self.realize(source, false)?;
            }
            if let Some(mask) = &span.mask {
                self.realize(mask, false)?;
            }
            if let Some(chroma) = &span.chroma {
                for plane in chroma.planes().into_iter().flatten() {
                    self.realize(plane, false)?;
                }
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
        let mut params = params.into_iter();
        let mut bindings = Vec::new();
        for spans in frame.spans.chunk_by(|a, b| a.target.id() == b.target.id()) {
            let target = &self.images[&spans[0].target.id()];
            bindings.clear();
            for span in spans {
                let view = span
                    .source
                    .as_ref()
                    .map_or(&empty, |s| &self.images[&s.id()].gpu.view);
                if let Some(filter) = &span.filter {
                    let format = target.gpu.texture.format();
                    let pipeline = self
                        .overlay
                        .filters
                        .entry(format)
                        .or_insert_with(|| filters::pipeline(&self.device, format));
                    let other = filter
                        .second
                        .as_ref()
                        .map_or(&empty, |s| &self.images[&s.id()].gpu.view);
                    let (params, table) = params.next().unwrap();
                    let group = filters::bind(
                        &self.device,
                        pipeline,
                        [view, other, &table],
                        &sampler,
                        &params,
                    );
                    bindings.push((pipeline.clone(), group));
                    continue;
                }
                // The A8 resident texture is BGRA. Its RGB channels must stay
                // zero when it is later sampled as a premultiplied source.
                let write_mask = if span.target.format() == PixelFormat::A8Unorm {
                    wgpu::ColorWrites::ALPHA
                } else if span.opaque {
                    match span.composite {
                        Composite::SubpixelRed => wgpu::ColorWrites::RED,
                        Composite::SubpixelGreen => wgpu::ColorWrites::GREEN,
                        Composite::SubpixelBlue => wgpu::ColorWrites::BLUE,
                        _ => wgpu::ColorWrites::COLOR,
                    }
                } else {
                    wgpu::ColorWrites::ALL
                };
                let planar = span.chroma.is_some();
                let pipeline = self
                    .overlay
                    .pipelines
                    .entry((span.composite, write_mask, planar))
                    .or_insert_with(|| pipeline(&self.device, span.composite, write_mask, planar));
                let mask = span
                    .mask
                    .as_ref()
                    .or_else(|| span.chroma.as_ref().and_then(|p| p.planes()[0]))
                    .map_or(&empty, |m| &self.images[&m.id()].gpu.view);
                let cr = span
                    .chroma
                    .as_ref()
                    .and_then(|p| p.planes()[1])
                    .map_or(&empty, |m| &self.images[&m.id()].gpu.view);
                let entries = [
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
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(mask),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(cr),
                    },
                ];
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("overlay span"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &entries[..4 + usize::from(planar)],
                });
                bindings.push((pipeline.clone(), group));
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ordered image overlay"),
                color_attachments: &[Some(target.color_attachment(None))],
                ..Default::default()
            });
            let mut clipped = false;
            for (span, (pipeline, group)) in spans.iter().zip(&bindings) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, group, &[]);
                if let Some(filter) = &span.filter {
                    let [w, h] = filter.extent;
                    pass.set_scissor_rect(0, 0, w, h);
                    clipped = true;
                    pass.draw(0..3, 0..1);
                } else {
                    if clipped {
                        pass.set_scissor_rect(0, 0, span.target.width(), span.target.height());
                        clipped = false;
                    }
                    pass.draw(0..6, span.instances.clone());
                }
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
