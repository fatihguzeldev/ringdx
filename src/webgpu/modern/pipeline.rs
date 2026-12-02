use super::{
    State,
    input::{self, INPUT_SLOTS},
    uniforms,
};
use crate::graphics::{
    Cull, RenderError,
    modern::{Draw, Pipeline, VertexFormat},
    programmable::{Assembly, IndexWidth},
};
use std::rc::{Rc, Weak};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    program: *const Pipeline,
    strides: [u32; INPUT_SLOTS],
    cull: Cull,
    strip_index: Option<IndexWidth>,
}

impl Key {
    pub(super) fn new(draw: &Draw<'_>, strides: [u32; INPUT_SLOTS]) -> Self {
        Self {
            program: Rc::as_ptr(draw.pipeline),
            strides,
            cull: draw.cull,
            strip_index: if input::strip(draw.pipeline.topology) {
                draw.indices.map(|index| index.format)
            } else {
                None
            },
        }
    }
}

pub(super) struct Cached {
    owner: Weak<Pipeline>,
    pipeline: wgpu::RenderPipeline,
    constants: Option<wgpu::BindGroupLayout>,
}

impl State {
    pub(super) fn pipeline(
        &mut self,
        key: Key,
        program: &Rc<Pipeline>,
        device: &wgpu::Device,
    ) -> Result<(wgpu::RenderPipeline, Option<wgpu::BindGroupLayout>), RenderError> {
        if let Some(cached) = self.pipelines.get(&key) {
            return Ok((cached.pipeline.clone(), cached.constants.clone()));
        }
        if self.pipelines.len() >= 256 {
            self.pipelines
                .retain(|_, cached| cached.owner.strong_count() != 0);
            if self.pipelines.len() >= 256 {
                self.pipelines.clear();
            }
        }
        self.pipelines
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D modern shaders"),
            source: wgpu::ShaderSource::Wgsl(program.source.as_ref().into()),
        });
        let attributes: Vec<Vec<_>> = program
            .inputs
            .iter()
            .map(|input| {
                input
                    .attributes
                    .iter()
                    .map(|attribute| wgpu::VertexAttribute {
                        format: vertex_format(attribute.format),
                        offset: attribute.offset.into(),
                        shader_location: attribute.location,
                    })
                    .collect()
            })
            .collect();
        let buffers: Vec<_> = program
            .inputs
            .iter()
            .zip(&attributes)
            .zip(key.strides)
            .map(|((input, attributes), stride)| {
                Some(wgpu::VertexBufferLayout {
                    array_stride: stride.into(),
                    step_mode: if input.per_instance {
                        wgpu::VertexStepMode::Instance
                    } else {
                        wgpu::VertexStepMode::Vertex
                    },
                    attributes,
                })
            })
            .collect();
        let constants = uniforms::layout(device, &program.constants);
        let ids = (program.uses_vertex_id() || program.uses_instance_id())
            .then(|| self.draw_ids.layout(device));
        let groups = [constants.as_ref(), ids];
        let layout = (groups[0].is_some() || groups[1].is_some()).then(|| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Direct3D modern bindings"),
                bind_group_layouts: &groups[..if groups[1].is_some() { 2 } else { 1 }],
                immediate_size: 0,
            })
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Direct3D modern draw"),
            layout: layout.as_ref(),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex_main"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: primitive_topology(program.topology),
                strip_index_format: key.strip_index.map(index_format),
                cull_mode: match key.cull {
                    Cull::None => None,
                    Cull::Clockwise => Some(wgpu::Face::Back),
                    Cull::CounterClockwise => Some(wgpu::Face::Front),
                },
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("pixel_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: super::super::image::COLOR,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(
            key,
            Cached {
                owner: Rc::downgrade(program),
                pipeline: pipeline.clone(),
                constants: constants.clone(),
            },
        );
        Ok((pipeline, constants))
    }
}

fn primitive_topology(topology: Assembly) -> wgpu::PrimitiveTopology {
    match topology {
        Assembly::Points => wgpu::PrimitiveTopology::PointList,
        Assembly::Lines => wgpu::PrimitiveTopology::LineList,
        Assembly::LineStrip => wgpu::PrimitiveTopology::LineStrip,
        Assembly::Triangles => wgpu::PrimitiveTopology::TriangleList,
        Assembly::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
    }
}

pub(super) fn index_format(format: IndexWidth) -> wgpu::IndexFormat {
    match format {
        IndexWidth::U16 => wgpu::IndexFormat::Uint16,
        IndexWidth::U32 => wgpu::IndexFormat::Uint32,
    }
}

fn vertex_format(format: VertexFormat) -> wgpu::VertexFormat {
    use VertexFormat as D;
    use wgpu::VertexFormat as W;
    match format {
        D::Float1 => W::Float32,
        D::Float2 => W::Float32x2,
        D::Float3 => W::Float32x3,
        D::Float4 => W::Float32x4,
        D::Uint1 => W::Uint32,
        D::Uint2 => W::Uint32x2,
        D::Uint3 => W::Uint32x3,
        D::Uint4 => W::Uint32x4,
        D::Sint1 => W::Sint32,
        D::Sint2 => W::Sint32x2,
        D::Sint3 => W::Sint32x3,
        D::Sint4 => W::Sint32x4,
        D::Unorm8x4 => W::Unorm8x4,
        D::Uint8x4 => W::Uint8x4,
        D::Sint16x2 => W::Sint16x2,
        D::Sint16x4 => W::Sint16x4,
        D::Snorm16x2 => W::Snorm16x2,
        D::Snorm16x4 => W::Snorm16x4,
    }
}
