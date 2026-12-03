use super::{Arguments, Renderer, Result};
use crate::graphics::{Image, RenderError, modern::Predicate};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Plane {
    Color,
    Depth,
    Stencil(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    format: wgpu::TextureFormat,
    samples: u32,
    plane: Plane,
}

#[derive(Default)]
pub(in crate::webgpu) struct Pipelines(HashMap<Key, wgpu::RenderPipeline>);

impl Renderer {
    pub(in crate::webgpu) fn copy_texture_samples_predicated(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: &Predicate,
    ) -> Result<()> {
        if source.id() == dest.id()
            || source.bounds() != dest.bounds()
            || source.format() != dest.format()
            || source.sample_count() != dest.sample_count()
        {
            return Err(RenderError::InvalidCall);
        }
        let src = self.realize(source, false)?;
        let dst = self.realize(dest, false)?;
        let source_texture = src
            .multisampled_color
            .as_ref()
            .map_or(&src.gpu.texture, |view| view.texture());
        let format = if source.format().is_srgb() {
            source_texture.format().add_srgb_suffix()
        } else {
            source_texture.format()
        };
        let depth = format.is_depth_stencil_format();
        let stencil = source.format().has_stencil();
        // A sampled copy must round-trip the native channel representation.
        if !depth
            && !matches!(
                format,
                wgpu::TextureFormat::Rgba8Unorm
                    | wgpu::TextureFormat::Bgra8Unorm
                    | wgpu::TextureFormat::Rgba8UnormSrgb
                    | wgpu::TextureFormat::Bgra8UnormSrgb
                    | wgpu::TextureFormat::Rgba8Uint
                    | wgpu::TextureFormat::Rgba8Sint
            )
        {
            return Err(RenderError::Unsupported);
        }
        let argument = self.guard_arguments(predicate, Arguments::Direct(&[3, 1, 0, 0]))?;
        let views = |aspect| {
            source_texture.create_view(&wgpu::TextureViewDescriptor {
                aspect,
                ..Default::default()
            })
        };
        let base = if source.format().is_srgb() {
            src.multisampled_color
                .as_ref()
                .or(src.srgb_view.as_ref())
                .unwrap()
                .clone()
        } else {
            views(if stencil {
                wgpu::TextureAspect::DepthOnly
            } else {
                wgpu::TextureAspect::All
            })
        };
        let stencil_view = stencil.then(|| views(wgpu::TextureAspect::StencilOnly));
        let mut groups = Vec::with_capacity(if stencil { 9 } else { 1 });
        let planes = std::iter::once(if depth { Plane::Depth } else { Plane::Color })
            .chain((0..8).filter(|_| stencil).map(Plane::Stencil));
        for plane in planes {
            let key = Key {
                format,
                samples: source.sample_count(),
                plane,
            };
            let pipeline = self
                .predicate_samples
                .0
                .entry(key)
                .or_insert_with(|| pipeline(&self.device, key));
            let view = if matches!(plane, Plane::Stencil(_)) {
                stencil_view.as_ref().unwrap()
            } else {
                &base
            };
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D predicated texture sample copy source"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                }],
            });
            groups.push((pipeline.clone(), group));
        }
        if stencil {
            self.clear_with_shader(dest, None, None, Some(0), &[], Some(predicate))?;
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let colors = [Some(dst.color_attachment(None))];
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Direct3D predicated texture sample copy"),
                color_attachments: if depth { &[] } else { &colors },
                depth_stencil_attachment: depth.then(|| wgpu::RenderPassDepthStencilAttachment {
                    view: &dst.gpu.view,
                    depth_ops: Some(crate::webgpu::ops(None)),
                    stencil_ops: stencil.then(|| crate::webgpu::ops(None)),
                }),
                ..Default::default()
            });
            if stencil {
                pass.set_stencil_reference(255);
            }
            for (pipeline, group) in &groups {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, group, &[]);
                pass.draw_indirect(&argument, 0);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        self.mark(dest);
        Ok(())
    }
}

fn pipeline(device: &wgpu::Device, key: Key) -> wgpu::RenderPipeline {
    let depth = key.format.is_depth_stencil_format();
    let component = match key.plane {
        Plane::Stencil(_) => "u32",
        Plane::Depth => "f32",
        Plane::Color => match key.format.sample_type(None, Some(device.features())) {
            Some(wgpu::TextureSampleType::Sint) => "i32",
            Some(wgpu::TextureSampleType::Uint) => "u32",
            _ => "f32",
        },
    };
    let multisampled = key.samples != 1;
    let dimension = if multisampled {
        "multisampled_2d"
    } else {
        "2d"
    };
    let texture = if key.plane == Plane::Depth {
        format!("texture_depth_{dimension}")
    } else {
        format!("texture_{dimension}<{component}>")
    };
    let sample_param = if multisampled {
        ", @builtin(sample_index) sample: u32"
    } else {
        ""
    };
    let index = if multisampled { "i32(sample)" } else { "0" };
    let load = format!("textureLoad(source, vec2<i32>(position.xy), {index})");
    let (fragment_output, fragment_body) = match key.plane {
        Plane::Depth => (
            " -> @builtin(frag_depth) f32".to_string(),
            format!("return {load};"),
        ),
        Plane::Color => (
            format!(" -> @location(0) vec4<{component}>"),
            format!("return {load};"),
        ),
        Plane::Stencil(bit) => (
            String::new(),
            format!("if ({load}.x & {}u) == 0u {{ discard; }}", 1u32 << bit),
        ),
    };
    let shader = format!(
        r#"
@group(0) @binding(0) var source: {texture};
@vertex fn screen(@builtin(vertex_index) corner: u32) -> @builtin(position) vec4f {{
    return vec4f(array(vec2f(-1., -1.), vec2f(-1., 3.), vec2f(3., -1.))[corner], 0., 1.);
}}
@fragment fn copy_sample(@builtin(position) position: vec4f{sample_param}){fragment_output} {{
    {fragment_body}
}}
"#
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Direct3D predicated texture sample copy shader"),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let targets = [Some(wgpu::ColorTargetState {
        format: key.format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let stencil = if let Plane::Stencil(bit) = key.plane {
        let replace = wgpu::StencilFaceState {
            pass_op: wgpu::StencilOperation::Replace,
            ..Default::default()
        };
        wgpu::StencilState {
            front: replace,
            back: replace,
            read_mask: 0,
            write_mask: 1 << bit,
        }
    } else {
        Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Direct3D predicated texture sample copy pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("screen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth.then_some(wgpu::DepthStencilState {
            format: key.format,
            depth_write_enabled: Some(key.plane == Plane::Depth),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil,
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: key.samples,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("copy_sample"),
            compilation_options: Default::default(),
            targets: if depth { &[] } else { &targets },
        }),
        multiview_mask: None,
        cache: None,
    })
}
