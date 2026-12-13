use super::{Arguments, ClearColor, Renderer, Result};
use crate::graphics::{Image, PixelFormat, Rect, RenderError, modern::Predicate};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    format: wgpu::TextureFormat,
    samples: u32,
    depth: bool,
    stencil: bool,
}

#[derive(Default)]
pub(in crate::webgpu) struct Pipelines(HashMap<Key, wgpu::RenderPipeline>);

impl Renderer {
    pub(in crate::webgpu) fn clear_with_shader(
        &mut self,
        target: &Image,
        color: Option<ClearColor>,
        depth: Option<f32>,
        stencil: Option<u8>,
        rects: &[Rect],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if target.tiled_resource().is_some()
            || self.uses_packed_samples(target)
            || crate::webgpu::software::emulates_color(target.format())
        {
            return if let Some(color) = color {
                self.clear_software_color(target, color, rects, predicate)
            } else {
                self.clear_software_depth(target, depth, stencil, rects, predicate)
            };
        }
        self.flush()?;
        let resource = self.realize(
            target,
            rects.is_empty() && predicate.is_none() && color.is_some(),
        )?;
        let format = if target.format().is_srgb() {
            resource.gpu.texture.format().add_srgb_suffix()
        } else {
            resource.gpu.texture.format()
        };
        let key = Key {
            format,
            samples: target.sample_count(),
            depth: depth.is_some(),
            stencil: stencil.is_some(),
        };
        let mut words = [0u32; 8];
        if let Some(ClearColor::Integer(raw)) = color {
            words[..4].copy_from_slice(&raw);
        } else if let Some(ClearColor::Float(mut color)) = color {
            if let PixelFormat::Typed(format) = target.format()
                && format.packed16_channels().is_some()
            {
                color = format.decode_packed16(format.encode_packed16(color));
            }
            let sample = format.sample_type(None, Some(self.device.features()));
            let integers = matches!(
                sample,
                Some(wgpu::TextureSampleType::Sint | wgpu::TextureSampleType::Uint)
            );
            if !integers && !color.into_iter().all(f32::is_finite) {
                return Err(RenderError::InvalidCall);
            }
            if !matches!(target.format(), PixelFormat::Typed(_)) {
                let green = crate::webgpu::image::green_bits(target.format());
                if green != 0 {
                    for (channel, levels) in
                        color[..3]
                            .iter_mut()
                            .zip([31., ((1u32 << green) - 1) as f32, 31.])
                    {
                        *channel = (channel.clamp(0., 1.) * levels).round_ties_even() / levels;
                    }
                }
                let mask = crate::webgpu::color_mask(target).bits();
                for (channel, value) in color.iter_mut().enumerate() {
                    if mask & (1 << channel) == 0 {
                        *value = f32::from(channel == 3);
                    }
                }
            }
            let color = color.map(|value| match sample {
                Some(wgpu::TextureSampleType::Uint) => {
                    crate::graphics::typed_format::integer_rtv_clear(value, false) as u32
                }
                Some(wgpu::TextureSampleType::Sint) => {
                    crate::graphics::typed_format::integer_rtv_clear(value, true) as i32 as u32
                }
                _ => value.to_bits(),
            });
            words[..4].copy_from_slice(&color);
        }
        if format == wgpu::TextureFormat::Rgb10a2Uint {
            for (value, max) in words[..4].iter_mut().zip([1023, 1023, 1023, 3]) {
                *value = (*value).min(max);
            }
        }
        if let Some(depth) = depth {
            let depth = crate::webgpu::depth::native_clear_value(target.format(), depth);
            words[4] = depth.to_bits();
        }
        let arguments = predicate
            .map(|predicate| self.guard_arguments(predicate, Arguments::Direct(&[3, 1, 0, 0])))
            .transpose()?;
        let uniform = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D predicated clear values"),
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self
            .predicate_clears
            .0
            .entry(key)
            .or_insert_with(|| pipeline(&self.device, key));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D predicated clear resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let colors = [Some(resource.color_attachment(None))];
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Direct3D predicated clear"),
                color_attachments: if key.format.is_depth_stencil_format() {
                    &[]
                } else {
                    &colors
                },
                depth_stencil_attachment: key.format.is_depth_stencil_format().then(|| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view: &resource.gpu.view,
                        depth_ops: depth.map(|_| crate::webgpu::ops(None)),
                        stencil_ops: stencil.map(|_| crate::webgpu::ops(None)),
                    }
                }),
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(stencil) = stencil {
                pass.set_stencil_reference(u32::from(stencil));
            }
            let full = [target.bounds()];
            for rect in if rects.is_empty() { &full[..] } else { rects } {
                pass.set_scissor_rect(
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );
                if let Some(arguments) = &arguments {
                    pass.draw_indirect(arguments, 0);
                } else {
                    pass.draw(0..3, 0..1);
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        resource.revision.set(target.mark_gpu_write());
        Ok(())
    }
}

fn pipeline(device: &wgpu::Device, key: Key) -> wgpu::RenderPipeline {
    let depth_stencil = key.format.is_depth_stencil_format();
    let target_type = match key.format.sample_type(None, Some(device.features())) {
        Some(wgpu::TextureSampleType::Uint) => "u32",
        Some(wgpu::TextureSampleType::Sint) => "i32",
        _ => "f32",
    };
    let shader = format!(
        r#"
struct ClearValues {{ color: vec4<u32>, depth: vec4<u32> }}
@group(0) @binding(0) var<uniform> values: ClearValues;

@vertex
fn screen(@builtin(vertex_index) corner: u32) -> @builtin(position) vec4<f32> {{
    let points = array(vec2f(-1., -1.), vec2f(-1., 3.), vec2f(3., -1.));
    return vec4f(points[corner], bitcast<f32>(values.depth.x), 1.);
}}

@fragment
fn color() -> @location(0) vec4<{target_type}> {{
    return bitcast<vec4<{target_type}>>(values.color);
}}
"#
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Direct3D predicated clear shader"),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let stencil = if key.stencil {
        let replace = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            pass_op: wgpu::StencilOperation::Replace,
            ..Default::default()
        };
        wgpu::StencilState {
            front: replace,
            back: replace,
            read_mask: 0,
            write_mask: 255,
        }
    } else {
        Default::default()
    };
    let targets = [Some(wgpu::ColorTargetState {
        format: key.format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Direct3D predicated clear pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("screen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth_stencil.then_some(wgpu::DepthStencilState {
            format: key.format,
            depth_write_enabled: Some(key.depth),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil,
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: key.samples,
            ..Default::default()
        },
        fragment: (!depth_stencil).then_some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("color"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}
