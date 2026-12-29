use super::{
    Renderer, Result,
    compute::{self, stage_buffers, stage_writes},
    modern::{CapturedPrimitiveIds, IndirectRaster, textures, uniforms},
};
use crate::{
    graphics::{
        RenderError,
        modern::{
            BufferData, BufferMemory, Draw, GeometryDraw, VertexFormat, VertexInput, VertexStream,
        },
        programmable::IndexWidth,
    },
    shaders::dxbc::{
        GEOMETRY_CONSTANT_BINDING_BASE, GeometryOutput, GeometryShader, ResourceStage, SystemValue,
    },
};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

mod passthrough;
mod primitive_assembly;
mod statistics;
pub(super) mod stream_output;

pub(super) use super::grid::grid;
pub(super) use primitive_assembly::{INDEXED_ASSEMBLY_PAGE, PrimitiveAssembly};

const THREADS: u32 = 64;
const SCRATCH_BYTES: u64 = 32 << 20;

pub(super) struct Page {
    pub(super) count: u32,
    pub(super) first_primitive: u32,
    pub(super) first_instance: u32,
    pub(super) primitives_per_instance: u32,
}

pub(super) struct AssemblyInput<'a> {
    pub(super) streams: &'a [VertexInput],
    pub(super) corners: u32,
    pub(super) registers: u32,
}

#[derive(Clone, Copy)]
pub(super) struct CapturedGeometry<'a> {
    pub(super) vertices: &'a wgpu::Buffer,
    pub(super) counts: &'a wgpu::Buffer,
    pub(super) patch_count: u32,
    pub(super) primitive_ids: bool,
}

struct GeometryPageSource<'a> {
    bounds: Option<&'a wgpu::Buffer>,
    captured: Option<CapturedGeometry<'a>>,
    assembly: Option<&'a PrimitiveAssembly>,
    resources: [&'a Option<wgpu::BindGroup>; 2],
    writes: Option<&'a stage_writes::Bindings>,
    program: &'a Compiled,
}

struct Scratch {
    vertex_input: wgpu::Buffer,
    vertex_output: wgpu::Buffer,
    geometry_output: wgpu::Buffer,
    counts: wgpu::Buffer,
    raster: wgpu::Buffer,
    local_prefix: wgpu::Buffer,
    group_prefix: wgpu::Buffer,
    arguments: wgpu::Buffer,
    capture_input: BufferMemory,
    capture_output: BufferMemory,
    raster_stream: BufferMemory,
}

#[derive(Default)]
pub(super) struct State {
    assemble: Option<wgpu::ComputePipeline>,
    strips: Option<Strips>,
    passthrough_count: Option<wgpu::ComputePipeline>,
    primitive_assembly: Option<wgpu::ComputePipeline>,
    statistics: Option<wgpu::ComputePipeline>,
    passthrough_statistics: Option<wgpu::ComputePipeline>,
    stream_output: Option<stream_output::State>,
    empty: Option<wgpu::Buffer>,
    programs: HashMap<
        (
            *const GeometryShader,
            textures::SamplerSettings,
            textures::atlas::Mode,
            stage_buffers::Budget,
        ),
        Compiled,
    >,
}

struct Strips {
    layout: wgpu::BindGroupLayout,
    scan_group: wgpu::ComputePipeline,
    scan_draw: wgpu::ComputePipeline,
    expand: wgpu::ComputePipeline,
}

#[derive(Clone)]
struct Compiled {
    owner: Weak<GeometryShader>,
    sampled: Option<wgpu::BindGroupLayout>,
    storage: Option<wgpu::BindGroupLayout>,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl Renderer {
    pub(super) fn run_geometry(
        &mut self,
        draw: &Draw<'_>,
        geometry: GeometryDraw<'_>,
        scopes: &[BufferMemory],
        rasterize: bool,
        bounds: Option<&wgpu::Buffer>,
    ) -> Result<()> {
        self.run_geometry_source(draw, geometry, scopes, rasterize, bounds, None)
    }

    pub(super) fn run_geometry_captured(
        &mut self,
        draw: &Draw<'_>,
        geometry: GeometryDraw<'_>,
        scopes: &[BufferMemory],
        rasterize: bool,
        bounds: &wgpu::Buffer,
        captured: CapturedGeometry<'_>,
    ) -> Result<()> {
        self.run_geometry_source(
            draw,
            geometry,
            scopes,
            rasterize,
            Some(bounds),
            Some(captured),
        )
    }

    fn run_geometry_source(
        &mut self,
        draw: &Draw<'_>,
        geometry: GeometryDraw<'_>,
        scopes: &[BufferMemory],
        rasterize: bool,
        bounds: Option<&wgpu::Buffer>,
        captured: Option<CapturedGeometry<'_>>,
    ) -> Result<()> {
        let plan = geometry.pipeline;
        let Some(shader) = plan.stage.shader() else {
            return self.run_passthrough(draw, geometry, scopes, rasterize, bounds, captured);
        };
        let corners = shader.input_primitive().vertices();
        let topology = plan.topology();
        let indexed = captured.is_none() && draw.indices.is_some();
        let assemble = topology.needs_assembly(indexed);
        let extra_primitives = topology.assembly_extra_primitives(indexed);
        let units = topology.assembly_units(draw.range.end - draw.range.start, indexed);
        if units == 0 {
            return Ok(());
        }
        let total = u64::from(units) * u64::from(draw.instances.end - draw.instances.start);
        let registers = shader.output_register_count();
        let factor = match shader.output_topology() {
            GeometryOutput::PointList => 1,
            GeometryOutput::LineStrip => 2,
            GeometryOutput::TriangleStrip => 3,
        };
        let [records, invocations, emitted, vertices] = [
            corners,
            shader.instances(),
            shader.instances() * shader.max_vertices(),
            shader.instances() * shader.max_vertices() * factor,
        ];
        let bytes = [
            u32::from(captured.is_none()) * records * (plan.input_register_count() + 1) * 16,
            u32::from(captured.is_none()) * records * plan.capture_register_count() * 16,
            emitted * (registers + 1) * 16,
            invocations * 4,
            vertices * registers * 16,
            invocations * 4,
        ];
        let per_buffer_limit = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size);
        let primitive_bytes =
            u64::from(bytes.iter().sum::<u32>() + u32::from(assemble) * corners * 4);
        let max_primitives = (SCRATCH_BYTES.max(primitive_bytes) / primitive_bytes)
            .min(per_buffer_limit / u64::from(*bytes.iter().max().unwrap()))
            .saturating_sub(u64::from(extra_primitives))
            .min(total);
        let max_primitives = if indexed {
            max_primitives.min(u64::from(INDEXED_ASSEMBLY_PAGE))
        } else {
            max_primitives
        };
        if max_primitives == 0 {
            return Err(RenderError::Unsupported);
        }
        let reflection = shader.sampled_resources();
        let declarations = shader.storage_buffers();
        let writes = stage_writes::Plan::new(self, draw, shader.uav_shader().as_slice())?;
        let buffer_budget = stage_buffers::budget(
            &self.limits,
            shader.constant_buffers(),
            GEOMETRY_CONSTANT_BINDING_BASE,
            (
                4 + u32::from(shader.uses_primitive_id()),
                writes.as_ref().map(|p| p.layout),
            ),
            declarations,
            reflection,
            geometry.shader_resources,
        )?;
        let atlas = textures::atlas::stage_mode(
            reflection.textures,
            reflection.pairs,
            geometry.resources,
            &compute::capture_buffers::sampled_limits(&self.limits, buffer_budget.paged),
            self.features,
        )
        .with_tiled_buffers(
            buffer_budget.paged
                && compute::capture_buffers::has_tiled_reads(
                    declarations.iter().copied(),
                    geometry.shader_resources,
                ),
        );
        let program = {
            let bias = textures::SamplerSettings::stage_atlas(
                reflection,
                geometry.resources,
                atlas.enabled(),
            );
            self.geometry
                .program(&self.device, shader, bias, buffer_budget, atlas)
                .clone()
        };
        if program.storage.is_some() || program.sampled.is_some() || writes.is_some() {
            self.flush()?;
        }
        let writes = writes
            .map(|p| p.bind(self, draw, &program.pipeline))
            .transpose()?;
        let buffers = program
            .storage
            .as_ref()
            .map(|layout| {
                self.stage_buffer_srvs(
                    layout,
                    declarations,
                    geometry.shader_resources,
                    buffer_budget
                        .packed
                        .then_some((ResourceStage::Geometry, buffer_budget.paged)),
                )
            })
            .transpose()?;
        let sampled = program
            .sampled
            .as_ref()
            .map(|layout| {
                self.stage_shader_resources(
                    reflection,
                    layout,
                    geometry.resources,
                    textures::raster_samples(draw),
                    atlas,
                )
            })
            .transpose()?
            .map(|resources| resources.group.clone());
        let scratch_primitives = max_primitives as u32 + extra_primitives;
        let allocate = |stride| self.geometry_buffer(scratch_primitives, stride);
        let [
            vertex_input,
            vertex_output,
            geometry_output,
            counts,
            raster,
            local_prefix,
        ] = bytes.map(allocate);
        let (vertex_input, vertex_output, raster) = (vertex_input?, vertex_output?, raster?);
        let group_prefix =
            self.geometry_buffer((scratch_primitives * invocations).div_ceil(THREADS), 4)?;
        let arguments = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D geometry raster arguments"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
            mapped_at_creation: false,
        });
        let scratch = Scratch {
            capture_input: self
                .adopt_buffer_memory(vertex_input.clone(), vertex_input.size() as u32)?,
            capture_output: self
                .adopt_buffer_memory(vertex_output.clone(), vertex_output.size() as u32)?,
            raster_stream: self.adopt_buffer_memory(raster.clone(), raster.size() as u32)?,
            vertex_input,
            vertex_output,
            geometry_output: geometry_output?,
            counts: counts?,
            local_prefix: local_prefix?,
            group_prefix,
            arguments,
            raster,
        };
        let assembly = if assemble {
            let guarded = self.guard_geometry_count(draw, bounds)?;
            Some(PrimitiveAssembly::new(
                self,
                draw,
                guarded.as_ref().or(bounds),
                scratch_primitives * corners,
                topology,
                corners,
                shader.uses_primitive_id(),
            )?)
        } else {
            None
        };
        let mut first = 0;
        let result = loop {
            if first == total {
                break Ok(());
            }
            let first_primitive = first % u64::from(units);
            let available = if assemble {
                u64::from(units) - first_primitive
            } else {
                total - first
            };
            let count = available
                .min(max_primitives)
                .min(u64::from(u32::MAX) - first_primitive + 1);
            if let Err(error) = self.run_geometry_page(
                draw,
                geometry,
                &scratch,
                Page {
                    count: count as u32,
                    first_primitive: first_primitive as u32,
                    first_instance: (first / u64::from(units)) as u32,
                    primitives_per_instance: units,
                },
                scopes,
                (
                    rasterize,
                    GeometryPageSource {
                        bounds,
                        captured,
                        assembly: assembly.as_ref(),
                        resources: [&buffers, &sampled],
                        writes: writes.as_ref(),
                        program: &program,
                    },
                ),
            ) {
                break Err(error);
            }
            first += count;
        };
        if captured.is_none() {
            self.release_compute_bindings(&plan.capture);
        }
        result
    }

    fn run_geometry_page(
        &mut self,
        draw: &Draw<'_>,
        geometry: GeometryDraw<'_>,
        scratch: &Scratch,
        page: Page,
        scopes: &[BufferMemory],
        (
            rasterize,
            GeometryPageSource {
                bounds,
                captured,
                assembly,
                resources,
                writes,
                program,
            },
        ): (bool, GeometryPageSource<'_>),
    ) -> Result<()> {
        let plan = geometry.pipeline;
        let shader = plan.stage.shader().unwrap();
        let corners = shader.input_primitive().vertices();
        // Raster must consume the previous page before this page can reuse its buffers.
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let arguments = assembly.map(|assembly| assembly.encode(self, &mut encoder, draw, &page));
        let page = if let Some(assembly) = assembly {
            assembly.capture_page(page)
        } else {
            page
        };
        let assembled = assembly.map(|assembly| assembly.draw(draw, page.count * corners));
        let invocations = page.count * shader.instances();
        let registers = shader.output_register_count();
        let factor = match shader.output_topology() {
            GeometryOutput::PointList => 1,
            GeometryOutput::LineStrip => 2,
            GeometryOutput::TriangleStrip => 3,
        };
        let vertices = invocations * shader.max_vertices() * factor;
        let source_vertices = if let Some(captured) = captured {
            captured.vertices
        } else {
            self.capture_geometry_inputs(
                &mut encoder,
                assembled.as_ref().unwrap_or(draw),
                geometry,
                &page,
                corners,
                (
                    &scratch.vertex_input,
                    &scratch.capture_input,
                    &scratch.capture_output,
                ),
            )?;
            &scratch.vertex_output
        };
        let (draw_gate, guarded_bounds) = if let Some(arguments) = arguments {
            (3, Some(arguments))
        } else {
            let gate = match (bounds, draw.predicate) {
                (Some(_), _) => 1,
                (None, Some(_)) => 2,
                (None, None) => 0,
            };
            (gate, self.guard_geometry_count(draw, bounds)?)
        };
        let bounds = guarded_bounds.as_ref().or(bounds);
        let draw_bounds = bounds.or(self.geometry.empty.as_ref()).unwrap().clone();
        let patches = captured.map_or_else(
            || self.geometry.empty.as_ref().unwrap().clone(),
            |source| source.counts.clone(),
        );
        if let Some(writes) = writes {
            writes.copy(&mut encoder, true);
        }
        self.invoke_geometry(
            &mut encoder,
            (shader, program),
            geometry.geometry_constants,
            (resources, writes),
            [
                source_vertices,
                &scratch.geometry_output,
                &scratch.counts,
                &draw_bounds,
                &patches,
            ],
            [
                invocations,
                page.primitives_per_instance,
                plan.capture_register_count(),
                page.first_primitive,
                draw_gate | (u32::from(!draw.pipeline_statistics.is_empty()) << 2),
                captured.map_or(0, |source| source.patch_count),
            ],
        )?;
        if let Some(writes) = writes {
            writes.copy(&mut encoder, false);
        }
        let expansion = [invocations, shader.max_vertices(), registers, factor];
        self.record_geometry_statistics(
            &mut encoder,
            draw.pipeline_statistics,
            scratch,
            &draw_bounds,
            expansion,
            [
                shader.instances(),
                corners,
                u32::from(captured.is_none()),
                u32::from(draw_gate == 3),
            ],
        )?;

        let raster_stream = if rasterize {
            plan.rasterized_stream()
        } else {
            None
        };
        let mut outputs = 0u8;
        if let Some(layout) = plan.stream_output() {
            for (slot, target) in layout.slots.iter().zip(geometry.stream_outputs) {
                if let Some(slot) = slot
                    && (target.is_some()
                        || geometry
                            .queries
                            .iter()
                            .any(|scope| scope.stream.is_none_or(|stream| stream == slot.stream)))
                {
                    outputs |= 1 << slot.stream;
                }
            }
        }
        let layers = draw.render_layers.layer_count();
        let layer_output = raster_stream.filter(|_| layers > 1).and_then(|_| {
            plan.raster_outputs()
                .iter()
                .find(|output| output.system_value == SystemValue::RenderTargetArrayIndex)
        });
        // Stream output sees the full strip; only rasterization filters it by layer.
        let streams = (0..4u8)
            .filter(|&stream| Some(stream) != raster_stream && outputs & (1 << stream) != 0)
            .chain(
                raster_stream
                    .filter(|&stream| layer_output.is_none() || outputs & (1 << stream) != 0),
            );
        for stream in streams {
            self.expand_geometry_stream(&mut encoder, scratch, expansion, stream, None)?;
            self.encode_stream_output(
                &mut encoder,
                geometry,
                [&scratch.raster, &scratch.arguments],
                stream,
                factor,
                registers,
            )?;
        }
        self.queue.submit([encoder.finish()]);
        self.mark_expanded_uavs(draw, captured.is_none().then_some(&plan.capture), &[writes]);
        for scope in draw.pipeline_statistics {
            self.mark_buffer_memory_written(scope);
        }
        let Some(stream) = raster_stream else {
            return Ok(());
        };
        let streams = [Some(VertexStream {
            slot: 0,
            data: BufferData::Device(scratch.raster_stream.clone()),
            byte_offset: 0,
            stride: registers * 16,
            per_instance: false,
        })];
        let raster = Draw {
            predicate: None,
            geometry: None,
            streams: &streams,
            indices: None,
            base_vertex: 0,
            range: 0..vertices,
            instances: 0..1,
            raster: draw.raster.clone(),
            ..*draw
        };
        let indirect = IndirectRaster::captured(
            &scratch.arguments,
            &scratch.raster,
            CapturedPrimitiveIds::Geometry,
        );
        let Some(output) = layer_output else {
            return self.render_modern_draw(&raster, scopes, Some(&indirect));
        };
        for layer in 0..layers {
            self.flush()?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.expand_geometry_stream(
                &mut encoder,
                scratch,
                expansion,
                stream,
                Some([layers, layer, output.location, output.mask.trailing_zeros()]),
            )?;
            self.queue.submit([encoder.finish()]);
            let attachments = draw.render_layers.select(layer);
            self.render_modern_draw(
                &Draw {
                    targets: attachments.targets,
                    depth: attachments.depth,
                    range: raster.range.clone(),
                    instances: 0..1,
                    raster: raster.raster.clone(),
                    ..raster
                },
                scopes,
                Some(&indirect),
            )?;
        }
        Ok(())
    }

    fn expand_geometry_stream(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scratch: &Scratch,
        [invocations, max_vertices, registers, factor]: [u32; 4],
        stream: u8,
        filter: Option<[u32; 4]>,
    ) -> Result<()> {
        let groups = grid(
            invocations,
            self.limits.max_compute_workgroups_per_dimension,
        )?;
        let strips = self
            .geometry
            .strips
            .get_or_insert_with(|| Strips::new(&self.device));
        let uniforms = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D geometry strip constants"),
                contents: bytemuck::bytes_of(&[
                    [invocations, max_vertices, registers, factor],
                    [
                        groups[0] * THREADS,
                        invocations.div_ceil(THREADS),
                        u32::from(stream),
                        0,
                    ],
                    filter.unwrap_or_default(),
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = bind(
            &self.device,
            &strips.layout,
            [
                &scratch.geometry_output,
                &scratch.counts,
                &scratch.raster,
                &uniforms,
                &scratch.local_prefix,
                &scratch.group_prefix,
                &scratch.arguments,
            ],
        );
        encode(encoder, &strips.scan_group, &group, groups);
        encode(encoder, &strips.scan_draw, &group, [1, 1]);
        encode(encoder, &strips.expand, &group, groups);
        Ok(())
    }

    fn guard_geometry_count(
        &mut self,
        draw: &Draw<'_>,
        bounds: Option<&wgpu::Buffer>,
    ) -> Result<Option<wgpu::Buffer>> {
        use super::predication::Arguments;

        let valid_vertices = [draw.range.end - draw.range.start];
        draw.predicate
            .map(|predicate| {
                let bounds = bounds.map_or(Arguments::Direct(&valid_vertices), |buffer| {
                    Arguments::Indirect {
                        buffer,
                        offset: 0,
                        count: 1,
                    }
                });
                self.guard_arguments(predicate, bounds)
            })
            .transpose()
    }

    fn capture_geometry_inputs(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        geometry: GeometryDraw<'_>,
        page: &Page,
        corners: u32,
        (input, capture_input, capture_output): (&wgpu::Buffer, &BufferMemory, &BufferMemory),
    ) -> Result<()> {
        let plan = geometry.pipeline;
        let records = page.count * corners;
        self.assemble_capture(
            encoder,
            draw,
            AssemblyInput {
                streams: &plan.inputs,
                corners,
                registers: plan.input_register_count(),
            },
            page,
            input,
        )?;
        let dispatch = grid(records, self.limits.max_compute_workgroups_per_dimension)?;
        self.prepare_vertex_capture(
            draw,
            &plan.capture,
            geometry.vertex_constants,
            [
                (capture_input, capture_input.size()),
                (capture_output, capture_output.size()),
            ],
            [dispatch[0], dispatch[1], 1],
            draw.predicate,
        )?
        .encode(encoder);
        Ok(())
    }

    pub(super) fn geometry_buffer(&self, count: u32, stride: u32) -> Result<wgpu::Buffer> {
        let size = (u64::from(count) * u64::from(stride)).max(16);
        if size
            > self
                .limits
                .max_buffer_size
                .min(self.limits.max_storage_buffer_binding_size)
            || size > u64::from(u32::MAX)
        {
            return Err(RenderError::Unsupported);
        }
        Ok(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D geometry register storage"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    }

    pub(super) fn assemble_raster_vertices(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        input_registers: u32,
        corners: u32,
        [count, first]: [u32; 2],
        dest: &wgpu::Buffer,
    ) -> Result<()> {
        let per_instance = (draw.range.end - draw.range.start) / corners;
        self.assemble_capture(
            encoder,
            draw,
            AssemblyInput {
                streams: &draw.pipeline.inputs,
                corners,
                registers: input_registers,
            },
            &Page {
                count,
                first_primitive: first % per_instance,
                first_instance: first / per_instance,
                primitives_per_instance: per_instance,
            },
            dest,
        )
    }

    pub(super) fn assemble_capture(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        input: AssemblyInput<'_>,
        page: &Page,
        dest: &wgpu::Buffer,
    ) -> Result<()> {
        let corners = input.corners;
        let records = page.count * corners;
        let empty = self
            .geometry
            .empty
            .get_or_insert_with(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D unused geometry input"),
                    size: 16,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                })
            })
            .clone();
        let (indices, offset, width, index_len) = if let Some(indices) = draw.indices {
            let width = match indices.format {
                IndexWidth::U16 => 2,
                IndexWidth::U32 => 4,
            };
            (
                self.geometry_source(&indices.data)?,
                indices.byte_offset,
                width,
                indices.data.size(),
            )
        } else {
            (empty.clone(), 0, 0, 0)
        };
        let sources: Vec<_> = input
            .streams
            .iter()
            .map(|input| {
                let stream = draw.streams[input.slot as usize]
                    .as_ref()
                    .ok_or(RenderError::InvalidCall)?;
                Ok((input, stream, self.geometry_source(&stream.data)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let pipeline = self.geometry.assemble.get_or_insert_with(|| {
            kernel(
                &self.device,
                "Direct3D geometry input assembly",
                concat!(
                    include_str!("../graphics/ia_index.wgsl"),
                    include_str!("../graphics/ia_vertex.wgsl"),
                    include_str!("geometry/assemble.wgsl")
                ),
                "assemble",
                None,
            )
        });
        let layout = pipeline.get_bind_group_layout(0);
        let groups = grid(records, self.limits.max_compute_workgroups_per_dimension)?;
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            let mut put = |source: &wgpu::Buffer, params: &[[u32; 4]; 37]| {
                let uniforms = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Direct3D geometry input constants"),
                        contents: bytemuck::cast_slice(params),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                let group = bind(&self.device, &layout, [source, &indices, dest, &uniforms]);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(groups[0], groups[1], 1);
            };
            let mut params = [[0; 4]; 37];
            params[0] = [
                draw.range.start,
                draw.base_vertex as u32,
                draw.instances.start,
                page.first_primitive,
            ];
            params[1] = [
                page.primitives_per_instance,
                corners,
                input.registers + 1,
                records,
            ];
            params[3] = [offset, width, page.first_instance, index_len];
            params[4] = [0, groups[0] * THREADS, 1, 0];
            put(&empty, &params);
            for (layout, stream, gpu) in sources {
                params[2] = [
                    stream.byte_offset,
                    stream.stride,
                    u32::from(layout.per_instance),
                    stream.data.size(),
                ];
                let attrs = layout
                    .attributes
                    .iter()
                    .filter(|attribute| attribute.location < input.registers);
                params[4] = [
                    attrs.clone().count() as u32,
                    groups[0] * THREADS,
                    0,
                    draw.pipeline.instance_steps[layout.slot as usize],
                ];
                for (i, attribute) in attrs.enumerate() {
                    let format = match attribute.format {
                        VertexFormat::Packed(format) => format.encoding(),
                        VertexFormat::Uint8x4 => 1,
                        VertexFormat::Unorm8x4 => 2,
                        VertexFormat::Sint16x2 | VertexFormat::Sint16x4 => 3,
                        VertexFormat::Snorm16x2 | VertexFormat::Snorm16x4 => 4,
                        VertexFormat::Float1
                        | VertexFormat::Float2
                        | VertexFormat::Float3
                        | VertexFormat::Float4 => 5,
                        _ => 0,
                    };
                    params[5 + i] = [
                        attribute.location,
                        attribute.offset,
                        attribute.format.bytes(),
                        format,
                    ];
                }
                put(&gpu, &params);
            }
        }
        Ok(())
    }

    fn invoke_geometry(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        (shader, program): (&GeometryShader, &Compiled),
        constants: &[Option<BufferMemory>],
        ([buffers, sampled], writes): (
            [&Option<wgpu::BindGroup>; 2],
            Option<&stage_writes::Bindings>,
        ),
        [vertex, output, counts, draw_bounds, patches]: [&wgpu::Buffer; 5],
        [
            invocations,
            primitives,
            stride,
            first_primitive,
            draw_gate,
            patch_count,
        ]: [u32; 6],
    ) -> Result<()> {
        let uniforms: Vec<_> = shader
            .constant_buffers()
            .iter()
            .map(|constant| {
                let memory = constants
                    .get(constant.slot as usize)
                    .and_then(Option::as_ref);
                let size = u64::from(constant.registers) * 16;
                let (buffer, offset) = self.compute_uniform_binding(memory, size)?;
                Ok((
                    constant.slot + GEOMETRY_CONSTANT_BINDING_BASE,
                    size,
                    buffer,
                    offset,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let (layout, pipeline) = (&program.layout, &program.pipeline);
        let block = self.limits.max_compute_workgroups_per_dimension * THREADS;
        for first in (0..invocations).step_by(block as usize) {
            let count = (invocations - first).min(block);
            let params = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D geometry dispatch constants"),
                    contents: bytemuck::bytes_of(&[
                        count,
                        first,
                        primitives,
                        stride,
                        first_primitive,
                        draw_gate,
                        patch_count,
                        0,
                    ]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let mut entries: Vec<_> = [vertex, output, counts, &params, draw_bounds]
                .into_iter()
                .enumerate()
                .map(|(binding, buffer)| wgpu::BindGroupEntry {
                    binding: binding as u32,
                    resource: buffer.as_entire_binding(),
                })
                .collect();
            entries.extend(uniforms.iter().map(|(binding, size, buffer, offset)| {
                wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset: *offset,
                        size: std::num::NonZeroU64::new(*size),
                    }),
                }
            }));
            if shader.uses_primitive_id() {
                entries.push(wgpu::BindGroupEntry {
                    binding: 19,
                    resource: patches.as_entire_binding(),
                });
            }
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D geometry shader resources"),
                layout,
                entries: &entries,
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(buffers) = buffers {
                pass.set_bind_group(stage_buffers::GROUP, buffers, &[]);
            }
            if let Some(sampled) = sampled {
                pass.set_bind_group(textures::GROUP, sampled, &[]);
            }
            if let Some(writes) = writes {
                writes.set(&mut pass);
            }
            pass.dispatch_workgroups(count.div_ceil(THREADS), 1, 1);
        }
        Ok(())
    }

    fn geometry_source(&mut self, data: &BufferData) -> Result<wgpu::Buffer> {
        if u64::from(data.size()).next_multiple_of(4) > self.limits.max_storage_buffer_binding_size
        {
            return Err(RenderError::Unsupported);
        }
        match data {
            BufferData::Host(data) => self.bind_program_buffer(data),
            BufferData::Device(data) => self.realize_buffer_memory(data),
        }
    }
}

impl Strips {
    fn new(device: &wgpu::Device) -> Self {
        use wgpu::BufferBindingType::{Storage, Uniform};

        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D geometry strip resources"),
            entries: &[
                compute::buffer_layout(0, Storage { read_only: true }, 16),
                compute::buffer_layout(1, Storage { read_only: true }, 4),
                compute::buffer_layout(2, Storage { read_only: false }, 16),
                compute::buffer_layout(3, Uniform, 48),
                compute::buffer_layout(4, Storage { read_only: false }, 4),
                compute::buffer_layout(5, Storage { read_only: false }, 4),
                compute::buffer_layout(6, Storage { read_only: false }, 16),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Direct3D geometry strip pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D geometry strip assembly"),
            source: wgpu::ShaderSource::Wgsl(include_str!("geometry/expand.wgsl").into()),
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Direct3D geometry strip assembly"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let scan_group = pipeline("scan_group");
        let scan_draw = pipeline("scan_draw");
        let expand = pipeline("expand");
        Self {
            layout,
            scan_group,
            scan_draw,
            expand,
        }
    }
}

impl State {
    fn program(
        &mut self,
        device: &wgpu::Device,
        shader: &Rc<GeometryShader>,
        bias: textures::SamplerSettings,
        budget: stage_buffers::Budget,
        atlas: textures::atlas::Mode,
    ) -> &Compiled {
        let key = (Rc::as_ptr(shader), bias.clone(), atlas, budget);
        if !self.programs.contains_key(&key) && self.programs.len() >= 64 {
            self.programs
                .retain(|_, program| program.owner.strong_count() != 0);
            if self.programs.len() >= 64 {
                self.programs.clear();
            }
        }
        self.programs.entry(key).or_insert_with(|| {
            use wgpu::BufferBindingType::{Storage, Uniform};
            let mut entries = vec![
                compute::buffer_layout(0, Storage { read_only: true }, 16),
                compute::buffer_layout(1, Storage { read_only: false }, 16),
                compute::buffer_layout(2, Storage { read_only: false }, 4),
                compute::buffer_layout(3, Uniform, 32),
                compute::buffer_layout(4, Storage { read_only: true }, 4),
            ];
            if shader.uses_primitive_id() {
                entries.push(compute::buffer_layout(19, Storage { read_only: true }, 16));
            }
            entries.extend(shader.constant_buffers().iter().map(|constant| {
                stage_buffers::constant_layout(
                    constant.slot + GEOMETRY_CONSTANT_BINDING_BASE,
                    constant.registers,
                    budget.spilled,
                )
            }));
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Direct3D geometry resource layout"),
                entries: &entries,
            });
            let sampled = textures::stage_layout_atlas(device, shader.sampled_resources(), atlas);
            let storage = stage_buffers::layout(device, shader.storage_buffers(), budget);
            let writes = budget
                .writes
                .map(|w| w.layout(device, shader.uav_shader().as_slice()));
            let groups = [
                Some(&layout),
                storage.as_ref(),
                sampled.as_ref(),
                writes.as_ref(),
            ];
            let group_count = if writes.is_some() {
                4
            } else if sampled.is_some() {
                3
            } else if storage.is_some() {
                2
            } else {
                1
            };
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Direct3D geometry pipeline layout"),
                bind_group_layouts: &groups[..group_count],
                immediate_size: 0,
            });
            let source = if budget.packed {
                crate::shaders::dxbc::pack_stage_buffer_srvs(shader.source(), budget.paged).into()
            } else {
                std::borrow::Cow::Borrowed(shader.source())
            };
            let source = if budget.spilled == 0 {
                source
            } else {
                uniforms::storage_source(&source, budget.spilled).into()
            };
            let source = bias.specialize(source, ResourceStage::Geometry);
            let mut source = atlas.source(source, textures::GROUP);
            if let Some(writes) = budget.writes {
                writes.emit(&mut source, shader.uav_shader().as_slice());
            }
            let pipeline = kernel(
                device,
                "Direct3D geometry shader",
                &source,
                "geometry_main",
                Some(&pipeline_layout),
            );
            Compiled {
                owner: Rc::downgrade(shader),
                sampled,
                storage,
                layout,
                pipeline,
            }
        })
    }
}

pub(super) fn kernel(
    device: &wgpu::Device,
    label: &str,
    source: &str,
    entry_point: &str,
    layout: Option<&wgpu::PipelineLayout>,
) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout,
        module: &module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

pub(super) fn bind<const N: usize>(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffers: [&wgpu::Buffer; N],
) -> wgpu::BindGroup {
    let entries: [_; N] = std::array::from_fn(|i| wgpu::BindGroupEntry {
        binding: i as u32,
        resource: buffers[i].as_entire_binding(),
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Direct3D geometry resources"),
        layout,
        entries: &entries,
    })
}

pub(super) fn encode(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::ComputePipeline,
    group: &wgpu::BindGroup,
    [x, y]: [u32; 2],
) {
    let mut pass = encoder.begin_compute_pass(&Default::default());
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.dispatch_workgroups(x, y, 1);
}
