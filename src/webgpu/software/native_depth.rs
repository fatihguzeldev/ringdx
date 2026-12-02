use super::{OUTPUT, PackedSurface, RASTER, SampleSlab, SlabUniforms, kernel};
use crate::{
    graphics::{Image, RenderError},
    webgpu::{Renderer, Resident, Result},
};
use std::{collections::HashMap, rc::Rc};
use wgpu::{BindGroupEntry as Entry, BindingResource, TextureAspect as Aspect};

#[derive(Default)]
pub(super) struct State(HashMap<(wgpu::TextureFormat, u32), Transfer>);

struct Transfer {
    read: wgpu::ComputePipeline,
    writer: wgpu::ShaderModule,
    depth: Option<wgpu::RenderPipeline>,
    stencil: Option<[wgpu::RenderPipeline; 8]>,
}

pub(super) struct Depth<'a> {
    resident: Rc<Resident>,
    image: &'a Image,
    pub(super) packed: Rc<PackedSurface>,
    uniforms: SlabUniforms,
}

impl Renderer {
    pub(super) fn software_native_depth<'a>(&mut self, image: &'a Image) -> Result<Depth<'a>> {
        if super::depth_kind(image.format()).is_none() {
            return Err(RenderError::Unsupported);
        }
        let packed = self.allocate_packed_surface(image, 0)?;
        self.software_depth_bridge(image, packed)
    }

    pub(super) fn software_depth_bridge<'a>(
        &mut self,
        image: &'a Image,
        packed: Rc<PackedSurface>,
    ) -> Result<Depth<'a>> {
        let resident = self.realize(image, false)?;
        let uniforms = SlabUniforms::new(&self.device, &packed, |slab| {
            [
                image.width(),
                slab.rows,
                image.sample_count(),
                super::depth_words(image.format()),
                slab.first_row,
                0,
                0,
                0,
            ]
        });
        Ok(Depth {
            resident,
            image,
            packed,
            uniforms,
        })
    }
}

impl Depth<'_> {
    fn key(&self) -> (wgpu::TextureFormat, u32) {
        (
            self.resident.gpu.texture.format(),
            self.image.sample_count(),
        )
    }

    fn buffers<'a>(slab: &'a SampleSlab, size: &'a wgpu::Buffer) -> [Entry<'a>; 2] {
        [
            Entry {
                binding: 0,
                resource: slab.words.as_entire_binding(),
            },
            Entry {
                binding: 1,
                resource: size.as_entire_binding(),
            },
        ]
    }

    pub(super) fn read(
        &self,
        state: &mut State,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let (format, samples) = self.key();
        let transfer = state
            .0
            .entry((format, samples))
            .or_insert_with(|| Transfer::new(device, format, samples));
        let view = |aspect| {
            self.resident
                .gpu
                .texture
                .create_view(&wgpu::TextureViewDescriptor {
                    aspect,
                    ..Default::default()
                })
        };
        let depth = view(Aspect::DepthOnly);
        let stencil = self
            .image
            .format()
            .has_stencil()
            .then(|| view(Aspect::StencilOnly));
        for (slab, size) in self.uniforms.zip(&self.packed) {
            let mut entries = Vec::with_capacity(4);
            entries.extend(Self::buffers(slab, size));
            entries.push(Entry {
                binding: 2,
                resource: BindingResource::TextureView(&depth),
            });
            if let Some(view) = &stencil {
                entries.push(Entry {
                    binding: 3,
                    resource: BindingResource::TextureView(view),
                });
            }
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("D3D11 native depth reads"),
                layout: &transfer.read.get_bind_group_layout(0),
                entries: &entries,
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&transfer.read);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(self.image.width().div_ceil(8), slab.rows.div_ceil(8), 1);
        }
    }

    pub(super) fn write(
        &self,
        state: &mut State,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth_write: bool,
        stencil_write: bool,
    ) {
        if !depth_write && !stencil_write {
            return;
        }
        let (format, samples) = self.key();
        let transfer = state
            .0
            .entry((format, samples))
            .or_insert_with(|| Transfer::new(device, format, samples));
        if depth_write && transfer.depth.is_none() {
            transfer.depth = Some(transfer.pipeline(device, format, samples, 0));
        }
        if stencil_write && transfer.stencil.is_none() {
            transfer.stencil = Some(std::array::from_fn(|bit| {
                transfer.pipeline(device, format, samples, 1 << bit)
            }));
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("D3D11 software raster depth transfer"),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.resident.gpu.view,
                depth_ops: depth_write.then(|| crate::webgpu::ops(None)),
                stencil_ops: stencil_write.then(|| crate::webgpu::ops(Some(0))),
            }),
            ..Default::default()
        });
        pass.set_stencil_reference(255);
        for (slab, size) in self.uniforms.zip(&self.packed) {
            if slab.rows != self.image.height() {
                pass.set_scissor_rect(0, slab.first_row, self.image.width(), slab.rows);
            }
            let mut draw = |pipeline: &wgpu::RenderPipeline| {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("D3D11 native depth writes"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &Self::buffers(slab, size),
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            };
            if depth_write {
                draw(transfer.depth.as_ref().unwrap());
            }
            if stencil_write {
                for pipeline in transfer.stencil.as_ref().unwrap() {
                    draw(pipeline);
                }
            }
        }
    }
}

impl Transfer {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> Self {
        use wgpu::TextureFormat as Format;
        let (kind, decode, stencil) = match format {
            Format::Depth16Unorm => ("1u", "f32(raw & 0xffffu) / 65535.0", false),
            Format::Depth24PlusStencil8 => ("2u", "f32(raw & 0xffffffu) / 16777215.0", true),
            Format::Depth32Float => ("3u", "bitcast<f32>(raw)", false),
            Format::Depth32FloatStencil8 => ("3u", "bitcast<f32>(raw)", true),
            _ => unreachable!("native depth transfer requires a supported packed format"),
        };
        let (sample_arg, depth_type, stencil_type, sample_input, sample_index) = if samples == 1 {
            ("0", "texture_depth_2d", "texture_2d", "", "0u")
        } else {
            (
                "i32(sample)",
                "texture_depth_multisampled_2d",
                "texture_multisampled_2d",
                ", @builtin(sample_index) sample: u32",
                "sample",
            )
        };
        let stencil_binding = if stencil {
            format!("@group(0) @binding(3) var native_stencil: {stencil_type}<u32>;")
        } else {
            String::new()
        };
        let stencil_read = if stencil {
            format!("textureLoad(native_stencil, pixel, {sample_arg}).x & 255u")
        } else {
            "0u".to_owned()
        };
        let read_source = include_str!("native_depth_read.wgsl")
            .replace("DEPTH_TYPE", depth_type)
            .replace("STENCIL_BINDING", &stencil_binding)
            .replace("SAMPLE_ARG", sample_arg)
            .replace("DEPTH_KIND", kind)
            .replace("STENCIL_READ", &stencil_read);
        let read = kernel(
            device,
            "D3D11 native depth read",
            &[RASTER, OUTPUT, &read_source].join("\n"),
            "read_native",
        );
        let writer = include_str!("native_depth_write.wgsl")
            .replace("SAMPLE_INPUT", sample_input)
            .replace("SAMPLE_INDEX", sample_index)
            .replace("DECODE_DEPTH", decode);
        let writer = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("D3D11 native depth write"),
            source: wgpu::ShaderSource::Wgsl(writer.into()),
        });
        Self {
            read,
            writer,
            depth: None,
            stencil: None,
        }
    }

    fn pipeline(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        samples: u32,
        stencil_mask: u32,
    ) -> wgpu::RenderPipeline {
        let depth = stencil_mask == 0;
        let stencil = if depth {
            Default::default()
        } else {
            let face = wgpu::StencilFaceState {
                compare: wgpu::CompareFunction::Always,
                pass_op: wgpu::StencilOperation::Replace,
                ..Default::default()
            };
            wgpu::StencilState {
                front: face,
                back: face,
                read_mask: 0,
                write_mask: stencil_mask,
            }
        };
        let constants = [("STENCIL_BIT", f64::from(stencil_mask))];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("D3D11 software attachment depth/stencil write"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &self.writer,
                entry_point: Some("screen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(depth),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil,
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.writer,
                entry_point: Some(if depth {
                    "write_depth"
                } else {
                    "write_stencil"
                }),
                targets: &[],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: if depth { &[] } else { &constants },
                    ..Default::default()
                },
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}
