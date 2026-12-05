use crate::{
    graphics::{Image, PixelFormat, RenderError, modern::Predicate},
    webgpu::{Renderer, Result, image, predication::Arguments, typed::Layout},
};
use wgpu::util::DeviceExt;

#[derive(Clone, Copy)]
pub(in crate::webgpu) struct Format {
    physical: wgpu::TextureFormat,
    quantization: u32,
    packed: bool,
}

pub(in crate::webgpu) fn generation_format(
    pixel: PixelFormat,
    features: wgpu::Features,
) -> Option<Format> {
    let PixelFormat::Typed(typed) = pixel else {
        return pixel.rgba8_target().then(|| Format {
            physical: if pixel.is_srgb() {
                image::COLOR.add_srgb_suffix()
            } else {
                image::COLOR
            },
            quantization: 0,
            packed: false,
        });
    };
    if typed.is_integer() {
        return None;
    }
    if let Some((physical, _)) = Layout::color_attachment(typed, features) {
        let quantization = typed.packed16_channels().map_or(0, |widths| {
            u32::from_le_bytes(widths.map(|bits| bits as u8))
        });
        return Some(Format {
            physical,
            quantization,
            packed: false,
        });
    }
    use crate::graphics::TypedFormat as F;
    if matches!(typed, F::Rgba8Snorm | F::Rg8Snorm | F::R8Snorm) {
        return Some(Format {
            physical: Layout::raw_surface(typed, features)?,
            quantization: 0,
            packed: true,
        });
    }
    let signed = Layout::select(typed, features)?.normalized16_signed()?;
    let physical = Layout::raw_surface(typed, features)?;
    physical
        .guaranteed_format_features(features)
        .allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        .then_some(Format {
            physical,
            quantization: u32::from(signed),
            packed: false,
        })
}

impl Renderer {
    pub(in crate::webgpu) fn generate_mip_plane(
        &mut self,
        source: &Image,
        adjacent: Option<(&Image, f32)>,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let pixel = source.format();
        if source.id() == dest.id()
            || pixel != dest.format()
            || source.sample_count() != 1
            || dest.sample_count() != 1
            || adjacent.is_some_and(|(other, weight)| {
                other.id() == dest.id()
                    || other.format() != pixel
                    || other.bounds() != source.bounds()
                    || other.sample_count() != 1
                    || !(0.0..=1.0).contains(&weight)
            })
        {
            return Err(RenderError::InvalidCall);
        }
        if source.tiled_resource().is_some() || dest.tiled_resource().is_some() {
            return self.generate_tiled_mip(source, adjacent, dest, predicate);
        }
        if adjacent.is_none() && !matches!(pixel, PixelFormat::Typed(_)) {
            return if let Some(predicate) = predicate {
                self.scale_surface_predicated(source, dest, predicate)
            } else {
                self.scale_surface(source, source.bounds(), dest, dest.bounds(), true)
            };
        }
        let features = self.device.features();
        let format = generation_format(pixel, features).ok_or(RenderError::Unsupported)?;
        if format.packed {
            return self.generate_software_mip(source, adjacent, dest, predicate);
        }
        let (other, weight) = adjacent.unwrap_or((source, 0.0));
        let source = self.realize(source, false)?;
        let upper = self.realize(other, false)?;
        let target = self.realize(dest, false)?;
        self.flush()?;
        let indirect = predicate
            .map(|predicate| self.guard_arguments(predicate, Arguments::Direct(&[3, 1, 0, 0])))
            .transpose()?;
        let source_view = source.srgb_view.as_ref().unwrap_or(&source.gpu.view);
        let upper_view = upper.srgb_view.as_ref().unwrap_or(&upper.gpu.view);
        let target_view = target.srgb_view.as_ref().unwrap_or(&target.gpu.view);
        let pipeline = self
            .mip_views
            .generation
            .entry(format.physical)
            .or_insert_with(|| pipeline(&self.device, format.physical));
        let constants = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D mip generation constants"),
                contents: bytemuck::bytes_of(&[
                    dest.width(),
                    dest.height(),
                    weight.to_bits(),
                    format.quantization,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D mip generation resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(upper_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: constants.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Direct3D mip generation"),
                color_attachments: &[Some(crate::webgpu::attachment(target_view, None))],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(arguments) = indirect {
                pass.draw_indirect(&arguments, 0);
            } else {
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }
}

fn pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let unsigned =
        format.sample_type(None, Some(device.features())) == Some(wgpu::TextureSampleType::Uint);
    let (scalar, decode, encode) = if unsigned {
        (
            "u32",
            "if params.w == 0u { return vec4f(word) / 65535.0; }
             let signed = vec4i(word << vec4u(16)) >> vec4u(16);
             return max(vec4f(-1.0), vec4f(signed) / 32767.0);",
            "if params.w == 0u { return vec4u(round(clamp(color, vec4f(0), vec4f(1)) * 65535.0)); }
             let signed = vec4i(round(clamp(color, vec4f(-1), vec4f(1)) * 32767.0));
             return vec4u(signed) & vec4u(65535u);",
        )
    } else {
        (
            "f32",
            "return word;",
            "if params.w == 0u { return color; }
             let bits = (vec4u(params.w) >> vec4u(0, 8, 16, 24)) & vec4u(255u);
             let maximum = vec4f((vec4u(1u) << bits) - 1u);
             let filtered = round(clamp(color, vec4f(0), vec4f(1)) * maximum) / max(maximum, vec4f(1));
             return select(filtered, vec4f(1), bits == vec4u(0));",
        )
    };
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Direct3D mip generation"),
        source: wgpu::ShaderSource::Wgsl(
            concat!(include_str!("filter.wgsl"), include_str!("generate.wgsl"))
                .replace("SCALAR", scalar)
                .replace("DECODE", decode)
                .replace("ENCODE", encode)
                .into(),
        ),
    });
    let texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: if unsigned {
                wgpu::TextureSampleType::Uint
            } else {
                wgpu::TextureSampleType::Float { filterable: false }
            },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Direct3D mip generation resources"),
        entries: &[
            texture(0),
            texture(1),
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            },
        ],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Direct3D mip generation layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Direct3D mip generation"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("screen"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("generate"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
