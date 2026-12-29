use super::{
    Renderer, Result,
    compute::{self, stage_buffers, stage_writes},
    geometry::{
        AssemblyInput, CapturedGeometry, INDEXED_ASSEMBLY_PAGE, Page, PrimitiveAssembly, bind,
        encode, grid, kernel,
    },
    modern::{CapturedPrimitiveIds, IndirectRaster, textures, uniforms},
};
use crate::{
    graphics::{
        RenderError,
        modern::{
            BufferData, BufferMemory, Draw, InputTopology, TessellationDraw, TessellationPipeline,
            VertexStream,
        },
    },
    shaders::dxbc::{
        ComputeConstantBuffer, DOMAIN_CONSTANT_BINDING_BASE, HULL_CONSTANT_BINDING_BASE,
        ResourceStage, SampledResources, StorageUse, SystemValue, TessellationDomain,
        TessellationOutput,
    },
};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};
use wgpu::{
    BufferBindingType::{Storage, Uniform},
    BufferUsages as Usage,
    util::DeviceExt,
};

mod demand;
mod statistics;

const THREADS: u32 = 64;
pub(in crate::webgpu) const MAX_POINTS: u32 = 4225;
pub(in crate::webgpu) const MAX_INDICES: u32 = 24576;
pub(in crate::webgpu) const RESIDENT_MESH_BYTES: u64 = (2 * MAX_POINTS + MAX_INDICES) as u64 * 4;
const SCRATCH_BUDGET: u64 = 32 << 20;

type ProgramKey = (
    *const TessellationPipeline,
    [textures::SamplerSettings; 2],
    [textures::atlas::Mode; 2],
    [stage_buffers::Budget; 2],
);

#[derive(Default)]
pub(super) struct State {
    meshes: HashMap<TessellationDomain, wgpu::ComputePipeline>,
    demand_meshes: demand::Cache,
    finish: Option<Finish>,
    scratch: Option<(ScratchLayout, Rc<Scratch>)>,
    limit_measured_hull: Option<wgpu::ComputePipeline>,
    statistics: Option<wgpu::ComputePipeline>,
    programs: HashMap<ProgramKey, Compiled>,
}

struct Finish {
    offsets: wgpu::ComputePipeline,
    pack: wgpu::ComputePipeline,
    expand: wgpu::ComputePipeline,
}

struct Compiled {
    owner: Weak<TessellationPipeline>,
    hull: Stage,
    domain: Stage,
}

#[derive(PartialEq, Eq)]
struct ScratchLayout {
    patches: u32,
    bytes_per_patch: [u32; 10],
    primitive_id_corners: u32,
}

struct Scratch {
    ia: wgpu::Buffer,
    vertices: wgpu::Buffer,
    control: wgpu::Buffer,
    patch: wgpu::Buffer,
    points: wgpu::Buffer,
    counts: wgpu::Buffer,
    indices: wgpu::Buffer,
    work: wgpu::Buffer,
    domain_results: wgpu::Buffer,
    raster: wgpu::Buffer,
    capture_input: BufferMemory,
    capture_output: BufferMemory,
    raster_stream: BufferMemory,
    domain_config: wgpu::Buffer,
    domain_args: wgpu::Buffer,
    raster_args: wgpu::Buffer,
    primitive_id_corners: u32,
}

impl Scratch {
    fn allocate(
        renderer: &mut Renderer,
        max_patches: u32,
        bytes: [u32; 10],
        primitive_id_corners: u32,
    ) -> Result<Self> {
        let [
            ia,
            vertices,
            control,
            patch,
            points,
            counts,
            indices,
            work,
            domain_results,
            raster,
        ] = bytes.map(|stride| renderer.geometry_buffer(max_patches, stride));
        let (ia, vertices, raster) = (ia?, vertices?, raster?);
        let memory = |renderer: &mut Renderer, buffer: &wgpu::Buffer| {
            renderer.adopt_buffer_memory(buffer.clone(), buffer.size() as u32)
        };
        let capture_input = memory(renderer, &ia)?;
        let capture_output = memory(renderer, &vertices)?;
        let raster_stream = memory(renderer, &raster)?;
        let device = &renderer.device;
        let args = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D tessellation work arguments"),
                size,
                usage: Usage::STORAGE | usage,
                mapped_at_creation: false,
            })
        };
        Ok(Self {
            ia,
            vertices,
            control: control?,
            patch: patch?,
            points: points?,
            counts: counts?,
            indices: indices?,
            work: work?,
            domain_results: domain_results?,
            raster,
            capture_input,
            capture_output,
            raster_stream,
            domain_config: args(32, Usage::UNIFORM),
            domain_args: args(12, Usage::INDIRECT),
            raster_args: args(
                20 + u64::from(max_patches)
                    * u64::from(
                        MAX_INDICES
                            .checked_div(primitive_id_corners)
                            .unwrap_or_default(),
                    )
                    * 4,
                Usage::INDIRECT,
            ),
            primitive_id_corners,
        })
    }
}

impl Renderer {
    pub(super) fn run_tessellation(
        &mut self,
        draw: &Draw<'_>,
        pass: TessellationDraw<'_>,
        scopes: &[BufferMemory],
        draw_count: Option<&wgpu::Buffer>,
        rasterize: bool,
    ) -> Result<()> {
        let plan = pass.pipeline;
        let corners = plan.hull.layout().input_control_points;
        let vertices = draw.range.end - draw.range.start;
        let indexed = draw.indices.is_some();
        let primitives = if indexed {
            vertices.div_ceil(corners)
        } else {
            (vertices / corners).max(u32::from(
                vertices != 0 && !draw.pipeline_statistics.is_empty(),
            ))
        };
        if primitives == 0 {
            return Ok(());
        }
        let instances = draw.instances.end - draw.instances.start;
        if instances == 0 {
            return Ok(());
        }
        let guarded;
        let draw_count = if let Some(predicate) = draw.predicate {
            use super::predication::Arguments;
            let vertices = [draw.range.end - draw.range.start];
            let arguments =
                draw_count.map_or(Arguments::Direct(&vertices), |buffer| Arguments::Indirect {
                    buffer,
                    offset: 0,
                    count: 1,
                });
            guarded = self.guard_arguments(predicate, arguments)?;
            Some(&guarded)
        } else {
            draw_count
        };
        let constants = [
            (
                pass.hull_constants,
                plan.hull.constant_buffers(),
                HULL_CONSTANT_BINDING_BASE,
                3,
            ),
            (
                pass.domain_constants,
                plan.domain.constant_buffers(),
                DOMAIN_CONSTANT_BINDING_BASE,
                4,
            ),
        ];
        let reflections = [
            plan.hull.sampled_resources(),
            plan.domain.sampled_resources(),
        ];
        let bindings = [pass.hull_resources, pass.domain_resources];
        let storage_declarations = [plan.hull.storage_buffers(), plan.domain.storage_buffers()];
        let storage_views = [pass.hull_buffers, pass.domain_buffers];
        let writes = [
            stage_writes::Plan::new(
                &self.limits,
                draw,
                &plan.hull.uav_shaders().collect::<Vec<_>>(),
            )?,
            stage_writes::Plan::new(&self.limits, draw, plan.domain.uav_shader().as_slice())?,
        ];
        let mut uniforms = Vec::with_capacity(2);
        let mut buffer_budgets = [stage_buffers::Budget::default(); 2];
        for (i, (bound, declarations, first, storage)) in constants.into_iter().enumerate() {
            buffer_budgets[i] = stage_buffers::budget(
                &self.limits,
                declarations,
                first,
                (storage, writes[i].as_ref().map(|p| p.layout)),
                storage_declarations[i],
                reflections[i],
                storage_views[i],
            )?;
            uniforms.push(self.tessellation_constants(bound, declarations, first)?);
        }
        let atlas = std::array::from_fn(|i| {
            textures::atlas::stage_mode(
                reflections[i].textures,
                reflections[i].pairs,
                bindings[i],
                &compute::capture_buffers::sampled_limits(&self.limits, buffer_budgets[i].paged),
                self.features,
            )
            .with_tiled_buffers(
                buffer_budgets[i].paged
                    && compute::capture_buffers::has_tiled_reads(
                        storage_declarations[i].iter().copied(),
                        storage_views[i],
                    ),
            )
        });
        let [_, control_regs, patch_regs] = plan.hull.register_counts();
        let domain_regs = plan.domain.output_register_count();
        let bytes = [
            corners * (plan.input_register_count() + 1) * 16,
            corners * plan.capture_register_count() * 16,
            plan.hull.layout().output_control_points * control_regs * 16,
            patch_regs * 16,
            MAX_POINTS * 16,
            16,
            MAX_INDICES * 4,
            MAX_POINTS * 16,
            MAX_POINTS * domain_regs * 16,
            MAX_INDICES * domain_regs * 16,
        ];
        let limit = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size);
        let per_patch = u64::from(bytes.iter().sum::<u32>());
        let max_patches = (SCRATCH_BUDGET.max(per_patch) / per_patch)
            .min(limit / u64::from(*bytes.iter().max().unwrap()))
            .min(
                u64::from(self.limits.max_compute_workgroups_per_dimension) * u64::from(THREADS)
                    / u64::from(MAX_POINTS),
            )
            .min(u64::from(primitives)) as u32;
        let max_patches = if indexed {
            max_patches.min(INDEXED_ASSEMBLY_PAGE / corners)
        } else {
            max_patches
        };
        if max_patches == 0 {
            return Err(RenderError::Unsupported);
        }
        let factors = factor_addresses(plan);
        let primitive_id_corners = if rasterize
            && draw.pipeline.reads_primitive_id
            && draw
                .geometry
                .is_none_or(|geometry| geometry.pipeline.stage.shader().is_none())
        {
            match plan.hull.layout().output {
                TessellationOutput::Points => 1,
                TessellationOutput::Lines => 2,
                TessellationOutput::TrianglesClockwise
                | TessellationOutput::TrianglesCounterClockwise => 3,
            }
        } else {
            0
        };
        let layout = ScratchLayout {
            patches: max_patches,
            bytes_per_patch: bytes,
            primitive_id_corners,
        };
        let scratch = match &self.tessellation.scratch {
            Some((cached, scratch)) if *cached == layout => scratch.clone(),
            _ => {
                let scratch = Rc::new(Scratch::allocate(
                    self,
                    max_patches,
                    bytes,
                    primitive_id_corners,
                )?);
                self.tessellation.scratch = Some((layout, scratch.clone()));
                scratch
            }
        };
        // Retain just the currently live program variants, as geometry does.
        self.tessellation
            .programs
            .retain(|_, program| program.owner.strong_count() != 0);
        let owner = plan;
        let biases = [
            textures::SamplerSettings::stage_atlas(
                reflections[0],
                pass.hull_resources,
                atlas[0].enabled(),
            ),
            textures::SamplerSettings::stage_atlas(
                reflections[1],
                pass.domain_resources,
                atlas[1].enabled(),
            ),
        ];
        let key = (Rc::as_ptr(owner), biases.clone(), atlas, buffer_budgets);
        if !self.tessellation.programs.contains_key(&key) && self.tessellation.programs.len() >= 64
        {
            self.tessellation.programs.clear();
        }
        let program =
            self.tessellation.programs.entry(key).or_insert_with(|| {
                Compiled::new(&self.device, owner, &biases, buffer_budgets, atlas)
            });
        let (hull, domain) = (program.hull.clone(), program.domain.clone());
        if hull.sampled.is_some()
            || domain.sampled.is_some()
            || hull.storage.is_some()
            || domain.storage.is_some()
            || writes.iter().any(Option::is_some)
        {
            self.flush()?;
        }
        let [hs, ds] = writes;
        let hs = hs.map(|p| p.bind(self, draw, &hull.pipeline)).transpose()?;
        let ds = ds
            .map(|p| p.bind(self, draw, &domain.pipeline))
            .transpose()?;
        let hull_sampled = hull
            .sampled
            .as_ref()
            .map(|layout| {
                self.stage_shader_resources(
                    reflections[0],
                    layout,
                    pass.hull_resources,
                    textures::raster_samples(draw),
                    atlas[0],
                )
            })
            .transpose()?;
        let domain_sampled = domain
            .sampled
            .as_ref()
            .map(|layout| {
                self.stage_shader_resources(
                    reflections[1],
                    layout,
                    pass.domain_resources,
                    textures::raster_samples(draw),
                    atlas[1],
                )
            })
            .transpose()?;
        let hull_buffers = hull
            .storage
            .as_ref()
            .map(|layout| {
                self.stage_buffer_srvs(
                    layout,
                    storage_declarations[0],
                    pass.hull_buffers,
                    buffer_budgets[0]
                        .packed
                        .then_some((ResourceStage::Hull, buffer_budgets[0].paged)),
                )
            })
            .transpose()?;
        let domain_buffers = domain
            .storage
            .as_ref()
            .map(|layout| {
                self.stage_buffer_srvs(
                    layout,
                    storage_declarations[1],
                    pass.domain_buffers,
                    buffer_budgets[1]
                        .packed
                        .then_some((ResourceStage::Domain, buffer_budgets[1].paged)),
                )
            })
            .transpose()?;
        let assembly = indexed
            .then(|| {
                PrimitiveAssembly::new(
                    self,
                    draw,
                    draw_count,
                    max_patches * corners,
                    InputTopology::Patch(corners as u8),
                    corners,
                    true,
                )
            })
            .transpose()?;
        let result = (|| {
            for instance in 0..instances {
                for first in (0..primitives).step_by(max_patches as usize) {
                    self.run_tessellation_page(
                        draw,
                        pass,
                        scopes,
                        &scratch,
                        Page {
                            count: (primitives - first).min(max_patches),
                            first_primitive: first,
                            first_instance: instance,
                            primitives_per_instance: primitives,
                        },
                        &hull,
                        &domain,
                        [&uniforms[0], &uniforms[1]],
                        [hull_sampled.as_deref(), domain_sampled.as_deref()],
                        [hull_buffers.as_ref(), domain_buffers.as_ref()],
                        [hs.as_ref(), ds.as_ref()],
                        factors,
                        (draw_count, assembly.as_ref(), rasterize),
                    )?;
                }
            }
            Ok(())
        })();
        self.release_compute_bindings(&plan.capture);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn run_tessellation_page(
        &mut self,
        draw: &Draw<'_>,
        pass: TessellationDraw<'_>,
        scopes: &[BufferMemory],
        scratch: &Scratch,
        page: Page,
        hull: &Stage,
        domain: &Stage,
        [hs_constants, ds_constants]: [&[Constant]; 2],
        [hull_sampled, domain_sampled]: [Option<&textures::Bindings>; 2],
        [hull_buffers, domain_buffers]: [Option<&wgpu::BindGroup>; 2],
        [hs_writes, ds_writes]: [Option<&stage_writes::Bindings>; 2],
        [edges, inside]: [[u32; 4]; 2],
        (draw_count, assembly, rasterize): (
            Option<&wgpu::Buffer>,
            Option<&PrimitiveAssembly>,
            bool,
        ),
    ) -> Result<()> {
        let plan = pass.pipeline;
        let layout = plan.hull.layout();
        let corners = layout.input_control_points;
        let [_, control, patch] = plan.hull.register_counts();
        let registers = plan.domain.output_register_count();
        let count = page.count;
        // Finish raster reads of the shared scratch before queuing any writes.
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let vertices_left = draw.range.end - draw.range.start - page.first_primitive * corners;
        let (assembled, index_arguments, capture_page) = if let Some(assembly) = assembly {
            let input = Page {
                first_primitive: page.first_primitive * corners,
                count: (count * corners).min(vertices_left),
                ..page
            };
            let arguments = assembly.encode(self, &mut encoder, draw, &input);
            let capture = Page {
                first_primitive: 0,
                primitives_per_instance: count,
                ..page
            };
            (
                Some(assembly.draw(draw, count * corners)),
                Some(arguments),
                capture,
            )
        } else {
            (None, None, page)
        };
        self.assemble_capture(
            &mut encoder,
            assembled.as_ref().unwrap_or(draw),
            AssemblyInput {
                streams: &plan.inputs,
                corners,
                registers: plan.input_register_count(),
            },
            &capture_page,
            &scratch.ia,
        )?;
        let groups = grid(
            count * corners,
            self.limits.max_compute_workgroups_per_dimension,
        )?;
        self.prepare_vertex_capture(
            draw,
            &plan.capture,
            pass.vertex_constants,
            [
                (&scratch.capture_input, scratch.capture_input.size()),
                (&scratch.capture_output, scratch.capture_output.size()),
            ],
            [groups[0], groups[1], 1],
            None,
        )?
        .encode(&mut encoder);

        let indexed = index_arguments.is_some();
        let accepted = if vertices_left / corners <= count {
            vertices_left
        } else {
            count * corners
        };
        let hull_words = [
            [
                if indexed {
                    count
                } else {
                    count.min(accepted / corners)
                },
                0,
                plan.capture_register_count(),
                capture_page.first_primitive,
            ],
            [accepted, 0, 0, 0],
        ];
        let hull_config = if let Some(draw_count) = index_arguments.as_ref().or(draw_count) {
            self.limit_hull_bounds(
                &mut encoder,
                hull_words,
                draw_count,
                [
                    corners,
                    u32::from(indexed),
                    u32::from(!draw.pipeline_statistics.is_empty()),
                    0,
                ],
            )
        } else {
            self.tessellation_uniform(&hull_words)
        };
        if let Some(writes) = hs_writes {
            writes.copy(&mut encoder, true);
        }
        let binding = hull.resources(
            &self.device,
            [
                &scratch.vertices,
                &scratch.control,
                &scratch.patch,
                &hull_config,
            ],
            hs_constants,
        );
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&hull.pipeline);
            pass.set_bind_group(0, &binding, &[]);
            if let Some(buffers) = hull_buffers {
                pass.set_bind_group(stage_buffers::GROUP, buffers, &[]);
            }
            if let Some(sampled) = hull_sampled {
                pass.set_bind_group(textures::GROUP, &sampled.group, &[]);
            }
            if let Some(writes) = hs_writes {
                writes.set(&mut pass);
            }
            pass.dispatch_workgroups(count.div_ceil(THREADS), 1, 1);
        }
        if let Some(writes) = hs_writes {
            writes.copy(&mut encoder, false);
        }
        let params = self.tessellation_uniform(&[
            [count, patch, control, registers],
            edges,
            inside,
            [0, corners, 0, scratch.primitive_id_corners],
        ]);
        self.subdivide_patches(
            &mut encoder,
            layout.domain,
            scratch,
            &params,
            count,
            &hull_config,
        );
        if let Some(writes) = ds_writes {
            writes.copy(&mut encoder, true);
        }
        let binding = domain.resources(
            &self.device,
            [
                &scratch.control,
                &scratch.patch,
                &scratch.work,
                &scratch.domain_results,
                &scratch.domain_config,
            ],
            ds_constants,
        );
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&domain.pipeline);
            pass.set_bind_group(0, &binding, &[]);
            if let Some(buffers) = domain_buffers {
                pass.set_bind_group(stage_buffers::GROUP, buffers, &[]);
            }
            if let Some(sampled) = domain_sampled {
                pass.set_bind_group(textures::GROUP, &sampled.group, &[]);
            }
            if let Some(writes) = ds_writes {
                writes.set(&mut pass);
            }
            pass.dispatch_workgroups_indirect(&scratch.domain_args, 0);
        }
        if let Some(writes) = ds_writes {
            writes.copy(&mut encoder, false);
        }
        let pipeline = &self.tessellation.finish.as_ref().unwrap().expand;
        dispatch_slots(
            &self.device,
            &mut encoder,
            pipeline,
            [
                (0, &scratch.counts),
                (1, &params),
                (3, &scratch.raster_args),
                (7, &scratch.indices),
                (8, &scratch.domain_results),
                (9, &scratch.raster),
                (10, &hull_config),
            ],
            [count, 1],
        );
        self.record_tessellation_statistics(
            &mut encoder,
            draw.pipeline_statistics,
            &hull_config,
            &scratch.domain_config,
            &params,
        )?;
        self.queue.submit([encoder.finish()]);
        for scope in draw.pipeline_statistics {
            self.mark_buffer_memory_written(scope);
        }
        let streams = [Some(VertexStream {
            slot: 0,
            data: BufferData::Device(scratch.raster_stream.clone()),
            byte_offset: 0,
            stride: registers * 16,
            per_instance: false,
        })];
        let packet = Draw {
            predicate: None,
            tessellation: None,
            streams: &streams,
            indices: None,
            base_vertex: 0,
            range: 0..count * MAX_INDICES,
            instances: 0..1,
            raster: draw.raster.clone(),
            ..*draw
        };
        if let Some(geometry) = packet.geometry {
            self.run_geometry_captured(
                &packet,
                geometry,
                scopes,
                rasterize,
                &scratch.raster_args,
                CapturedGeometry {
                    vertices: &scratch.raster,
                    counts: &scratch.counts,
                    patch_count: count,
                    primitive_ids: scratch.primitive_id_corners != 0,
                },
            )
        } else if rasterize {
            self.render_layered_raster(
                &packet,
                scopes,
                Some(&IndirectRaster::captured(
                    &scratch.raster_args,
                    &scratch.raster,
                    CapturedPrimitiveIds::Tessellation,
                )),
            )
        } else {
            Ok(())
        }
    }

    fn subdivide_patches(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        domain: TessellationDomain,
        scratch: &Scratch,
        params: &wgpu::Buffer,
        count: u32,
        hull_config: &wgpu::Buffer,
    ) {
        let device = &self.device;
        let mesh = self.tessellation.meshes.entry(domain).or_insert_with(|| {
            let name = match domain {
                TessellationDomain::Isoline => "mesh_isoline",
                TessellationDomain::Triangle => "mesh_triangle",
                TessellationDomain::Quad => "mesh_quad",
            };
            let source = format!("{}\n{}\n{}\n{}\nfn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {name}(mesh, base); }}",
                include_str!("tessellation/mesh.wgsl"), include_str!("tessellation/mesh_storage.wgsl"), include_str!("../graphics/tessellation_unit_triangle.wgsl"), include_str!("tessellation/surfaces.wgsl"));
            kernel(device, "Direct3D fixed tessellation", &source, "subdivide", None)
        });
        let group = bind(
            device,
            &mesh.get_bind_group_layout(0),
            [
                &scratch.patch,
                &scratch.points,
                &scratch.indices,
                &scratch.counts,
                params,
                hull_config,
            ],
        );
        encode(encoder, mesh, &group, [count.div_ceil(THREADS), 1]);
        let finish = self.tessellation.finish.get_or_insert_with(|| {
            let source = include_str!("tessellation/finish.wgsl");
            let pipeline = |entry| {
                kernel(
                    device,
                    "Direct3D tessellation mesh packing",
                    source,
                    entry,
                    None,
                )
            };
            Finish {
                offsets: pipeline("offsets"),
                pack: pipeline("pack_points"),
                expand: pipeline("expand_indices"),
            }
        });
        dispatch_slots(
            device,
            encoder,
            &finish.offsets,
            [
                (0, &scratch.counts),
                (1, params),
                (2, &scratch.domain_args),
                (3, &scratch.raster_args),
                (4, &scratch.domain_config),
                (10, hull_config),
            ],
            [1, 1],
        );
        dispatch_slots(
            device,
            encoder,
            &finish.pack,
            [
                (0, &scratch.counts),
                (5, &scratch.points),
                (6, &scratch.work),
            ],
            [count, 1],
        );
    }

    fn tessellation_uniform<T: bytemuck::Pod>(&self, contents: &T) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D tessellation pass constants"),
                contents: bytemuck::bytes_of(contents),
                usage: Usage::UNIFORM,
            })
    }

    fn tessellation_constants(
        &mut self,
        buffers: &[Option<BufferMemory>],
        declarations: &[ComputeConstantBuffer],
        first: u32,
    ) -> Result<Vec<Constant>> {
        declarations
            .iter()
            .map(|constant| {
                let size = u64::from(constant.registers) * 16;
                let memory = buffers.get(constant.slot as usize).and_then(Option::as_ref);
                let (buffer, offset) = self.compute_uniform_binding(memory, size)?;
                Ok(Constant {
                    binding: first + constant.slot,
                    size,
                    buffer,
                    offset,
                })
            })
            .collect()
    }
}

struct Constant {
    binding: u32,
    size: u64,
    buffer: wgpu::Buffer,
    offset: u64,
}

impl Compiled {
    fn new(
        device: &wgpu::Device,
        plan: &Rc<TessellationPipeline>,
        biases: &[textures::SamplerSettings; 2],
        buffer_budgets: [stage_buffers::Budget; 2],
        atlas: [textures::atlas::Mode; 2],
    ) -> Self {
        Self {
            owner: Rc::downgrade(plan),
            hull: Stage::new(
                device,
                &biases[0].specialize(plan.hull.source().into(), ResourceStage::Hull),
                "hull_main",
                &[true, false, false],
                (plan.hull.constant_buffers(), buffer_budgets[0]),
                (
                    plan.hull.sampled_resources(),
                    plan.hull.storage_buffers(),
                    atlas[0],
                    &plan.hull.uav_shaders().collect::<Vec<_>>(),
                ),
                16,
            ),
            domain: Stage::new(
                device,
                &biases[1].specialize(plan.domain.source().into(), ResourceStage::Domain),
                "domain_main",
                &[true, true, true, false],
                (plan.domain.constant_buffers(), buffer_budgets[1]),
                (
                    plan.domain.sampled_resources(),
                    plan.domain.storage_buffers(),
                    atlas[1],
                    plan.domain.uav_shader().as_slice(),
                ),
                if plan.domain.uses_primitive_id() {
                    32
                } else {
                    16
                },
            ),
        }
    }
}

#[derive(Clone)]
struct Stage {
    sampled: Option<wgpu::BindGroupLayout>,
    storage: Option<wgpu::BindGroupLayout>,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl Stage {
    fn new(
        device: &wgpu::Device,
        source: &str,
        entry: &str,
        storage: &[bool],
        (constants, budget): (&[ComputeConstantBuffer], stage_buffers::Budget),
        (resources, buffers, atlas, producers): (
            SampledResources<'_>,
            &[StorageUse],
            textures::atlas::Mode,
            &[&crate::shaders::dxbc::Shader],
        ),
        config_bytes: u64,
    ) -> Self {
        let mut entries: Vec<_> = storage
            .iter()
            .enumerate()
            .map(|(slot, &read_only)| {
                compute::buffer_layout(slot as u32, Storage { read_only }, 16)
            })
            .collect();
        let config = entries.len() as u32;
        entries.push(compute::buffer_layout(config, Uniform, config_bytes));
        entries.extend(constants.iter().map(|cb| {
            stage_buffers::constant_layout(config + 1 + cb.slot, cb.registers, budget.spilled)
        }));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(entry),
            entries: &entries,
        });
        let sampled = textures::stage_layout_atlas(device, resources, atlas);
        let storage = stage_buffers::layout(device, buffers, budget);
        let writes = budget.writes.map(|w| w.layout(device));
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
        let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(entry),
            bind_group_layouts: &groups[..group_count],
            immediate_size: 0,
        });
        let source = if budget.packed {
            crate::shaders::dxbc::pack_stage_buffer_srvs(source, budget.paged).into()
        } else {
            std::borrow::Cow::Borrowed(source)
        };
        let source = if budget.spilled == 0 {
            source
        } else {
            uniforms::storage_source(&source, budget.spilled).into()
        };
        let mut source = atlas.source(source, textures::GROUP);
        if let Some(writes) = budget.writes {
            crate::shaders::dxbc::emit_expanded_uavs(source.to_mut(), producers, &writes.banks);
        }
        let pipeline = kernel(device, entry, &source, entry, Some(&pipeline));
        Self {
            sampled,
            storage,
            layout,
            pipeline,
        }
    }

    fn resources<const N: usize>(
        &self,
        device: &wgpu::Device,
        buffers: [&wgpu::Buffer; N],
        constants: &[Constant],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = buffers
            .into_iter()
            .enumerate()
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: buffer.as_entire_binding(),
            })
            .chain(constants.iter().map(|constant| wgpu::BindGroupEntry {
                binding: constant.binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &constant.buffer,
                    offset: constant.offset,
                    size: std::num::NonZeroU64::new(constant.size),
                }),
            }))
            .collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D tessellation shader bindings"),
            layout: &self.layout,
            entries: &entries,
        })
    }
}

fn dispatch_slots<const N: usize>(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::ComputePipeline,
    buffers: [(u32, &wgpu::Buffer); N],
    groups: [u32; 2],
) {
    let entries = buffers.map(|(binding, buffer)| wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Direct3D tessellation packing bindings"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    encode(encoder, pipeline, &group, groups);
}

fn factor_addresses(plan: &TessellationPipeline) -> [[u32; 4]; 2] {
    let mut edges = [0; 4];
    let mut inside = [0; 4];
    for factor in plan.hull.patch_constants() {
        let slot = factor.semantic_index as usize;
        let word = factor.location * 4 + factor.mask.trailing_zeros();
        match factor.system_value {
            SystemValue::TessFactor => edges[slot] = word,
            SystemValue::InsideTessFactor => inside[slot] = word,
            _ => (),
        }
    }
    let layout = plan.hull.layout();
    inside[2] = layout.partitioning.shader_word();
    inside[3] = layout.output.shader_word();
    [edges, inside]
}
