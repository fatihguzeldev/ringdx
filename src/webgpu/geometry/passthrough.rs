use super::{
    CapturedGeometry, Page, Renderer, Result, SCRATCH_BYTES, THREADS, bind, encode, kernel,
};

mod assembly;

use crate::{
    graphics::{
        RenderError,
        modern::{BufferData, BufferMemory, Draw, GeometryDraw, InputTopology, VertexStream},
        programmable::Assembly,
    },
    webgpu::{modern::IndirectRaster, predication::Arguments},
};
use assembly::PrimitiveAssembly;
use wgpu::{BufferUsages as Usage, util::DeviceExt};

const INDEXED_ASSEMBLY_PAGE: u32 = 8192;

impl Renderer {
    pub(super) fn run_passthrough(
        &mut self,
        draw: &Draw<'_>,
        geometry: GeometryDraw<'_>,
        scopes: &[BufferMemory],
        rasterize: bool,
        bounds: Option<&wgpu::Buffer>,
        captured: Option<CapturedGeometry<'_>>,
    ) -> Result<()> {
        let plan = geometry.pipeline;
        let corners = match plan.topology() {
            InputTopology::Regular(Assembly::Points) => 1,
            InputTopology::Regular(Assembly::Lines | Assembly::LineStrip) => 2,
            InputTopology::Regular(Assembly::Triangles | Assembly::TriangleStrip) => 3,
            InputTopology::Patch(corners) => u32::from(corners),
        };
        let registers = plan.capture_register_count();
        let valid_vertices = draw.range.end - draw.range.start;
        let strip = matches!(
            plan.topology(),
            InputTopology::Regular(Assembly::LineStrip | Assembly::TriangleStrip)
        );
        let indexed = draw.indices.is_some();
        let units = if indexed {
            valid_vertices
        } else if strip {
            valid_vertices.saturating_sub(corners - 1)
        } else {
            valid_vertices / corners
        };
        if valid_vertices < corners {
            return Ok(());
        }

        if let Some(captured) = captured {
            let arguments = bounds.ok_or(RenderError::InvalidCall)?;
            let guarded = draw
                .predicate
                .map(|predicate| {
                    self.guard_arguments(
                        predicate,
                        Arguments::Indirect {
                            buffer: arguments,
                            offset: 0,
                            count: 4,
                        },
                    )
                })
                .transpose()?;
            let arguments = guarded.as_ref().unwrap_or(arguments);
            self.flush()?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.encode_stream_output(
                &mut encoder,
                geometry,
                [captured.vertices, arguments],
                corners,
                registers,
            )?;
            self.queue.submit([encoder.finish()]);
            if rasterize {
                let packet = Draw {
                    geometry: None,
                    predicate: None,
                    range: draw.range.clone(),
                    instances: draw.instances.clone(),
                    raster: draw.raster.clone(),
                    ..*draw
                };
                return self.render_modern_draw(
                    &packet,
                    scopes,
                    Some(&IndirectRaster::captured(arguments, captured.vertices)),
                );
            }
            return Ok(());
        }

        let guarded = draw
            .predicate
            .map(|predicate| {
                let vertices = [valid_vertices];
                let arguments =
                    bounds.map_or(Arguments::Direct(&vertices), |buffer| Arguments::Indirect {
                        buffer,
                        offset: 0,
                        count: 1,
                    });
                self.guard_arguments(predicate, arguments)
            })
            .transpose()?;
        let bounds = guarded.as_ref().or(bounds);
        let [input_stride, output_stride] =
            [(plan.input_register_count() + 1) * 16, registers * 16];
        let assemble_primitives = strip || indexed;
        let per_vertex =
            u64::from(input_stride + output_stride + 4 * u32::from(assemble_primitives));
        let buffer_limit = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size);
        let workgroup_limit = self.limits.max_compute_workgroups_per_dimension;
        let max_patches = (SCRATCH_BYTES / per_vertex)
            .min(buffer_limit / u64::from(input_stride.max(output_stride)))
            .min(u64::from(workgroup_limit) * u64::from(THREADS))
            / u64::from(corners);
        if max_patches == 0 {
            return Err(RenderError::Unsupported);
        }
        let max_patches = units.min(max_patches as u32);
        let max_patches = if indexed {
            max_patches.min(INDEXED_ASSEMBLY_PAGE)
        } else {
            max_patches
        };
        let vertex_input = self.geometry_buffer(max_patches * corners, input_stride)?;
        let vertex_output = self.geometry_buffer(max_patches * corners, output_stride)?;
        let capture_input =
            self.adopt_buffer_memory(vertex_input.clone(), vertex_input.size() as u32)?;
        let capture_output =
            self.adopt_buffer_memory(vertex_output.clone(), vertex_output.size() as u32)?;
        let streams = [Some(VertexStream {
            slot: 0,
            data: BufferData::Device(capture_output.clone()),
            byte_offset: 0,
            stride: output_stride,
            per_instance: false,
        })];
        let assembly = assemble_primitives
            .then(|| PrimitiveAssembly::new(self, draw, bounds, max_patches * corners))
            .transpose()?;
        let assembled = assembly.as_ref().map(|assembly| Draw {
            indices: Some(&assembly.indices),
            base_vertex: if indexed {
                draw.base_vertex
            } else {
                draw.range.start as i32
            },
            range: 0..max_patches * corners,
            instances: draw.instances.clone(),
            raster: draw.raster.clone(),
            predicate: None,
            ..*draw
        });
        let result = (|| {
            for instance in 0..(draw.instances.end - draw.instances.start) {
                for first in (0..units).step_by(max_patches as usize) {
                    let count = (units - first).min(max_patches);
                    self.flush()?;
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    let page = Page {
                        count,
                        first_primitive: first,
                        first_instance: instance,
                        primitives_per_instance: units,
                    };
                    let arguments = if let Some(assembly) = &assembly {
                        assembly.encode(self, &mut encoder, draw, &page, corners, strip)
                    } else {
                        self.passthrough_arguments(&mut encoder, bounds, [first, count, corners, 0])
                    };
                    let page = if assemble_primitives {
                        Page {
                            first_primitive: 0,
                            primitives_per_instance: count,
                            ..page
                        }
                    } else {
                        page
                    };
                    self.capture_geometry_inputs(
                        &mut encoder,
                        assembled.as_ref().unwrap_or(draw),
                        geometry,
                        &page,
                        corners,
                        (&vertex_input, &capture_input, &capture_output),
                    )?;
                    self.encode_stream_output(
                        &mut encoder,
                        geometry,
                        [&vertex_output, &arguments],
                        corners,
                        registers,
                    )?;
                    self.queue.submit([encoder.finish()]);
                    if rasterize {
                        let packet = Draw {
                            geometry: None,
                            predicate: None,
                            streams: &streams,
                            indices: None,
                            base_vertex: 0,
                            range: 0..count * corners,
                            instances: 0..1,
                            raster: draw.raster.clone(),
                            ..*draw
                        };
                        self.render_modern_draw(
                            &packet,
                            scopes,
                            Some(&IndirectRaster::captured(&arguments, &vertex_output)),
                        )?;
                    }
                }
            }
            Ok(())
        })();
        self.release_compute_bindings(&plan.capture);
        result
    }

    fn passthrough_arguments(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        bounds: Option<&wgpu::Buffer>,
        params: [u32; 4],
    ) -> wgpu::Buffer {
        let usage = Usage::STORAGE | Usage::INDIRECT;
        let Some(bounds) = bounds else {
            return self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D passthrough vertices"),
                    contents: bytemuck::bytes_of(&[params[1] * params[2], 1, 0, 0]),
                    usage,
                });
        };
        let arguments = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D bounded passthrough arguments"),
            size: 16,
            mapped_at_creation: false,
            usage,
        });
        let placement = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D passthrough page"),
                contents: bytemuck::bytes_of(&params),
                usage: Usage::UNIFORM,
            });
        let pipeline = self.geometry.passthrough_count.get_or_insert_with(|| {
            kernel(
                &self.device,
                "Direct3D passthrough count",
                include_str!("stream_output/passthrough.wgsl"),
                "prepare",
                None,
            )
        });
        let group = bind(
            &self.device,
            &pipeline.get_bind_group_layout(0),
            [bounds, &arguments, &placement],
        );
        encode(encoder, pipeline, &group, [1, 1]);
        arguments
    }
}
