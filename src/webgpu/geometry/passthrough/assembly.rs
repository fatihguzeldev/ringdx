use super::{Page, Renderer, Result, Usage, bind, encode, kernel};
use crate::graphics::{
    modern::{BufferData, Draw, IndexBuffer},
    programmable::IndexWidth,
};
use wgpu::util::DeviceExt;

pub(super) struct PrimitiveAssembly {
    pub(super) indices: IndexBuffer,
    source: wgpu::Buffer,
    expanded: wgpu::Buffer,
    bounds: wgpu::Buffer,
    pending: wgpu::Buffer,
    arguments: wgpu::Buffer,
}

impl PrimitiveAssembly {
    pub(super) fn new(
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        bounds: Option<&wgpu::Buffer>,
        max_vertices: u32,
    ) -> Result<Self> {
        let bounds = bounds.cloned().unwrap_or_else(|| {
            renderer
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D passthrough count"),
                    contents: bytemuck::bytes_of(&(draw.range.end - draw.range.start)),
                    usage: Usage::STORAGE,
                })
        });
        let source = draw.indices.map_or_else(
            || Ok(bounds.clone()),
            |input| renderer.geometry_source(&input.data),
        )?;
        let expanded = renderer.geometry_buffer(max_vertices, 4)?;
        let memory = renderer.adopt_buffer_memory(expanded.clone(), expanded.size() as u32)?;
        let buffer = |label, size, usage| {
            renderer.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        Ok(Self {
            indices: IndexBuffer {
                data: BufferData::Device(memory),
                byte_offset: 0,
                format: IndexWidth::U32,
            },
            source,
            expanded,
            bounds,
            pending: buffer("Direct3D partial primitive", 32 * 4, Usage::STORAGE),
            arguments: buffer(
                "Direct3D assembled passthrough arguments",
                16,
                Usage::STORAGE | Usage::INDIRECT,
            ),
        })
    }

    pub(super) fn encode(
        &self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        page: &Page,
        corners: u32,
        strip: bool,
    ) -> wgpu::Buffer {
        let (offset, width, length) = draw.indices.map_or((0, 0, 0), |indices| {
            let width = match indices.format {
                IndexWidth::U16 => 2,
                IndexWidth::U32 => 4,
            };
            (indices.byte_offset, width, indices.data.size())
        });
        let params = [
            [draw.range.start, page.first_primitive, page.count, corners],
            [offset, width, length, u32::from(strip)],
        ];
        let params = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D passthrough assembly page"),
                contents: bytemuck::bytes_of(&params),
                usage: Usage::UNIFORM,
            });
        let pipeline = renderer
            .geometry
            .passthrough_assembly
            .get_or_insert_with(|| {
                kernel(
                    &renderer.device,
                    "Direct3D passthrough primitive assembly",
                    concat!(
                        include_str!("../../../graphics/ia_index.wgsl"),
                        include_str!("assembly.wgsl"),
                    ),
                    "assemble_primitives",
                    None,
                )
            });
        let group = bind(
            &renderer.device,
            &pipeline.get_bind_group_layout(0),
            [
                &self.source,
                &self.bounds,
                &self.expanded,
                &self.pending,
                &self.arguments,
                &params,
            ],
        );
        let groups = if width == 0 {
            page.count.div_ceil(64)
        } else {
            1
        };
        encode(encoder, pipeline, &group, [groups, 1]);
        self.arguments.clone()
    }
}
