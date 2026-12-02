use super::{Page, Renderer, Result, bind, encode, kernel};
use crate::graphics::{
    modern::{BufferData, Draw, IndexBuffer},
    programmable::{Assembly, IndexWidth},
};
use wgpu::{BufferUsages as Usage, util::DeviceExt};

pub(super) const INDEXED_ASSEMBLY_PAGE: u32 = 8192;

pub(in crate::webgpu) struct PrimitiveAssembly {
    indices: IndexBuffer,
    source: wgpu::Buffer,
    expanded: wgpu::Buffer,
    bounds: wgpu::Buffer,
    pending: wgpu::Buffer,
    corners: u32,
    flags: u32,
    arguments: wgpu::Buffer,
}

impl PrimitiveAssembly {
    pub(in crate::webgpu) fn raster(
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        max_vertices: u32,
        corners: u32,
    ) -> Result<Self> {
        let strip = matches!(
            draw.pipeline.topology,
            Assembly::LineStrip | Assembly::TriangleStrip
        );
        Self::new(
            renderer,
            draw,
            None,
            max_vertices,
            [corners, u32::from(strip)],
        )
    }

    pub(super) fn new(
        renderer: &mut Renderer,
        draw: &Draw<'_>,
        bounds: Option<&wgpu::Buffer>,
        max_vertices: u32,
        [corners, flags]: [u32; 2],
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
        Ok(Self {
            indices: IndexBuffer {
                data: BufferData::Device(memory),
                byte_offset: 0,
                format: IndexWidth::U32,
            },
            source,
            expanded,
            bounds,
            pending: buffer(
                "Direct3D partial primitive and prefix",
                33 * 4,
                Usage::STORAGE,
            ),
            corners,
            flags,
            arguments: buffer(
                "Direct3D primitive assembly arguments",
                16,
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
