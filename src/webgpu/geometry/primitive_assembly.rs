use super::{Page, Renderer, Result, bind, encode, kernel};
use crate::graphics::{
    modern::{Adjacency, BufferData, Draw, IndexBuffer, InputTopology},
    programmable::IndexWidth,
};
use wgpu::{BufferUsages as Usage, util::DeviceExt};

pub(in crate::webgpu) const INDEXED_ASSEMBLY_PAGE: u32 = 8192;

pub(in crate::webgpu) struct PrimitiveAssembly {
    indices: IndexBuffer,
    source: wgpu::Buffer,
    expanded: wgpu::Buffer,
    bounds: wgpu::Buffer,
    pending: wgpu::Buffer,
    corners: u32,
    flags: u32,
    extra_primitives: u32,
    arguments: wgpu::Buffer,
}

impl PrimitiveAssembly {
    pub(in crate::webgpu) fn raster(
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        bounds: Option<&wgpu::Buffer>,
        max_vertices: u32,
        corners: u32,
    ) -> Result<Self> {
        Self::new(
            renderer,
            draw,
            bounds,
            max_vertices,
            InputTopology::Regular(draw.pipeline.topology),
            corners,
            draw.pipeline.reads_primitive_id,
        )
    }

    pub(in crate::webgpu) fn new(
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        bounds: Option<&wgpu::Buffer>,
        max_vertices: u32,
        topology: InputTopology,
        corners: u32,
        primitive_ids: bool,
    ) -> Result<Self> {
        let bounds = bounds.cloned().unwrap_or_else(|| {
            renderer
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D primitive assembly count"),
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
        let adjacency = match topology {
            InputTopology::Adjacency(Adjacency::LineList | Adjacency::LineStrip) => 4,
            InputTopology::Adjacency(Adjacency::TriangleList | Adjacency::TriangleStrip) => 8,
            _ => 0,
        };
        let measure = !draw.pipeline_statistics.is_empty();
        let flags = adjacency
            | (u32::from(primitive_ids) << 1)
            | u32::from(topology.strip())
            | (u32::from(measure) << 4)
            | (u32::from(!draw.pipeline.index_cut) << 5);
        Ok(Self {
            indices: IndexBuffer {
                data: BufferData::Device(memory),
                byte_offset: 0,
                format: IndexWidth::U32,
            },
            source,
            expanded,
            bounds,
            pending: buffer("Direct3D partial primitive and prefix", 8, Usage::STORAGE),
            corners,
            flags,
            extra_primitives: topology.assembly_extra_primitives(draw.indices.is_some()),
            arguments: buffer(
                "Direct3D primitive assembly arguments",
                if measure { 20 } else { 16 },
                Usage::STORAGE | Usage::INDIRECT,
            ),
        })
    }

    pub(in crate::webgpu) fn draw<'a>(&'a self, source: &Draw<'a>, vertices: u32) -> Draw<'a> {
        Draw {
            indices: Some(&self.indices),
            base_vertex: if source.indices.is_some() {
                source.base_vertex
            } else {
                source.range.start as i32
            },
            range: 0..vertices,
            instances: source.instances.clone(),
            raster: source.raster.clone(),
            predicate: None,
            ..*source
        }
    }

    pub(super) fn capture_page(&self, page: Page) -> Page {
        let count = page.count + self.extra_primitives;
        Page {
            first_primitive: 0,
            count,
            primitives_per_instance: count,
            ..page
        }
    }

    pub(in crate::webgpu) fn encode(
        &self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        page: &Page,
    ) -> wgpu::Buffer {
        let (offset, width, length) = draw.indices.map_or((0, 0, 0), |indices| {
            let width = match indices.format {
                IndexWidth::U16 => 2,
                IndexWidth::U32 => 4,
            };
            (indices.byte_offset, width, indices.data.size())
        });
        let params = [
            [
                draw.range.start,
                page.first_primitive,
                page.count,
                self.corners,
            ],
            [offset, width, length, self.flags],
        ];
        let params = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D primitive assembly page"),
                contents: bytemuck::bytes_of(&params),
                usage: Usage::UNIFORM,
            });
        let pipeline = renderer.geometry.primitive_assembly.get_or_insert_with(|| {
            kernel(
                &renderer.device,
                "Direct3D primitive assembly",
                concat!(
                    include_str!("../../graphics/ia_index.wgsl"),
                    include_str!("../../graphics/ia_primitive.wgsl"),
                    include_str!("primitive_assembly.wgsl"),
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
