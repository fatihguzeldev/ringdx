use super::{
    COLOR, ColorLayout, Kind, OUTPUT, PackedSurface, RASTER, depth_kind, depth_words, encode,
    kernel, uniform,
};
use super::{
    attachment_arena::{AttachmentArena, AttachmentSource},
    native_depth, region,
};
use crate::{
    graphics::{
        Cull, Image, Rect, RenderError, StencilState,
        modern::{
            BufferData, BufferMemory, COLOR_TARGET_SLOTS, Dispatch, DispatchGroups, Draw, Pipeline,
            SoftwareStages, SoftwareVertex, StorageView, TessellationDraw,
        },
        programmable::{Assembly, Blend, FillMode},
    },
    shaders::{
        ShaderStage,
        dxbc::{
            ComputeShader, PixelBufferArena, RESIDENT_TESSELLATION_CONSTANTS_BINDING,
            ResourceStage, SOFTWARE_CONSTANT_ARENA_BINDING, SOFTWARE_VERTEX_CONSTANTS_BINDING,
            SampledResources, Shader, SystemValue,
        },
    },
    webgpu::{
        Renderer, Result,
        compute::{capture_buffers, typed},
        geometry::{Page, PrimitiveAssembly, stream_output::ordered as ordered_stream},
        modern::{
            CapturedPrimitiveIds, InlineArena, InlineArenaMode,
            textures::{SamplerSettings, SoftwareSampledBindings, raster_samples},
            uniforms,
        },
    },
};
use std::{
    collections::HashMap,
    fmt::Write,
    rc::{Rc, Weak},
};

mod distances;
mod inline;
pub(in crate::webgpu) use inline::{
    capture_fetch_source, capture_index_source, prepare_input_arena, resident_stage_buffer_inputs,
};
mod pull_interpolation;

const PAGE_PRIMITIVES: u32 = 128;
// Limit sequential pixel work per dispatch when a UAV fence requires device-wide ordering.
const SERIAL_TILE_PIXELS: u32 = 4096;
const RESIDENT_MESH_POOL_BYTES: u64 = 32 << 20;
const RESIDENT_SHARED_BIN_EDGE: u32 = 64;
const RESIDENT_SHARED_PRIMITIVES: u32 = crate::webgpu::tessellation::MAX_INDICES / 3;
const PRIMITIVE_BYTES: u32 = 320;
const RASTER_VERTEX_BYTES: u32 = 32;
const PRIMITIVE_PAGE_HEADER_BYTES: u32 = 16;
const STATISTIC_BYTES: u32 =
    (crate::graphics::PipelineStatistics::SIZE as u32).next_multiple_of(16);

const ORDERED_ATTACHMENT_BINDING: u32 = 12;
const INLINE_PACKET_BYTES: u32 = 20;
const INLINE_CONTROL_PAGE_BYTES: u64 = (PRIMITIVE_PAGE_HEADER_BYTES
    + STATISTIC_BYTES
    + INLINE_PACKET_BYTES.next_multiple_of(16)) as u64;

#[derive(Clone)]
pub(in crate::webgpu) enum InlinePacketKind {
    Arguments,
    ControlPage,
    Counted {
        addressed: bool,
        count: wgpu::Buffer,
        count_offset: u32,
        records: u32,
        stride: u32,
    },
}

#[derive(Clone, Copy)]
pub(in crate::webgpu) struct InlineArguments<'a> {
    pub buffer: &'a wgpu::Buffer,
    pub offset: u64,
    pub kind: &'a InlinePacketKind,
}

fn resident_tile_width(limits: &wgpu::Limits) -> u32 {
    if limits.max_compute_invocations_per_workgroup >= 256
        && limits.max_compute_workgroup_size_x >= 16
        && limits.max_compute_workgroup_size_y >= 16
    {
        16
    } else {
        8
    }
}

fn raster_workgroups(
    width: u32,
    rows: u32,
    serial: bool,
    pool_groups: u32,
    resident_tile: u32,
) -> [u32; 3] {
    if serial {
        [1, 1, 1]
    } else if pool_groups != 0 {
        [
            width
                .div_ceil(resident_tile)
                .saturating_mul(rows.div_ceil(resident_tile))
                .min(pool_groups),
            1,
            1,
        ]
    } else {
        [width.div_ceil(8), rows.div_ceil(8), 1]
    }
}

fn ordered_raster_lanes(draw: &Draw<'_>, ordered_atomics: bool) -> u32 {
    if draw.pipeline.requires_serial_pixel_fences()
        || fenced_preraster_shaders(draw).next().is_some()
        || ordered_atomics
        || !draw.pipeline.pixel_storage_textures.is_empty()
    {
        1
    } else {
        64
    }
}

fn primitive_page_header(draw: &Draw<'_>) -> u32 {
    PRIMITIVE_PAGE_HEADER_BYTES + u32::from(!draw.pipeline_statistics.is_empty()) * STATISTIC_BYTES
}

use crate::{
    shaders::dxbc::{PIXEL_UAV_ARENA_BASE, PackedUavs},
    webgpu::compute::uav_arena::WritablePlan,
};

#[derive(PartialEq, Eq, Hash)]
struct ProgramKey {
    pipeline: *const Pipeline,
    storage_layout: Option<typed::Layout>,
    buffer_arena: [PixelBufferArena; 5],
    packed_uavs: Option<PackedUavs>,
    separate_constants: u32,
    packed_constants: u32,
    sampler_biases: [SamplerSettings; 5],
    sampled_atlas: crate::webgpu::modern::textures::atlas::Mode,
    pipeline_statistics: bool,
    color_attachment: bool,
    depth_attachment: bool,
    forced_samples: u32,
    custom_positions: bool,
    sixteen_samples: bool,
    conservative: bool,
    logic: bool,
    dual_source: bool,
    ordered_vertices: bool,
    ordered_attachments: bool,
    ordered_stream: Option<ordered_stream::Layout>,
    inline_vertex: Option<inline::Mode>,
    counted: bool,
    addressed: bool,
    shared_depth: bool,
    shared_tessellation: bool,
}

#[derive(Default)]
pub(super) struct State {
    programs: HashMap<ProgramKey, (Weak<Pipeline>, Rc<Program>)>,
    empty_count: Option<wgpu::Buffer>,
    inline_control_page: Option<wgpu::Buffer>,
    inline_input: Option<(Vec<[u32; 4]>, wgpu::Buffer)>,
    inline_arena: Option<Rc<InlineArena>>,
    combined_color: Option<wgpu::Buffer>,
    constant_arena: Option<wgpu::Buffer>,
    vertex_constant_arena: Option<wgpu::Buffer>,
    geometry_constant_arena: Option<wgpu::Buffer>,
    resident_constant_arena: Option<wgpu::Buffer>,
    predicate_reduction: Option<wgpu::ComputePipeline>,
    count_reduction: Option<wgpu::ComputePipeline>,
    statistics_reduction: Option<wgpu::ComputePipeline>,
    mesh_statistics: Option<wgpu::ComputePipeline>,
    mesh_expansion: Option<wgpu::ComputePipeline>,
}

struct Capture {
    shader: Rc<ComputeShader>,
    registers: u32,
}

struct CaptureBuffers {
    input: wgpu::Buffer,
    output: wgpu::Buffer,
    input_memory: BufferMemory,
    output_memory: BufferMemory,
}

struct Program {
    capture: Option<Capture>,
    output_registers: u32,
    position: u32,
    color_slots: usize,
    primitive_bytes: u32,
    setup: Option<wgpu::ComputePipeline>,
    shared_tessellation: Option<[wgpu::ComputePipeline; 3]>,
    draw: wgpu::ComputePipeline,
    fragment_resources: Option<wgpu::BindGroupLayout>,
    sampled_bindings: SoftwareSampledBindings,
}

#[derive(Default)]
struct SharedTessellationWork {
    bytes: u64,
    patches: u32,
    projected_patches: u32,
}

#[derive(Clone, Copy)]
struct ConstantStorage {
    separate: u32,
    packed: Option<uniforms::Spill>,
    shared_depth: bool,
}

impl ConstantStorage {
    fn select(limits: &wgpu::Limits, draw: &Draw<'_>, storage: u32, uniforms: u32) -> Result<Self> {
        let spill = uniforms::spill_bindings(
            limits,
            draw.pipeline
                .constant_buffers()
                .iter()
                .filter(|constant| constant.stage == ShaderStage::Pixel)
                .map(|constant| (constant.binding(), u64::from(constant.registers) * 16)),
            uniforms,
        )?;
        let max_storage = limits.max_storage_buffers_per_shader_stage;
        if storage + spill.bindings.count_ones() <= max_storage {
            Ok(Self {
                separate: spill.bindings,
                packed: None,
                shared_depth: false,
            })
        } else if storage < max_storage
            && spill.bytes
                <= limits
                    .max_storage_buffer_binding_size
                    .min(limits.max_buffer_size)
        {
            Ok(Self {
                separate: 0,
                packed: Some(spill),
                shared_depth: false,
            })
        } else {
            Err(RenderError::Unsupported)
        }
    }
}

fn inline_vertex_samples<'a>(
    draw: &'a Draw<'_>,
    mode: Option<inline::Mode>,
) -> Option<SampledResources<'a>> {
    let stages = draw.pipeline.software.as_ref()?;
    if mode.is_some()
        && let SoftwareVertex::Guest(vertex) = &stages.vertex
    {
        Some(vertex.sampled_resources())
    } else {
        None
    }
}

fn vertex_uav_shader<'a>(draw: &Draw<'a>) -> Option<&'a Shader> {
    draw.tessellation
        .and_then(|pass| pass.pipeline.resident.as_ref())
        .or_else(|| {
            draw.geometry
                .and_then(|pass| pass.pipeline.resident.as_ref())
        })
        .map(|pass| pass.vertex.as_ref())
        .or_else(|| match &draw.pipeline.software.as_ref()?.vertex {
            SoftwareVertex::Guest(shader) => Some(shader.as_ref()),
            SoftwareVertex::Captured { .. } => None,
        })
        .filter(|shader| shader.has_unordered_access())
}

fn geometry_uav_shader<'a>(draw: &Draw<'a>) -> Option<&'a Shader> {
    draw.geometry
        .and_then(|geometry| geometry.pipeline.stage.shader()?.uav_shader())
}

fn tessellation_uav_shaders<'a>(draw: &Draw<'a>) -> impl Iterator<Item = &'a Shader> + use<'a> {
    draw.tessellation.into_iter().flat_map(|pass| {
        pass.pipeline
            .hull
            .uav_shaders()
            .chain(pass.pipeline.domain.uav_shader())
    })
}

fn fenced_preraster_shaders<'a>(draw: &Draw<'a>) -> impl Iterator<Item = &'a Shader> + use<'a> {
    vertex_uav_shader(draw)
        .into_iter()
        .chain(geometry_uav_shader(draw))
        .chain(tessellation_uav_shaders(draw))
        .filter(|shader| shader.has_global_uav_fence())
}

pub(in crate::webgpu) fn fenced_preraster_texture_slots(draw: &Draw<'_>) -> u64 {
    fenced_preraster_shaders(draw)
        .flat_map(Shader::texture_uavs)
        .fold(0, |slots, binding| slots | 1 << binding.slot)
}

fn writes_before_raster(draw: &Draw<'_>) -> bool {
    vertex_uav_shader(draw).is_some()
        || geometry_uav_shader(draw).is_some()
        || draw.tessellation.is_some_and(|pass| {
            pass.pipeline.hull.has_unordered_access() || pass.pipeline.domain.has_unordered_access()
        })
}

pub(in crate::webgpu) fn requires_primitive_order(draw: &Draw<'_>) -> bool {
    draw.pipeline.software.as_ref().is_some_and(|s| s.mesh.is_some())
        || writes_before_raster(draw)
        // ROV visibility follows primitive submission order across attachment slices.
        || draw.pipeline.selects_target_layer()
            && draw.render_layers.layer_count() > 1
            && draw.pipeline.rasterizer_ordered_uavs() != 0
            && draw.raster_enabled
}

fn resident_raster_stages<'a>(
    draw: &'a Draw<'_>,
    mode: Option<inline::Mode>,
) -> Option<&'a crate::graphics::modern::ResidentRasterStages> {
    match mode {
        Some(inline::Mode::Geometry { .. }) => draw.geometry?.pipeline.resident.as_ref(),
        Some(inline::Mode::Tessellation { .. }) => draw.tessellation?.pipeline.resident.as_ref(),
        Some(_) => inline::passthrough_geometry(draw)?
            .pipeline
            .resident
            .as_ref(),
        None => None,
    }
}

fn sampled_resources<'a>(draw: &'a Draw<'_>, mode: Option<inline::Mode>) -> SampledResources<'a> {
    if let Some(resident) = resident_raster_stages(draw, mode) {
        return resident.raster_samples.resources();
    }
    if inline_vertex_samples(draw, mode).is_some() {
        return SampledResources {
            textures: draw.pipeline.textures(),
            samplers: draw.pipeline.samplers(),
            pairs: draw.pipeline.sample_pairs(),
            uses_texture_load: draw.pipeline.uses_texture_load(),
        };
    }
    draw.pipeline
        .software
        .as_ref()
        .and_then(|stages| stages.pixel.as_ref())
        .map_or(
            SampledResources {
                textures: &[],
                samplers: &[],
                pairs: &[],
                uses_texture_load: false,
            },
            |pixel| pixel.sampled_resources(),
        )
}

fn color_write_mask(draw: &Draw<'_>, slot: usize) -> u8 {
    draw.color_outputs[slot].write_mask & draw.pipeline.pixel_target_write_masks()[slot]
}

fn has_color_attachment(draw: &Draw<'_>) -> bool {
    draw.targets
        .iter()
        .enumerate()
        .any(|(slot, target)| target.is_some() && color_write_mask(draw, slot) != 0)
}

struct FragmentBindings {
    constant_storage: ConstantStorage,
    buffer_arena: [PixelBufferArena; 5],
    packed_uavs: Option<WritablePlan>,
    ordered_stream: Option<ordered_stream::Layout>,
}

fn fragment_binding_plan(
    limits: &wgpu::Limits,
    draw: &Draw<'_>,
    storage_textures: Option<&typed::Inputs<'_>>,
    inline: Option<inline::Mode>,
) -> Result<FragmentBindings> {
    let attempt = |stream| fragment_bindings(limits, draw, storage_textures, inline, stream);
    if !requires_primitive_order(draw) {
        return attempt(None);
    }
    let spare = limits
        .max_storage_textures_per_shader_stage
        .saturating_sub(storage_textures.map_or(0, typed::Inputs::storage_texture_count));
    ordered_stream::Layout::fit(limits, draw, spare, attempt)
}

fn fragment_bindings(
    limits: &wgpu::Limits,
    draw: &Draw<'_>,
    storage_textures: Option<&typed::Inputs<'_>>,
    inline: Option<inline::Mode>,
    stream: Option<ordered_stream::Layout>,
) -> Result<FragmentBindings> {
    let uavs = draw.pipeline.buffer_uav_data_mask.count_ones();
    let metadata_only = uavs < draw.pipeline.pixel_uavs.len() as u32;
    let srvs = draw.pipeline.buffer_srvs[1].len() as u32;
    let counters = u32::from(draw.pipeline.pixel_uav_counter_mask() != 0);
    let storage_texture_count = stream.map_or(0, ordered_stream::Layout::storage_textures)
        + storage_textures.map_or(0, typed::Inputs::storage_texture_count);
    if storage_texture_count > limits.max_storage_textures_per_shader_stage {
        return Err(RenderError::Unsupported);
    }
    let share_depth = draw.depth.is_some() && has_color_attachment(draw);
    let resident_constant_bytes = draw
        .tessellation
        .filter(|_| matches!(inline, Some(inline::Mode::Tessellation { .. })))
        .map_or(0, resident_constant_bytes);
    if resident_constant_bytes
        > limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
    {
        return Err(RenderError::Unsupported);
    }
    let storage = 1
        + u32::from(inline.is_none())
        + u32::from(has_color_attachment(draw))
        + u32::from(draw.depth.is_some())
        + inline.map_or(0, |mode| mode.storage(draw))
        + u32::from(resident_constant_bytes != 0)
        + u32::from(inline.is_some() && inline_vertex_constant_bytes(draw) != 0)
        + storage_textures.map_or(0, typed::Inputs::atomic_buffer_count)
        + stream.map_or(0, ordered_stream::Layout::storage_buffers);
    let sampled = sampled_resources(draw, inline);
    let uniforms = 1
        + inline.map_or(0, |mode| mode.uniforms(draw))
        + u32::from(draw.pipeline.selects_viewport())
        + storage_textures.map_or(0, typed::Inputs::uniform_count)
        + u32::from(sampled.uses_texture_metadata())
        + u32::from(stream.is_some());
    let (vertex_declarations, _) = inline::vertex_buffer_inputs(draw);
    let vertex = inline.is_some() && !vertex_declarations.is_empty();
    let force_pages = capture_buffers::requires_individual_paging(
        draw.pipeline.buffer_srvs[1].iter().copied(),
        draw.buffer_srvs[1],
        limits,
    );
    let write_alignment = draw.pipeline.pixel_uavs.iter().any(|usage| {
        draw.pixel_uavs
            .get(usage.slot as usize)
            .and_then(Option::as_ref)
            .is_some_and(|view| {
                super::super::compute::storage_range(view, usage.access, limits).is_err()
            })
    });
    let choose_pixel = |vertex_buffers,
                        vertex_storage,
                        stage_buffers: [PixelBufferArena; 3],
                        stage_storage,
                        stage_uniforms| {
        let choose_constants = |extra_storage, extra_uniforms| {
            let storage = storage + vertex_storage + stage_storage + extra_storage;
            let uniforms = uniforms + u32::from(vertex) + stage_uniforms + extra_uniforms;
            ConstantStorage::select(limits, draw, storage, uniforms).or_else(|error| {
                if !share_depth {
                    return Err(error);
                }
                let mut constants = ConstantStorage::select(limits, draw, storage - 1, uniforms)?;
                constants.shared_depth = true;
                Ok(constants)
            })
        };
        let direct = choose_constants(
            uavs + srvs + counters,
            u32::from(uavs != 0) + u32::from(srvs != 0),
        );
        let requires_packed = metadata_only
            || crate::webgpu::compute::uav_arena::shared_storage(
                draw.pipeline.pixel_uavs.iter().copied(),
                draw.pixel_uavs,
            )
            || writes_before_raster(draw) && uavs != 0
            || draw.pixel_uavs.iter().flatten().any(|view| {
                view.buffer.tiled_resource().is_some() || view.buffer.shares_indirect_uavs()
            });
        let (constants, pixel_buffers, packed_uavs) = match direct {
            Ok(constants) if !(force_pages || write_alignment || requires_packed) => {
                (constants, PixelBufferArena::Direct, None)
            }
            _ if uavs + srvs != 0 || metadata_only => {
                let linear_fits = !requires_packed
                    && !force_pages
                    && !super::buffers::exceeds_arena_binding(draw, limits, false);
                if linear_fits {
                    (choose_constants(1, 1)?, PixelBufferArena::Linear, None)
                } else if !requires_packed
                    && srvs != 0
                    && !super::buffers::exceeds_arena_binding(draw, limits, true)
                {
                    (
                        choose_constants(u32::from(uavs != 0), 1)?,
                        PixelBufferArena::Paged,
                        None,
                    )
                } else if uavs != 0 || metadata_only {
                    let available = limits
                        .max_storage_buffers_per_shader_stage
                        .saturating_sub(
                            storage + vertex_storage + stage_storage + counters
                                - u32::from(share_depth),
                        )
                        .min(
                            limits
                                .max_bindings_per_bind_group
                                .saturating_sub(PIXEL_UAV_ARENA_BASE),
                        );
                    let plan = WritablePlan::prepare(
                        draw.pipeline.buffer_uavs_with_data(),
                        draw.pixel_uavs,
                        limits,
                        available,
                    )?;
                    let constants = choose_constants(u32::from(plan.layout.count) + counters, 1)?;
                    (constants, PixelBufferArena::Paged, Some(plan))
                } else {
                    return Err(RenderError::Unsupported);
                }
            }
            Err(error) => return Err(error),
            Ok(_) => unreachable!("paging requires a buffer binding"),
        };
        let pages = stage_buffers
            .into_iter()
            .filter(|mode| *mode == PixelBufferArena::Paged)
            .count() as u32
            + u32::from(vertex_buffers == PixelBufferArena::Paged)
            + u32::from(pixel_buffers == PixelBufferArena::Paged && srvs != 0)
            + u32::from(inline.is_some_and(inline::Mode::paged));
        let available = limits
            .max_sampled_textures_per_shader_stage
            .saturating_sub(pages);
        let requires_atlas = sampled.textures.len() as u32 > available
            || sampled
                .samplers
                .iter()
                .filter(|sampler| sampler.native)
                .count() as u32
                > limits.max_samplers_per_shader_stage;
        if pages > limits.max_sampled_textures_per_shader_stage || requires_atlas && available < 2 {
            return Err(RenderError::Unsupported);
        }
        Ok(FragmentBindings {
            constant_storage: constants,
            buffer_arena: [
                vertex_buffers,
                pixel_buffers,
                stage_buffers[0],
                stage_buffers[1],
                stage_buffers[2],
            ],
            packed_uavs,
            ordered_stream: stream,
        })
    };
    if matches!(
        inline,
        Some(inline::Mode::Tessellation { .. } | inline::Mode::Geometry { .. })
    ) {
        let inputs = inline::resident_stage_buffer_inputs(draw, vertex_declarations);
        return crate::webgpu::compute::stage_buffers::plan_resident(
            limits,
            inputs,
            |[vs, hs, ds, gs], [vertex, hull, domain, geometry], uniforms| {
                choose_pixel(
                    vs,
                    vertex,
                    [hs, ds, gs],
                    hull + domain + geometry,
                    uniforms - u32::from(!vertex_declarations.is_empty()),
                )
            },
        );
    }
    let choose_pixel = |vertex_buffers, vertex_storage| {
        choose_pixel(
            vertex_buffers,
            vertex_storage,
            [PixelBufferArena::Direct; 3],
            0,
            0,
        )
    };
    if !vertex {
        return choose_pixel(PixelBufferArena::Direct, 0);
    }
    let declarations = &draw.pipeline.buffer_srvs[0];
    let views = draw.buffer_srvs[0];
    if (crate::shaders::dxbc::BUFFER_SRV_SLOTS * 16) as u64 > limits.max_uniform_buffer_binding_size
    {
        return Err(RenderError::Unsupported);
    }
    let individual_pages =
        capture_buffers::requires_individual_paging(declarations.iter().copied(), views, limits);
    if !individual_pages
        && inline::direct_vertex_buffers_fit(limits)
        && let Ok(plan) = choose_pixel(PixelBufferArena::Direct, declarations.len() as u32)
    {
        return Ok(plan);
    }
    if crate::shaders::dxbc::CAPTURE_SRV_ARENA_BINDING >= limits.max_bindings_per_bind_group {
        return Err(RenderError::Unsupported);
    }
    if !individual_pages
        && !capture_buffers::requires_paging(declarations.iter().copied(), views, limits)
        && let Ok(plan) = choose_pixel(PixelBufferArena::Linear, 1)
    {
        return Ok(plan);
    }
    choose_pixel(PixelBufferArena::Paged, 0)
}

fn inline_vertex_constant_bytes(draw: &Draw<'_>) -> u64 {
    if let Some(tessellation) = draw.tessellation {
        return tessellation
            .pipeline
            .capture
            .constant_buffers()
            .iter()
            .map(|buffer| u64::from(buffer.registers) * 16)
            .sum();
    }
    if let Some(geometry) = draw.geometry {
        if inline::passthrough_geometry(draw).is_none() {
            return 0;
        }
        return geometry
            .pipeline
            .capture
            .constant_buffers()
            .iter()
            .map(|buffer| u64::from(buffer.registers) * 16)
            .sum();
    }
    draw.pipeline
        .constant_buffers()
        .iter()
        .filter(|buffer| buffer.stage == ShaderStage::Vertex)
        .map(|buffer| u64::from(buffer.registers) * 16)
        .sum()
}

fn resident_constant_inputs(
    tessellation: TessellationDraw<'_>,
) -> impl Iterator<Item = (u64, Option<&BufferMemory>)> {
    [
        (
            tessellation.pipeline.hull.constant_buffers(),
            tessellation.hull_constants,
        ),
        (
            tessellation.pipeline.domain.constant_buffers(),
            tessellation.domain_constants,
        ),
    ]
    .into_iter()
    .flat_map(|(declarations, values)| {
        declarations.iter().map(move |constant| {
            (
                u64::from(constant.registers) * 16,
                values.get(constant.slot as usize).and_then(Option::as_ref),
            )
        })
    })
}

fn resident_constant_bytes(tessellation: TessellationDraw<'_>) -> u64 {
    resident_constant_inputs(tessellation)
        .map(|(bytes, _)| bytes)
        .sum()
}

impl Program {
    fn new(
        device: &wgpu::Device,
        draw: &Draw<'_>,
        stages: &SoftwareStages,
        corners: u32,
        key: &ProgramKey,
    ) -> Result<Self> {
        let (capture, output_registers) = match &stages.vertex {
            SoftwareVertex::Guest(vertex) if key.inline_vertex.is_some() => (
                None,
                vertex
                    .outputs()
                    .iter()
                    .map(|param| param.location + 1)
                    .max()
                    .unwrap_or(0),
            ),
            SoftwareVertex::Guest(vertex) => {
                let translated = vertex
                    .vertex_capture()
                    .map_err(|_| RenderError::Unsupported)?;
                (
                    Some(Capture {
                        shader: Rc::new(translated.program),
                        registers: translated.input_registers,
                    }),
                    translated.output_registers,
                )
            }
            SoftwareVertex::Captured { registers, .. } => (None, *registers),
        };
        let inline_vertex = key.inline_vertex.and_then(|_| match &stages.vertex {
            SoftwareVertex::Guest(vertex) => Some(vertex.as_ref()),
            SoftwareVertex::Captured { .. } => Some(
                inline::passthrough_geometry(draw)?
                    .pipeline
                    .resident
                    .as_ref()?
                    .vertex
                    .as_ref(),
            ),
        });
        let outputs = stages.vertex.outputs();
        let (clip_planes, distances) = distances::source(outputs);
        let position = outputs
            .iter()
            .find(|input| input.system_value == SystemValue::Position)
            .map(|input| input.location)
            .or_else(|| (!draw.raster_enabled && key.ordered_vertices).then_some(0))
            .ok_or(RenderError::InvalidCall)?;
        let viewport_output = outputs
            .iter()
            .find(|input| input.system_value == SystemValue::ViewportArrayIndex);
        let viewport_source = if let Some(output) = viewport_output {
            let binding = region::BINDING;
            let register = output.location;
            let component = output.mask.trailing_zeros();
            format!(
                "const SOFTWARE_ROUTES_VIEWPORTS = true;
@group(0) @binding({binding}) var<uniform> draw_regions: array<SoftwareRegion, 16>;
fn software_region_index(row: u32) -> u32 {{
    let index = software_vertex(row, 0u, {register}u)[{component}u];
    return select(index, 0u, index >= 16u);
}}
fn software_region(index: u32) -> SoftwareRegion {{ return draw_regions[index]; }}"
            )
        } else {
            include_str!("viewport_default.wgsl").to_owned()
        };
        let output_layer_source = if let Some(output) = outputs
            .iter()
            .find(|output| output.system_value == SystemValue::RenderTargetArrayIndex)
        {
            let register = output.location;
            let component = output.mask.trailing_zeros();
            if key.ordered_attachments {
                format!(
                    "
fn software_accepts_layer(row: u32) -> bool {{ return true; }}
fn software_select_layer(row: u32) {{
    let index = software_vertex(row, 0u, {register}u)[{component}u];
    let count = draw_params.output_layer >> 16u;
    ordered_layer_base = select(index, 0u, index >= count) * draw_params.ordered_attachment.x;
}}"
                )
            } else {
                format!(
                    "
fn software_accepts_layer(row: u32) -> bool {{
    let count = draw_params.output_layer >> 16u;
    if count == 0u || (SOFTWARE_INLINE_VERTEX && software_measure_clipping()) {{ return true; }}
    let index = software_vertex(row, 0u, {register}u)[{component}u];
    return select(index, 0u, index >= count) == (draw_params.output_layer & 65535u);
}}
fn software_select_layer(row: u32) {{}}"
                )
            }
        } else {
            "
fn software_accepts_layer(row: u32) -> bool { return true; }
fn software_select_layer(row: u32) {}"
                .to_owned()
        };
        // Resident geometry and tessellation link their own fragment bodies.
        // Apply the same replay restrictions before choosing any producer.
        if let Some(pixel) = &stages.pixel
            && pixel.uses_pixel_waves()
            && !pixel.supports_software_pixel_waves()
        {
            return Err(RenderError::Unsupported);
        }
        let mut resident_source = None;
        let empty_pixel = key.ordered_vertices.then(Shader::empty_pixel);
        let mut fragment = match stages.pixel.as_deref().or(empty_pixel.as_ref()) {
            pixel if let Some(mode @ inline::Mode::Geometry { .. }) = key.inline_vertex => {
                let pipeline = draw.geometry.ok_or(RenderError::InvalidCall)?.pipeline;
                let vertex = &pipeline
                    .resident
                    .as_ref()
                    .ok_or(RenderError::InvalidCall)?
                    .vertex;
                let shader = pipeline.stage.shader().ok_or(RenderError::InvalidCall)?;
                let (fragment, producer) = shader.resident_raster_source(
                    vertex,
                    pixel,
                    (
                        pipeline.topology,
                        draw.indices.is_some(),
                        pipeline.producer_stream().ok_or(RenderError::InvalidCall)?,
                    ),
                    (
                        [
                            key.buffer_arena[0],
                            key.buffer_arena[1],
                            key.buffer_arena[4],
                        ],
                        key.packed_constants,
                    ),
                );
                let mut source = inline::fetch_source(draw, vertex, mode, key.addressed);
                source.push_str(&producer);
                resident_source = Some(source);
                fragment
            }
            pixel if let Some(mode @ inline::Mode::Tessellation { .. }) = key.inline_vertex => {
                let pipeline = draw.tessellation.ok_or(RenderError::InvalidCall)?.pipeline;
                let vertex = &pipeline
                    .resident
                    .as_ref()
                    .ok_or(RenderError::InvalidCall)?
                    .vertex;
                let (fragment, producer) = pipeline
                    .hull
                    .link_resident(
                        vertex,
                        &pipeline.domain,
                        pixel,
                        (
                            key.buffer_arena[1],
                            [
                                key.buffer_arena[0],
                                key.buffer_arena[2],
                                key.buffer_arena[3],
                            ],
                        ),
                        key.packed_constants,
                        draw.geometry.and_then(|geometry| {
                            Some((
                                geometry.pipeline.stage.shader()?.as_ref(),
                                geometry.pipeline.topology,
                                geometry.pipeline.producer_stream()?,
                                key.buffer_arena[4],
                            ))
                        }),
                    )
                    .map_err(|_| RenderError::Unsupported)?
                    .ok_or(RenderError::Unsupported)?;
                let mut source = inline::fetch_source(draw, vertex, mode, key.addressed);
                source.push_str(&producer);
                resident_source = Some(source);
                fragment
            }
            Some(pixel) if let Some(mesh) = &stages.mesh => mesh.fragment(
                pixel,
                inline_vertex.ok_or(RenderError::Unsupported)?,
                [key.buffer_arena[0], key.buffer_arena[1]],
                key.packed_constants,
            ),
            Some(pixel) => pixel
                .software_fragment_source_with_vertex(
                    key.buffer_arena[1],
                    key.packed_constants,
                    inline_vertex.map(|vertex| (vertex, key.buffer_arena[0])),
                )
                .map_err(|_| RenderError::Unsupported)?,
            None => {
                let mut source = inline_vertex.map_or_else(String::new, |vertex| {
                    vertex.software_vertex_source(key.buffer_arena[0])
                });
                source.push_str("\nstruct DxSoftwareFragment { survives:bool, colors:array<vec4<u32>,8>, depth:f32, coverage:u32, stencil_ref:u32 }
                    fn dx_software_fragment(values:array<vec4<u32>,32>, depth:f32, input_coverage:u32)->DxSoftwareFragment {
                        var result: DxSoftwareFragment; result.survives=true; result.depth=depth; result.coverage=0xffffffffu; return result;
                    }");
                source
            }
        };
        if let Some(packed) = &key.packed_uavs {
            let shader = stages
                .pixel
                .as_deref()
                .or(empty_pixel.as_ref())
                .ok_or(RenderError::InvalidCall)?;
            fragment = shader.specialize_software_uav_arena(
                &fragment,
                packed,
                &vertex_uav_shader(draw)
                    .into_iter()
                    .chain(geometry_uav_shader(draw))
                    .chain(tessellation_uav_shaders(draw))
                    .collect::<Vec<_>>(),
            );
        }
        if key.separate_constants != 0 {
            fragment = uniforms::storage_source(&fragment, key.separate_constants);
        }
        if let Some(layout) = key.storage_layout {
            fragment = crate::shaders::dxbc::specialize_pixel_storage(
                &fragment,
                &draw.pipeline.pixel_storage_textures,
                &layout.formats.map(|format| format.map(typed::Format::wgsl)),
                &layout.atomic_groups,
                1,
            );
        }
        fragment.push_str("
struct SoftwareFragmentInputs {
    registers: array<vec4<u32>, 32>,
    depth: f32,
}

fn software_fragment_inputs(row:u32, triangle:RasterTriangle, reciprocal:vec3<f32>, pixel:vec2<i32>, centroid:vec2<i32>, sample:vec2<i32>, front_facing:bool, sample_index:u32, primitive_id:u32) -> SoftwareFragmentInputs {
    let center = software_interpolate(triangle, pixel, reciprocal);
    let at_centroid = software_interpolate(triangle, centroid, reciprocal);
    let at_sample = software_interpolate(triangle, sample, reciprocal);
    var values:array<vec4<u32>,32>;
");
        let sample_frequency = stages
            .pixel
            .as_ref()
            .is_some_and(|pixel| pixel.sample_frequency());
        let pulls_interpolation = draw.pipeline.pulls_interpolation;
        let mut pull_lanes = [[None; 4]; 32];
        if let Some(pixel) = &stages.pixel {
            for (input, read, interpolation) in pixel.software_inputs() {
                let slot = input.location;
                if input.system_value == SystemValue::Position {
                    for (lane, mode) in interpolation.into_iter().enumerate() {
                        if read & (1 << lane) == 0 {
                            continue;
                        }
                        let position = if mode == 5 {
                            "at_centroid"
                        } else {
                            "at_sample"
                        };
                        writeln!(
                            fragment,
                            "values[{slot}][{lane}] = bitcast<u32>({position}.position[{lane}]);"
                        )
                        .unwrap();
                    }
                    continue;
                }
                if matches!(
                    input.system_value,
                    SystemValue::FrontFace | SystemValue::SampleIndex | SystemValue::PrimitiveId
                ) {
                    let lane = read.trailing_zeros();
                    let value = match input.system_value {
                        SystemValue::PrimitiveId => "primitive_id",
                        SystemValue::SampleIndex => "sample_index",
                        _ => "select(0u, 0xffffffffu, front_facing)",
                    };
                    writeln!(fragment, "values[{slot}][{lane}] = {value};").unwrap();
                    continue;
                }
                if matches!(
                    input.system_value,
                    SystemValue::ViewportArrayIndex | SystemValue::RenderTargetArrayIndex
                ) {
                    let component = read.trailing_zeros();
                    let routing_output = outputs
                        .iter()
                        .find(|output| output.system_value == input.system_value);
                    let index = routing_output.map_or_else(
                        || "0u".to_owned(),
                        |output| {
                            format!(
                                "software_vertex(row, 0u, {}u)[{}u]",
                                output.location,
                                output.mask.trailing_zeros()
                            )
                        },
                    );
                    writeln!(fragment, "values[{slot}][{component}] = {index};").unwrap();
                    continue;
                }
                let output = outputs
                    .iter()
                    .find(|output| {
                        input.semantic.eq_ignore_ascii_case(&output.semantic)
                            && input.semantic_index == output.semantic_index
                    })
                    .ok_or(RenderError::InvalidCall)?;
                for (lane, mode) in interpolation.into_iter().enumerate() {
                    if read & (1 << lane) == 0 {
                        continue;
                    }
                    let register = output.location;
                    if mode == 1 {
                        writeln!(fragment, "values[{slot}][{lane}] = software_vertex(row, 0u, {register}u)[{lane}];").unwrap();
                        continue;
                    }
                    if pulls_interpolation && pixel.pulled_input_mask(slot) & (1 << lane) != 0 {
                        pull_lanes[slot as usize][lane] =
                            Some((register, matches!(mode, 2 | 3 | 6)));
                    }
                    let weights = match mode {
                        2 => "center.perspective",
                        3 => "at_centroid.perspective",
                        4 => "center.linear",
                        5 => "at_centroid.linear",
                        6 => "at_sample.perspective",
                        7 => "at_sample.linear",
                        _ => return Err(RenderError::Unsupported),
                    };
                    writeln!(fragment, "values[{slot}][{lane}] = bitcast<u32>(dot({weights}, vec3<f32>(bitcast<f32>(software_vertex(row, 0u, {register}u)[{lane}]), bitcast<f32>(software_vertex(row, 1u, {register}u)[{lane}]), bitcast<f32>(software_vertex(row, 2u, {register}u)[{lane}]))));").unwrap();
                }
            }
        }
        fragment.push_str(
            "
    return SoftwareFragmentInputs(values, at_sample.position.z);
}",
        );
        if !draw.pipeline.reads_primitive_id {
            fragment.push_str("\nfn software_primitive_id(row: u32) -> u32 { return 0u; }\n");
        } else if let Some(output) = outputs
            .iter()
            .find(|output| output.system_value == SystemValue::PrimitiveId)
        {
            writeln!(fragment, "\nfn software_primitive_id(row: u32) -> u32 {{ return software_vertex(row, 0u, {}u)[{}u]; }}", output.location, output.mask.trailing_zeros()).unwrap();
        } else if key.inline_vertex.is_some() {
            fragment.push_str("\nfn software_primitive_id(row: u32) -> u32 { return inline_primitive_id(row); }\n");
        } else {
            fragment.push_str("\nfn software_primitive_id(row: u32) -> u32 {\n    switch draw_params.primitive_ids.y {\n        case 1u: { return captured_arguments[3] + draw_params.assembly.x + row; }\n        case 2u: { return captured_arguments[4u + draw_params.assembly.x + row]; }\n        case 3u: { return 0u; }\n        default: { return (draw_params.primitive_ids.x + row) % draw_params.primitive_ids.z; }\n    }\n}\n");
        }
        if pulls_interpolation {
            pull_interpolation::emit(&mut fragment, pull_lanes);
        }
        fragment.push_str("
fn software_fragment(primitive:SoftwarePrimitive, row:u32, triangle:RasterTriangle, reciprocal:vec3<f32>, pixel:vec2<i32>, centroid:vec2<i32>, sample:vec2<i32>, front_facing:bool, sample_index:u32, input_coverage:u32) -> DxSoftwareFragment {
    software_count_pixel();
    let primitive_id = primitive.lengths.w;
    let current = software_fragment_inputs(row, triangle, reciprocal, pixel, centroid, sample, front_facing, sample_index, primitive_id);
");
        if let Some(pixel) = &stages.pixel
            && pixel.software_fragment_needs_quad()
        {
            let coverage = pixel.software_fragment_needs_coverage();
            let source = include_str!("quad_inputs.wgsl");
            if pulls_interpolation {
                pull_interpolation::emit_quad(&mut fragment, source);
            } else {
                fragment.push_str(source);
            }
            writeln!(fragment, "const SOFTWARE_QUAD_COVERAGE = {coverage};").unwrap();
        } else {
            let evaluation = if pulls_interpolation {
                ", SoftwareInterpolation(row, triangle, reciprocal, pixel, centroid)"
            } else {
                ""
            };
            writeln!(fragment, "return dx_software_fragment(current.registers, current.depth, input_coverage{evaluation});\n}}").unwrap();
        }
        let color_slots = draw
            .pipeline
            .pixel_target_write_masks()
            .iter()
            .rposition(|&mask| mask != 0)
            .map_or(1, |slot| slot + 1)
            .max(1 + usize::from(key.dual_source));
        let writes_stencil_ref = stages
            .pixel
            .as_ref()
            .is_some_and(|pixel| pixel.writes_stencil_ref());
        writeln!(
            fragment,
            "const SOFTWARE_SAMPLE_FREQUENCY = {sample_frequency};
             const SOFTWARE_CORNERS = {corners}u;
             const SOFTWARE_COLOR_SLOTS = {color_slots}u;
             const SOFTWARE_COLOR_ATTACHMENT = {};
             const SOFTWARE_DEPTH_ATTACHMENT = {};
             const SOFTWARE_WRITES_STENCIL_REF = {writes_stencil_ref};
             const SOFTWARE_FORCED_SAMPLES = {}u;
             const SOFTWARE_CUSTOM_POSITIONS = {};
             const SOFTWARE_CONSERVATIVE_RASTER = {};
             const SOFTWARE_INNER_COVERAGE = {};
             const SOFTWARE_PIPELINE_STATISTICS = {};
             const SOFTWARE_OUTPUT_LOGIC = {};
             const SOFTWARE_DUAL_SOURCE = {};",
            key.color_attachment,
            key.depth_attachment,
            key.forced_samples,
            key.custom_positions,
            key.conservative,
            draw.pipeline.reads_inner_coverage(),
            key.pipeline_statistics,
            key.logic,
            key.dual_source,
        )
        .unwrap();
        if key.addressed {
            inline::address_constants(&mut fragment, draw);
            inline::address_storage(&mut fragment, draw, key.buffer_arena[1]);
        }
        if key.counted {
            fragment.push_str(if key.addressed {
                include_str!("draw/addressed.wgsl")
            } else {
                "fn stream_draw(base: u32) -> u32 { return base; }\n"
            });
        }
        fragment.push_str(if key.counted && resident_source.is_some() {
            include_str!("draw/resident_count_stream.wgsl")
        } else if key.counted {
            include_str!("draw/count_stream.wgsl")
        } else {
            include_str!("draw/single_record.wgsl")
        });
        let raster = include_str!("draw.wgsl");
        let (raster, statistics) = if key.pipeline_statistics {
            writeln!(
                fragment,
                "const SOFTWARE_HAS_PIXEL_SHADER = {};\nconst SOFTWARE_HAS_VERTEX_SHADER = {};",
                stages.pixel.is_some(),
                capture.is_some() || key.inline_vertex.is_some(),
            )
            .unwrap();
            (
                std::borrow::Cow::Owned(raster.replace(
                    "/* SOFTWARE_STATISTIC_FIELDS */",
                    "padding: u32, statistics: array<atomic<u32>, 22>,",
                )),
                include_str!("statistics.wgsl"),
            )
        } else {
            (
                std::borrow::Cow::Borrowed(raster),
                "fn software_add_statistic(index: u32, value: u32) {}\nfn software_count_clipping(invocations: u32, primitives: u32) {}\nfn software_count_pixel() {}\nfn software_count_input(rows: u32) {}",
            )
        };
        let uses_workspace = key
            .inline_vertex
            .is_some_and(|mode| mode.workspace_bytes() != 0);
        let raster = if key.inline_vertex.is_some() {
            let inline_fields = if uses_workspace {
                "@align(16) arguments: array<u32, 5>, @align(16) workspace: array<u32>,"
            } else {
                "@align(16) arguments: array<u32, 5>,"
            };
            std::borrow::Cow::Owned(
                raster.replace("rows: array<SoftwarePrimitive>,", inline_fields),
            )
        } else {
            raster
        };
        let raster_core = if clip_planes != 0 {
            std::borrow::Cow::Owned(RASTER.replace(
                "const RASTER_EXTRA_CLIP_PLANES = 0u;",
                &format!("const RASTER_EXTRA_CLIP_PLANES = {clip_planes}u;"),
            ))
        } else {
            std::borrow::Cow::Borrowed(RASTER)
        };
        let ordered_atomics = key
            .storage_layout
            .is_some_and(|layout| layout.uses_ordered_atomics());
        let serial =
            key.ordered_vertices || draw.pipeline.requires_serial_pixel_fences() || ordered_atomics;
        debug_assert!(!serial || !key.shared_tessellation);
        let raster_entry = if serial {
            let native_storage = key.storage_layout.is_some_and(|layout| {
                draw.pipeline.pixel_storage_textures.iter().any(|view| {
                    (view.read || view.write)
                        && !view.atomic()
                        && matches!(
                            layout.formats[view.slot as usize].map(typed::Format::wgsl),
                            Some(
                                crate::shaders::dxbc::StorageTextureFormat::Native(_)
                                    | crate::shaders::dxbc::StorageTextureFormat::Shared { .. }
                            )
                        )
                })
            });
            let barrier = if native_storage || ordered_atomics || key.ordered_attachments {
                "textureBarrier();"
            } else {
                ""
            };
            writeln!(
                fragment,
                "fn software_publish_image_writes() {{ {barrier} }}"
            )
            .unwrap();
            let workspace = if uses_workspace {
                "resident_set_workgroup(0u);"
            } else {
                ""
            };
            writeln!(
                fragment,
                "fn software_begin_serial() {{ software_begin_workgroup(0u); {workspace} }}"
            )
            .unwrap();
            if key.ordered_vertices {
                let lanes = stages.mesh.as_ref().map_or_else(
                    || ordered_raster_lanes(draw, ordered_atomics),
                    |mesh| mesh.lanes(),
                );
                writeln!(
                    fragment,
                    "const SOFTWARE_ORDERED_STATISTICS = {};",
                    key.pipeline_statistics
                )
                .unwrap();
                match key.inline_vertex {
                    Some(inline::Mode::Geometry { .. }) => {
                        fragment.push_str(include_str!("draw/ordered_geometry_statistics.wgsl"))
                    }
                    Some(inline::Mode::Tessellation { .. }) => {
                        fragment.push_str(include_str!("draw/ordered_tessellation_statistics.wgsl"))
                    }
                    _ => {}
                }
                writeln!(fragment,
                    "const ORDERED_RASTER_LANES = {lanes}u;\nfn software_begin_ordered(lane: u32) {{ software_begin_workgroup(lane); {workspace} }}",
                ).unwrap();
                if stages.mesh.is_some() {
                    concat!(
                        include_str!("../mesh_grid.wgsl"),
                        include_str!("draw/ordered_mesh.wgsl")
                    )
                } else if key.inline_vertex.is_some_and(|mode| {
                    matches!(
                        mode,
                        inline::Mode::Geometry { .. } | inline::Mode::Tessellation { .. }
                    )
                }) {
                    include_str!("draw/ordered_resident.wgsl")
                } else {
                    concat!(
                        include_str!("draw/ordered_vertex.wgsl"),
                        include_str!("draw/ordered_adjacency.wgsl"),
                        include_str!("draw/ordered_raster.wgsl"),
                    )
                }
            } else {
                include_str!("draw_serial.wgsl")
            }
        } else if uses_workspace {
            writeln!(
                fragment,
                "const RESIDENT_TILE_WIDTH = {}u;",
                resident_tile_width(&device.limits()),
            )
            .unwrap();
            include_str!("draw_resident_tiled.wgsl")
        } else {
            include_str!("draw_parallel.wgsl")
        };
        let input_source = if let Some(producer) = resident_source {
            std::borrow::Cow::Owned(producer)
        } else if let Some((vertex, mode)) = inline_vertex.zip(key.inline_vertex) {
            let source = inline::shader_source(draw, vertex, mode, key.addressed);
            std::borrow::Cow::Owned(if key.ordered_vertices {
                source
                    .replace(
                        "var<private> inline_vertices:",
                        "var<workgroup> inline_vertices:",
                    )
                    .replace("var<private> inline_order:", "var<workgroup> inline_order:")
            } else {
                source
            })
        } else {
            std::borrow::Cow::Borrowed(include_str!("draw/captured_vertices.wgsl"))
        };
        let inline_statistics =
            key.inline_vertex.is_some() && key.pipeline_statistics && !key.ordered_vertices;
        let statistics_entry = match key.inline_vertex.filter(|_| inline_statistics) {
            Some(inline::Mode::Geometry { .. }) => include_str!("draw/geometry_statistics.wgsl"),
            Some(inline::Mode::Tessellation { .. }) => {
                include_str!("draw/resident_statistics.wgsl")
            }
            Some(_) if key.counted => include_str!("draw/counted_statistics.wgsl"),
            Some(_) => include_str!("draw/inline_statistics.wgsl"),
            None => "",
        };
        let color_attachment = if key.color_attachment {
            include_str!("draw/color_attachment.wgsl")
        } else {
            "fn software_read_color(attachment: SoftwareColorTarget, sample: u32) -> vec4<u32> {
                return vec4<u32>();
             }
             fn software_write_color(attachment: SoftwareColorTarget, sample: u32, value: vec4<u32>) {}"
        };
        let depth_attachment = if key.shared_depth || key.depth_attachment {
            include_str!("draw/depth_attachment.wgsl")
        } else {
            "fn software_read_depth(offset: u32, format: u32, words: u32) -> RasterDepthStencilSample {
                return RasterDepthStencilSample(0u, 0u);
             }
             fn software_write_depth(offset: u32, format: u32, words: u32, value: RasterDepthStencilSample) {}"
        };
        let attachment_words = if key.ordered_attachments {
            include_str!("draw/ordered_attachments.wgsl").to_owned()
        } else {
            let mut source = String::new();
            if key.color_attachment || key.shared_depth {
                source.push_str(include_str!("draw/color_words.wgsl"));
            }
            if key.shared_depth {
                source.push_str(
                    "
fn read_depth_word(word: u32) -> u32 { return read_color_word(word); }
fn write_depth_word(word: u32, value: u32) { write_color_word(word, value); }",
                );
            } else if key.depth_attachment {
                source.push_str(include_str!("draw/depth_words.wgsl"));
            }
            source
        };
        let source = [
            raster_core.as_ref(),
            color_attachment,
            depth_attachment,
            &attachment_words,
            OUTPUT,
            COLOR,
            &fragment,
            include_str!("line.wgsl"),
            raster.as_ref(),
            input_source.as_ref(),
            if key
                .inline_vertex
                .is_some_and(inline::Mode::composed_geometry)
            {
                ""
            } else {
                include_str!("draw/primitive_batch.wgsl")
            },
            statistics_entry,
            if key.ordered_vertices {
                include_str!("draw/ordered_consumers.wgsl")
            } else {
                ""
            },
            raster_entry,
            if key.shared_tessellation {
                include_str!("draw/resident_bins.wgsl")
            } else {
                ""
            },
            statistics,
            &viewport_source,
            &output_layer_source,
            &distances,
        ]
        .join("\n");
        let source = if key.shared_tessellation {
            let lanes = if device.limits().max_compute_workgroup_storage_size >= 24 << 10 {
                64
            } else {
                1
            };
            let source = if lanes > 1 {
                source
                    .replace(
                        "var<private> hull_cp_input:",
                        "var<workgroup> hull_cp_input:",
                    )
                    .replace("var<private> hull_patch:", "var<workgroup> hull_patch:")
            } else {
                source
            };
            format!("const SHARED_DOMAIN_LANES = {lanes}u;\n{source}")
                .replace("software_pixel(start + lane.xy)", "software_shared_pixel(start + lane.xy)")
                .replace(
                    "if SOFTWARE_INLINE_INDEXED { return resident_patch_id; }",
                    "if SOFTWARE_INLINE_INDEXED && !shared_read_vertices { return resident_patch_id; }",
                )
                .replace(
                    "return resident_vertices[min(corner, SOFTWARE_CORNERS - 1u)][slot];",
                    "if shared_read_vertices { return shared_vertex(min(corner, SOFTWARE_CORNERS - 1u), slot); }
                     return resident_vertices[min(corner, SOFTWARE_CORNERS - 1u)][slot];",
                )
        } else {
            source
        };
        let source = if key.sixteen_samples {
            source.replace(
                "const RASTER_SAMPLE_CAPACITY = 8u;",
                "const RASTER_SAMPLE_CAPACITY = 16u;",
            )
        } else {
            source
        };
        // The table is dynamic, so changing the coordinates does not require
        // a new shader. Standard draws keep their original uniform layout.
        let source = if key.custom_positions {
            source
                .replace("/* SOFTWARE_SAMPLE_TABLE */", "positions: vec4u,")
                .replace(
                    "/* RASTER_POSITION_OVERRIDE */",
                    include_str!("draw/sample_positions.wgsl"),
                )
        } else {
            source
        };
        let source = if key.ordered_attachments {
            source.replace(
                "targets: array<SoftwareColorTarget, SOFTWARE_COLOR_SLOTS>,",
                "targets: array<SoftwareColorTarget, SOFTWARE_COLOR_SLOTS>, ordered_attachment: vec4u,",
            )
        } else {
            source
        };
        let stream_passthrough = key.ordered_stream.is_some()
            && draw
                .geometry
                .is_some_and(|geometry| geometry.pipeline.stage.shader().is_none());
        let source = if let Some(stream) = key.ordered_stream {
            if stream_passthrough {
                format!(
                    "const ORDERED_PASSTHROUGH_STREAM = true;\n{}\n{}\n{source}",
                    stream.source(),
                    include_str!("draw/ordered_stream_passthrough.wgsl")
                )
            } else {
                let source = source.replace(
                    "/* software_stream_emit */",
                    "_ = dx_capture_emit(count, stream, restart, values);",
                );
                format!(
                    "const ORDERED_PASSTHROUGH_STREAM = false;\n{}\n{source}\nfn ordered_stream_capture(row: u32) {{}}",
                    stream.source()
                )
            }
        } else {
            source
                + "\nconst ORDERED_PASSTHROUGH_STREAM = false;\nfn ordered_stream_begin() {}\nfn ordered_stream_end() {}\nfn ordered_stream_capture(row: u32) {}"
        };
        let source = if key.counted {
            source.replace("captured_arguments", "stream_arguments")
        } else if key.inline_vertex.is_some() {
            source.replace("captured_arguments", "primitive_page.arguments")
        } else {
            source
        };
        let source = key
            .sampler_biases
            .iter()
            .zip([
                ResourceStage::Vertex,
                ResourceStage::Pixel,
                ResourceStage::Hull,
                ResourceStage::Domain,
                ResourceStage::Geometry,
            ])
            .fold(source.into(), |source, (settings, stage)| {
                settings.specialize(source, stage)
            });
        let sampled = sampled_resources(draw, key.inline_vertex);
        let sampled_bindings = SoftwareSampledBindings::new(
            sampled,
            key.sampled_atlas,
            device.limits().max_bindings_per_bind_group,
        )?;
        let source = sampled_bindings.specialize(key.sampled_atlas.source(source, 1).into_owned());
        let label = "Direct3D software raster";
        let raster_pipeline = kernel(device, label, &source, "software_draw");
        let fragment_resources = (sampled.uses_texture_metadata()
            || !sampled.samplers.is_empty()
            || !draw.pipeline.pixel_uavs.is_empty()
            || !draw.pipeline.buffer_srvs[1].is_empty()
            || key
                .storage_layout
                .is_some_and(|layout| layout.formats.iter().any(Option::is_some)))
        .then(|| raster_pipeline.get_bind_group_layout(1));
        Ok(Self {
            capture,
            output_registers,
            position,
            color_slots,
            primitive_bytes: PRIMITIVE_BYTES + clip_planes * RASTER_VERTEX_BYTES,
            setup: if inline_statistics {
                Some(kernel(device, label, &source, "software_inline_statistics"))
            } else {
                key.inline_vertex
                    .is_none()
                    .then(|| kernel(device, label, &source, "software_setup"))
            },
            shared_tessellation: key.shared_tessellation.then(|| {
                [
                    "software_shared_mesh",
                    "software_shared_bounds",
                    "software_shared_bins",
                ]
                .map(|entry| kernel(device, label, &source, entry))
            }),
            draw: raster_pipeline,
            fragment_resources,
            sampled_bindings,
        })
    }
}

struct AttachmentWords(Rc<PackedSurface>);

impl AttachmentWords {
    fn at(&self, row: u32) -> (&wgpu::Buffer, u32, u32) {
        let slab = self.0.slab_at(row);
        (&slab.words, slab.first_row, slab.first_row + slab.rows)
    }
}

struct ColorTarget<'a> {
    image: &'a Image,
    native: Option<super::native::Color<'a>>,
    words: AttachmentWords,
    row_bytes: u64,
    offset: u64,
    layout: ColorLayout,
    mask: u8,
}

struct OrderedLayer<'a> {
    colors: ColorBindings<'a>,
    depth: Option<native_depth::Depth<'a>>,
    depth_words: Option<AttachmentWords>,
}

struct OrderedAttachments<'a> {
    arena: AttachmentArena,
    params: [u32; 4],
    layers: Vec<OrderedLayer<'a>>,
}

struct ColorBindings<'a> {
    first: Option<(usize, ColorTarget<'a>)>,
    rest: Vec<(usize, ColorTarget<'a>)>,
    combined: Option<wgpu::Buffer>,
    staged_depth: Option<u64>,
    row_count: u32,
}

impl<'a> ColorBindings<'a> {
    fn targets(&self) -> impl Iterator<Item = &(usize, ColorTarget<'a>)> {
        self.first.iter().chain(&self.rest)
    }

    fn binding(&self, row: u32) -> Option<(&wgpu::Buffer, u32)> {
        if let Some(combined) = &self.combined {
            return Some((combined, row));
        }
        self.first.as_ref().map(|(_, color)| {
            let (buffer, origin, _) = color.words.at(row);
            (buffer, origin)
        })
    }

    fn tile(&self, scissor: Rect, depth: Option<&AttachmentWords>, top: u32) -> Rect {
        let bound = (top + self.row_count)
            .min(scissor.bottom)
            .min(depth.map_or(u32::MAX, |depth| depth.at(top).2));
        let bottom = self
            .targets()
            .fold(bound, |end, (_, color)| end.min(color.words.at(top).2));
        Rect {
            top,
            bottom,
            ..scissor
        }
    }

    fn read(
        &self,
        state: &mut super::native::State,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        for (_, target) in self.targets() {
            if let Some(native) = &target.native {
                native.read(state, device, encoder);
            }
        }
    }

    fn write(
        &self,
        state: &mut super::native::State,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        for (_, target) in self.targets() {
            if let Some(native) = &target.native {
                native.write(state, device, encoder);
            }
        }
    }

    fn stage_rows(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        depth: Option<&AttachmentWords>,
        rect: Rect,
        import: bool,
    ) {
        let Some(combined) = &self.combined else {
            return;
        };
        let targets = self
            .targets()
            .map(|(_, target)| (&target.words, target.offset, target.row_bytes));
        let depth = depth
            .zip(self.staged_depth)
            .map(|(words, row_bytes)| (words, 0, row_bytes));
        for (words, offset, row_bytes) in targets.chain(depth) {
            let (buffer, origin, _) = words.at(rect.top);
            let first = row_bytes * u64::from(rect.top - origin);
            let size = row_bytes * u64::from(rect.bottom - rect.top);
            let staged = (combined, offset);
            let resident = (buffer, first);
            let (source, dest) = if import {
                (resident, staged)
            } else {
                (staged, resident)
            };
            encoder.copy_buffer_to_buffer(source.0, source.1, dest.0, dest.1, size);
        }
    }

    fn append_params(&self, words: &mut Vec<u32>, draw: &Draw<'_>, slots: usize, rows: [u32; 4]) {
        words.extend(rows);
        let blend = |equation: Option<Blend>| {
            equation.map_or([0; 4], |value| {
                [
                    value.source as u32,
                    value.destination as u32,
                    value.op as u32,
                    0,
                ]
            })
        };
        let mut targets = self.targets().peekable();
        for slot in 0..slots {
            if targets.peek().is_none_or(|(index, _)| *index != slot) {
                words.extend([0; 16]);
                continue;
            }
            let (_, target) = targets.next().unwrap();
            let color = draw.color_outputs[slot];
            words.extend([
                (target.offset / 4) as u32,
                target.layout.words(),
                target.layout.kind as u32
                    | (u32::from(color.blend.is_some()) << 8)
                    | draw.raster.logic_op.map_or(0, |op| (op as u32 + 1) << 9),
                u32::from(target.mask),
            ]);
            words.extend(target.layout.widths);
            words.extend(blend(color.blend.map(|values| values[0])));
            words.extend(blend(color.blend.map(|values| values[1])));
        }
    }
}

impl Renderer {
    pub(in crate::webgpu) fn expand_mesh(
        &mut self,
        layout: crate::graphics::modern::MeshPrimitiveLayout,
        buffers: [&BufferMemory; 3],
        grid: &BufferMemory,
    ) -> Result<()> {
        let [vertices, indices, arguments] = buffers;
        let groups = arguments.size() / 20;
        if !(1..=256).contains(&layout.primitives)
            || !(1..=256).contains(&layout.vertices)
            || !(2..=3).contains(&layout.corners)
            || !(16..=512).contains(&layout.stride)
            || layout.vertex_stride > layout.stride
            || !(layout.stride | layout.vertex_stride).is_multiple_of(16)
            || grid.size() < 16
            || !(1..=65535).contains(&groups)
            || !arguments.size().is_multiple_of(20)
        {
            return Err(RenderError::InvalidCall);
        }
        let rows = if layout.vertex_stride == layout.stride {
            layout.vertices
        } else {
            layout.vertices + layout.primitives * (1 + layout.corners)
        };
        let words = layout.primitives * (layout.corners + u32::from(layout.cull));
        if u64::from(rows * layout.stride) * u64::from(groups) > u64::from(vertices.size())
            || u64::from(words * 4) * u64::from(groups) > u64::from(indices.size())
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let vertices = self.realize_buffer_memory(vertices)?;
        let indices = self.realize_buffer_memory(indices)?;
        let arguments = self.realize_buffer_memory(arguments)?;
        let grid = self.realize_buffer_memory(grid)?;
        let shape = uniform(
            &self.device,
            &[
                layout.vertices,
                layout.primitives,
                layout.corners,
                layout.vertex_stride / 4,
                layout.stride / 4,
                u32::from(layout.cull),
            ],
        );
        let pipeline = self.software.draw.mesh_expansion.get_or_insert_with(|| {
            kernel(
                &self.device,
                "Mesh primitive expansion",
                include_str!("draw/expand_mesh.wgsl"),
                "expand",
            )
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encode(
            &mut encoder,
            &self.device,
            pipeline,
            &[&vertices, &indices, &arguments, &shape, &grid],
            [groups, 1],
            None,
        );
        self.queue.submit([encoder.finish()]);
        for buffer in buffers {
            self.mark_buffer_memory_written(buffer);
        }
        Ok(())
    }

    pub(in crate::webgpu) fn merge_mesh_statistics(
        &mut self,
        primary: &BufferMemory,
        amplification: &BufferMemory,
        mesh: &BufferMemory,
        result: &BufferMemory,
    ) -> Result<()> {
        self.flush()?;
        let primary = self.realize_buffer_memory(primary)?;
        let amplification = self.realize_buffer_memory(amplification)?;
        let mesh = self.realize_buffer_memory(mesh)?;
        let dst = self.realize_buffer_memory(result)?;
        let pipeline = self.software.draw.mesh_statistics.get_or_insert_with(|| {
            kernel(
                &self.device,
                "Mesh query counters",
                include_str!("draw/merge_mesh_statistics.wgsl"),
                "merge",
            )
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encode(
            &mut encoder,
            &self.device,
            pipeline,
            &[&primary, &amplification, &mesh, &dst],
            [1, 1],
            None,
        );
        self.queue.submit([encoder.finish()]);
        self.mark_buffer_memory_written(result);
        Ok(())
    }

    fn software_color_bindings<'a>(
        &mut self,
        draw: &Draw<'a>,
        layouts: [Option<ColorLayout>; COLOR_TARGET_SLOTS],
        scissor: Rect,
        share_depth: bool,
        stage_rows: bool,
    ) -> Result<ColorBindings<'a>> {
        let mut first = None;
        let mut rest = Vec::new();
        let mut row_bytes = 0;
        for (slot, (image, layout)) in draw.targets.into_iter().zip(layouts).enumerate() {
            let mask = color_write_mask(draw, slot);
            let (Some(image), Some(layout), 1..=u8::MAX) = (image, layout, mask) else {
                continue;
            };
            let tiled = image.tiled_resource().is_some();
            let native = if tiled || self.uses_packed_samples(image) {
                None
            } else {
                Some(self.software_native_color(image)?)
            };
            let words = if let Some(native) = &native {
                AttachmentWords(native.packed.clone())
            } else if tiled {
                AttachmentWords(self.tiled_packed_surface(image, scissor)?)
            } else {
                AttachmentWords(self.packed_surface(image)?)
            };
            let bytes = u64::from(image.width())
                * u64::from(image.sample_count())
                * u64::from(layout.words())
                * 4;
            row_bytes += bytes;
            let target = (
                slot,
                ColorTarget {
                    image,
                    native,
                    words,
                    row_bytes: bytes,
                    offset: 0,
                    layout,
                    mask,
                },
            );
            if first.is_none() {
                first = Some(target);
            } else {
                rest.push(target);
            }
        }
        let mut row_count = scissor.bottom - scissor.top;
        let depth_bytes = if share_depth {
            let depth = draw.depth.ok_or(RenderError::InvalidCall)?;
            u64::from(depth.width())
                * u64::from(depth.sample_count())
                * u64::from(depth_words(depth.format()))
                * 4
        } else {
            0
        };
        let combined =
            if stage_rows && scissor.top < scissor.bottom && (!rest.is_empty() || share_depth) {
                let budget = self
                    .limits
                    .max_storage_buffer_binding_size
                    .min(self.limits.max_buffer_size);
                row_count = u64::from(row_count).min(budget / (row_bytes + depth_bytes)) as u32;
                if row_count == 0 {
                    return Err(RenderError::OutOfMemory);
                }
                let mut bytes = u64::from(row_count) * depth_bytes;
                for (_, target) in first.iter_mut().chain(&mut rest) {
                    target.offset = bytes;
                    bytes += u64::from(row_count) * target.row_bytes;
                }
                let cache = &mut self.software.draw.combined_color;
                if let Some(scratch) = cache.as_ref().filter(|scratch| scratch.size() >= bytes) {
                    Some(scratch.clone())
                } else {
                    let scratch = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D software color target staging"),
                        size: bytes,
                        usage: wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_SRC
                            | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    if bytes <= 16 * 1024 * 1024 {
                        *cache = Some(scratch.clone());
                    }
                    Some(scratch)
                }
            } else {
                None
            };
        Ok(ColorBindings {
            first,
            rest,
            combined,
            staged_depth: share_depth.then_some(depth_bytes),
            row_count,
        })
    }

    fn ordered_attachments<'a>(
        &mut self,
        draw: &Draw<'a>,
        layouts: [Option<ColorLayout>; COLOR_TARGET_SLOTS],
        scissor: Rect,
        (colors, depth): (&mut ColorBindings<'a>, Option<&AttachmentWords>),
        layer_count: u32,
        write_depth: bool,
    ) -> Result<OrderedAttachments<'a>> {
        let mut layers = Vec::new();
        for layer in 1..layer_count {
            let view = draw.render_layers.select(layer);
            let bindings = Draw {
                targets: view.targets,
                depth: view.depth,
                range: draw.range.clone(),
                instances: draw.instances.clone(),
                raster: draw.raster.clone(),
                ..*draw
            };
            let colors = self.software_color_bindings(&bindings, layouts, scissor, false, false)?;
            let (depth, depth_words) = self.software_depth_binding(bindings.depth, scissor)?;
            layers.push(OrderedLayer {
                colors,
                depth,
                depth_words,
            });
        }
        let rows = scissor.top..scissor.bottom;
        let color_count = colors.targets().count();
        let depth_count = usize::from(depth.is_some());
        let mut sources = Vec::with_capacity((color_count + depth_count) * layer_count as usize);
        for (color, depth) in std::iter::once((&*colors, depth)).chain(
            layers
                .iter()
                .map(|layer| (&layer.colors, layer.depth_words.as_ref())),
        ) {
            sources.extend(color.targets().map(|(_, target)| AttachmentSource {
                surface: target.words.0.as_ref(),
                rows: rows.clone(),
                writable: true,
            }));
            sources.extend(depth.map(|depth| AttachmentSource {
                surface: depth.0.as_ref(),
                rows: rows.clone(),
                writable: write_depth,
            }));
        }
        let arena = AttachmentArena::prepare(self, &sources)?;
        let layer_stride = arena
            .bases
            .get(color_count + depth_count)
            .copied()
            .unwrap_or(0);
        let depth_base = if depth_count != 0 {
            arena.bases[color_count]
        } else {
            0
        };
        for ((_, color), base) in colors
            .first
            .iter_mut()
            .chain(&mut colors.rest)
            .zip(&arena.bases)
        {
            color.offset = u64::from(*base) * 4;
        }
        Ok(OrderedAttachments {
            params: [layer_stride, depth_base, arena.shifts[0], arena.shifts[1]],
            arena,
            layers,
        })
    }

    fn software_depth_binding<'a>(
        &mut self,
        depth: Option<&'a Image>,
        scissor: Rect,
    ) -> Result<(Option<native_depth::Depth<'a>>, Option<AttachmentWords>)> {
        if let Some(image) = depth.filter(|image| image.tiled_resource().is_some()) {
            return Ok((
                None,
                Some(AttachmentWords(self.tiled_packed_surface(image, scissor)?)),
            ));
        }
        let native = match depth {
            Some(image) if !self.uses_packed_samples(image) => {
                Some(self.software_native_depth(image)?)
            }
            _ => None,
        };
        let words = match (&native, depth) {
            (Some(native), _) => Some(AttachmentWords(native.packed.clone())),
            (None, Some(image)) => Some(AttachmentWords(self.packed_surface(image)?)),
            _ => None,
        };
        Ok((native, words))
    }

    fn resident_mesh_group_limit(&self, workspace_bytes: u64) -> u32 {
        let limit = self
            .limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size)
            .saturating_sub(INLINE_CONTROL_PAGE_BYTES)
            .min(RESIDENT_MESH_POOL_BYTES);
        (limit / workspace_bytes).min(u64::from(self.limits.max_compute_workgroups_per_dimension))
            as u32
    }

    pub(in crate::webgpu) fn publish_inline_arena(&mut self, pending: Option<Rc<InlineArena>>) {
        if pending.is_some() {
            self.software.draw.inline_arena = pending;
        }
    }

    fn counted_limits(&self) -> wgpu::Limits {
        let mut limits = self.limits.clone();
        // The record stream is live alongside the pixel resources.
        limits.max_storage_buffers_per_shader_stage = limits
            .max_storage_buffers_per_shader_stage
            .saturating_sub(1);
        limits
    }

    pub(in crate::webgpu) fn can_inline_counted(&self, draw: &Draw<'_>) -> bool {
        self.software_inline_mode(draw, &self.counted_limits())
            .is_some()
    }

    pub(in crate::webgpu) fn can_inline_software_indirect(&self, draw: &Draw<'_>) -> bool {
        self.software_inline_mode(draw, &self.limits).is_some()
    }

    pub(in crate::webgpu) fn captured_fragment_fits(&self, draw: &Draw<'_>) -> bool {
        self.pixel_texture_inputs(draw, 1)
            .and_then(|textures| fragment_binding_plan(&self.limits, draw, textures.as_ref(), None))
            .is_ok()
    }

    fn captured_fragment_inputs<'a>(&self, draw: &Draw<'a>) -> Result<Option<typed::Inputs<'a>>> {
        let ordinary = self.pixel_texture_inputs(draw, 1).and_then(|inputs| {
            fragment_binding_plan(&self.limits, draw, inputs.as_ref(), None)?;
            Ok(inputs)
        });
        match ordinary {
            Err(RenderError::Unsupported) => {
                typed::Inputs::for_pixel_fallback(self, draw, 1, 0, |inputs| {
                    fragment_binding_plan(&self.limits, draw, Some(inputs), None).is_ok()
                })
                .map(Some)
            }
            result => result,
        }
    }

    fn software_inline_mode<'a>(
        &self,
        draw: &Draw<'a>,
        limits: &wgpu::Limits,
    ) -> Option<(inline::Mode, Option<typed::Inputs<'a>>)> {
        let select = |inputs: Option<typed::Inputs<'a>>| {
            let mode = self.software_inline_layout(draw, inputs.as_ref(), limits)?;
            Some((mode, inputs))
        };
        match self.pixel_texture_inputs(draw, 1) {
            Ok(inputs) => {
                if let Some(plan) = select(inputs) {
                    return Some(plan);
                }
            }
            Err(RenderError::Unsupported) => {}
            Err(_) => return None,
        }
        let inputs = typed::Inputs::for_pixel_fallback(self, draw, 1, 0, |inputs| {
            self.software_inline_layout(draw, Some(inputs), limits)
                .is_some()
        })
        .ok()?;
        select(Some(inputs))
    }

    fn software_inline_layout(
        &self,
        draw: &Draw<'_>,
        storage_textures: Option<&typed::Inputs<'_>>,
        limits: &wgpu::Limits,
    ) -> Option<inline::Mode> {
        let Some(SoftwareStages { vertex, .. }) = &draw.pipeline.software else {
            return None;
        };
        if draw.raster.fill == FillMode::Points {
            return None;
        }
        let vertex_constant_bytes = inline_vertex_constant_bytes(draw);
        if vertex_constant_bytes
            > self
                .limits
                .max_storage_buffer_binding_size
                .min(self.limits.max_buffer_size)
        {
            return None;
        }
        let fits = |mode: inline::Mode| {
            fragment_binding_plan(limits, draw, storage_textures, Some(mode)).is_ok()
        };
        let indexed = draw.indices.is_some();
        let geometry_constants_fit = || {
            let bytes = inline::geometry_constant_bytes(draw);
            bytes == 0
                || self.limits.max_bindings_per_bind_group
                    > crate::shaders::dxbc::CAPTURE_SRV_ARENA_BINDING
                    && bytes
                        <= self
                            .limits
                            .max_storage_buffer_binding_size
                            .min(self.limits.max_buffer_size)
        };
        let geometry = if let Some(geometry) = draw.geometry.filter(|_| draw.tessellation.is_none())
        {
            let pipeline = geometry.pipeline;
            let vertex = pipeline.resident.as_ref()?.vertex.as_ref();
            let workspace_bytes = if let Some(shader) = pipeline.stage.shader() {
                let adjacency_tail = pipeline.topology
                    == crate::graphics::modern::InputTopology::Adjacency(
                        crate::graphics::modern::Adjacency::TriangleStrip,
                    );
                let bytes = shader.resident_raster_words(
                    indexed || vertex.has_unordered_access(),
                    adjacency_tail,
                ) * 4;
                if self.resident_mesh_group_limit(u64::from(bytes)) == 0
                    || !geometry_constants_fit()
                {
                    return None;
                }
                bytes
            } else {
                0
            };
            if geometry.captures_stream_output()
                && !requires_primitive_order(draw)
                && !self.can_encode_geometry_stream(draw)
            {
                return None;
            }
            Some((vertex, workspace_bytes))
        } else {
            None
        };
        let tessellation = if let Some(tessellation) = draw.tessellation {
            let geometry_bytes = if let Some((geometry, shader)) = draw
                .geometry
                .and_then(|geometry| Some((geometry, geometry.pipeline.stage.shader()?)))
            {
                let pipeline = geometry.pipeline;
                let stream = pipeline.producer_stream()?;
                if (geometry.captures_stream_output()
                    && !requires_primitive_order(draw)
                    && !self.can_encode_geometry_stream(draw))
                    || !shader.supports_composed_raster(pipeline.topology, stream)
                    || !geometry_constants_fit()
                {
                    return None;
                }
                shader.resident_raster_words(false, false) * 4
            } else {
                0
            };
            let domain = &tessellation.pipeline.domain;
            let domain_bytes = if domain.has_unordered_access() {
                crate::webgpu::tessellation::MAX_POINTS * domain.output_register_count() * 16
            } else {
                0
            };
            let pooled = domain.has_unordered_access()
                || geometry_bytes != 0
                || tessellation.pipeline.hull.resident_uses_pool();
            let workspace_bytes = crate::webgpu::tessellation::RESIDENT_MESH_BYTES
                + u64::from(geometry_bytes)
                + u64::from(domain_bytes);
            if pooled && self.resident_mesh_group_limit(workspace_bytes) == 0 {
                return None;
            }
            Some((
                tessellation.pipeline.resident.as_ref()?.vertex.as_ref(),
                pooled,
                geometry_bytes,
                domain_bytes,
            ))
        } else {
            None
        };
        let vertex = match (geometry, tessellation, vertex) {
            (Some((vertex, _)), _, _) | (_, Some((vertex, _, _, _)), _) => vertex,
            (_, None, SoftwareVertex::Guest(vertex)) => vertex,
            _ => return None,
        };
        if !vertex.supports_software_inline_vertex() || !inline::eligible(draw, vertex) {
            return None;
        }
        let mode = |arena| match (geometry, tessellation, arena) {
            (Some((_, workspace_bytes)), _, _) if workspace_bytes != 0 => inline::Mode::Geometry {
                indexed,
                workspace_bytes,
                arena,
            },
            (_, Some((_, pooled, geometry_bytes, domain_bytes)), _) => inline::Mode::Tessellation {
                indexed,
                pooled,
                geometry_bytes,
                domain_bytes,
                arena,
            },
            (_, _, Some(arena)) => inline::Mode::Arena { indexed, arena },
            (_, _, None) => inline::Mode::Direct { indexed },
        };
        let direct = mode(None);
        if fits(direct)
            && inline::direct_buffers_fit(draw, self.limits.max_storage_buffer_binding_size)
        {
            return Some(direct);
        }
        // The resident mesh input is an AS payload with its own byte stride,
        // never a vertex arena. Its parent window already fits one binding.
        if draw.pipeline.software.as_ref()?.mesh.is_some() {
            return None;
        }
        let linear = mode(Some(InlineArenaMode::Buffer));
        let arena = self
            .software_inline_arena_mode(draw, inline::input_layouts(draw), fits(linear))
            .ok()?;
        let mode = mode(Some(arena));
        fits(mode).then_some(mode)
    }

    fn prepare_inline_control_page(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        source: &wgpu::Buffer,
        offset: u64,
        workspace_bytes: u64,
    ) -> (wgpu::Buffer, u64) {
        let page = self.inline_control_page(workspace_bytes);
        let packet_offset = u64::from(primitive_page_header(draw));
        let packet_bytes = u64::from(INLINE_PACKET_BYTES - 4 * u32::from(draw.indices.is_none()));
        encoder.copy_buffer_to_buffer(source, offset, &page, packet_offset, packet_bytes);
        (page, packet_offset)
    }

    fn inline_control_page(&mut self, workspace_bytes: u64) -> wgpu::Buffer {
        let size = INLINE_CONTROL_PAGE_BYTES + workspace_bytes;
        let cache = &mut self.software.draw.inline_control_page;
        if cache.as_ref().is_none_or(|page| page.size() < size) {
            *cache = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D resident raster control"),
                size,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        cache.as_ref().unwrap().clone()
    }

    fn shared_tessellation_work(
        &self,
        draw: &Draw<'_>,
        mode: Option<inline::Mode>,
        scissor: Rect,
        serial: bool,
    ) -> SharedTessellationWork {
        if !matches!(
            mode,
            Some(inline::Mode::Tessellation {
                pooled: true,
                geometry_bytes: 0,
                ..
            })
        ) || draw.geometry.is_some()
            || draw.pipeline.topology != Assembly::Triangles
            || serial
            || draw.pipeline.selects_viewport()
            || draw.raster.fill != FillMode::Solid
            || draw.predicate.is_some()
        {
            return SharedTessellationWork::default();
        }
        let width = scissor.right.saturating_sub(scissor.left);
        let height = scissor.bottom.saturating_sub(scissor.top);
        if width.saturating_mul(height) < 128 * 128 {
            return SharedTessellationWork::default();
        }
        let bins = width
            .div_ceil(RESIDENT_SHARED_BIN_EDGE)
            .saturating_mul(height.div_ceil(RESIDENT_SHARED_BIN_EDGE));
        if bins > self.limits.max_compute_workgroups_per_dimension {
            return SharedTessellationWork::default();
        }
        let Some(tessellation) = draw.tessellation else {
            return SharedTessellationWork::default();
        };
        let clip_planes: u32 = tessellation
            .pipeline
            .domain
            .outputs()
            .iter()
            .filter(|output| output.system_value == SystemValue::ClipDistance)
            .map(|output| output.mask.count_ones())
            .sum();
        let mesh_and_bins = crate::webgpu::tessellation::RESIDENT_MESH_BYTES
            + 16
            + u64::from(crate::webgpu::tessellation::MAX_POINTS)
                * u64::from(tessellation.pipeline.domain.output_register_count())
                * 16
            + u64::from(bins) * u64::from(RESIDENT_SHARED_PRIMITIVES / 8);
        let budget = self
            .limits
            .max_storage_buffer_binding_size
            .min(self.limits.max_buffer_size)
            .saturating_sub(INLINE_CONTROL_PAGE_BYTES)
            .min(RESIDENT_MESH_POOL_BYTES);
        let projected_bytes = mesh_and_bins
            + u64::from(RESIDENT_SHARED_PRIMITIVES)
                * u64::from(PRIMITIVE_BYTES + clip_planes * RASTER_VERTEX_BYTES);
        let bounds_bytes = mesh_and_bins
            + u64::from(crate::webgpu::tessellation::MAX_POINTS) * 16
            + u64::from(RESIDENT_SHARED_PRIMITIVES) * 20;
        let max_patches = u64::from(self.limits.max_compute_workgroups_per_dimension);
        let projected_patches = (budget / projected_bytes).min(max_patches);
        let patches = (budget / bounds_bytes).min(max_patches);
        SharedTessellationWork {
            bytes: (projected_bytes * projected_patches).max(bounds_bytes * patches),
            patches: patches as u32,
            projected_patches: projected_patches as u32,
        }
    }

    pub(in crate::webgpu) fn prefer_binned_direct_tessellation(
        &self,
        draw: &Draw<'_>,
        scissor: Rect,
    ) -> bool {
        let width = scissor.right.saturating_sub(scissor.left);
        let height = scissor.bottom.saturating_sub(scissor.top);
        if draw.indices.is_some()
            || draw.range.start != 0
            || draw.instances.start != 0
            || u64::from(width) * u64::from(height) < 1024 * 1024
        {
            return false;
        }
        let (Some(tessellation), Some(vertices), Some(instances)) = (
            draw.tessellation,
            draw.range.end.checked_sub(draw.range.start),
            draw.instances.end.checked_sub(draw.instances.start),
        ) else {
            return false;
        };
        let Some((mode, inputs)) = self.software_inline_mode(draw, &self.limits) else {
            return false;
        };
        let serial = draw.pipeline.requires_serial_pixel_fences()
            || inputs
                .as_ref()
                .is_some_and(typed::Inputs::uses_ordered_atomics);
        let work = self.shared_tessellation_work(draw, Some(mode), scissor, serial);
        let patches =
            u64::from(vertices / tessellation.pipeline.hull.layout().input_control_points)
                * u64::from(instances);
        patches > u64::from(work.projected_patches) && patches <= u64::from(work.patches)
    }

    pub(in crate::webgpu) fn pin_inline_control_page(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        scissor: Option<Rect>,
        source: &wgpu::Buffer,
        offset: u64,
    ) -> Result<(wgpu::Buffer, u64)> {
        let (mode, inputs) = self
            .software_inline_mode(draw, &self.limits)
            .ok_or(RenderError::Unsupported)?;
        let serial = draw.pipeline.requires_serial_pixel_fences()
            || inputs
                .as_ref()
                .is_some_and(typed::Inputs::uses_ordered_atomics);
        let workspace_bytes = mode.workspace_bytes();
        let shared = scissor.map_or_else(SharedTessellationWork::default, |scissor| {
            self.shared_tessellation_work(draw, Some(mode), scissor, serial)
        });
        let workspace = if workspace_bytes == 0 {
            0
        } else if requires_primitive_order(draw) {
            workspace_bytes
        } else {
            let groups = self.resident_mesh_group_limit(workspace_bytes);
            let [width, height] = scissor
                .filter(|_| draw.pipeline_statistics.is_empty() || draw.raster_enabled)
                .map_or([0; 2], |scissor| {
                    [
                        scissor.right.saturating_sub(scissor.left),
                        scissor.bottom.saturating_sub(scissor.top),
                    ]
                });
            let raster = raster_workgroups(
                width,
                height,
                serial,
                groups,
                resident_tile_width(&self.limits),
            )[0];
            let measure = if draw.pipeline_statistics.is_empty() {
                0
            } else {
                groups.min(64)
            };
            (u64::from(raster.max(measure)) * workspace_bytes)
                .max(4)
                .max(shared.bytes)
        };
        Ok(self.prepare_inline_control_page(encoder, draw, source, offset, workspace))
    }

    pub(in crate::webgpu) fn render_software(
        &mut self,
        draw: &Draw<'_>,
        scissor: Rect,
        scopes: &[BufferMemory],
        captured: Option<(&wgpu::Buffer, &wgpu::Buffer, CapturedPrimitiveIds)>,
        guest_bounds: Option<&wgpu::Buffer>,
        (inline_arguments, output_layer): (Option<InlineArguments<'_>>, [u32; 2]),
    ) -> Result<()> {
        let counted =
            inline_arguments.filter(|a| matches!(a.kind, InlinePacketKind::Counted { .. }));
        let binding_limits = if counted.is_some() {
            self.counted_limits()
        } else {
            self.limits.clone()
        };
        let inline_plan = inline_arguments
            .map(|_| {
                self.software_inline_mode(draw, &binding_limits)
                    .ok_or(RenderError::Unsupported)
            })
            .transpose()?;
        let inline_mode = inline_plan.as_ref().map(|(mode, _)| *mode);
        let first_layer = output_layer[1] == 0;
        let inline_vertex = inline_mode.is_some();
        let ordered_vertices = requires_primitive_order(draw);
        if ordered_vertices && (inline_mode.is_none() || output_layer != [0; 2]) {
            return Err(RenderError::Unsupported);
        }
        let topology = if let Some(geometry) = inline::passthrough_geometry(draw) {
            match geometry.pipeline.topology {
                crate::graphics::modern::InputTopology::Regular(assembly) => assembly,
                crate::graphics::modern::InputTopology::Adjacency(adjacency) => adjacency.raster(),
                crate::graphics::modern::InputTopology::Patch(_) => draw.pipeline.topology,
            }
        } else if ordered_vertices
            && !draw.raster_enabled
            && let Some(tessellation) = draw.tessellation
            && draw.geometry.is_some_and(|geometry| {
                geometry.captures_stream_output() && geometry.pipeline.stage.shader().is_none()
            })
        {
            use crate::shaders::dxbc::TessellationOutput;
            match tessellation.pipeline.hull.layout().output {
                TessellationOutput::Points => Assembly::Points,
                TessellationOutput::Lines => Assembly::Lines,
                TessellationOutput::TrianglesClockwise
                | TessellationOutput::TrianglesCounterClockwise => Assembly::Triangles,
            }
        } else {
            draw.pipeline.topology
        };
        let (corners, strip) = match topology {
            Assembly::Points => (1, false),
            Assembly::Lines => (2, false),
            Assembly::LineStrip => (2, true),
            Assembly::Triangles => (3, false),
            Assembly::TriangleStrip => (3, true),
        };
        if (draw.geometry.is_some() && !inline_vertex) || draw.raster.fill == FillMode::Points {
            return Err(RenderError::Unsupported);
        }
        let mut color_layouts = [None; COLOR_TARGET_SLOTS];
        for (slot, image) in draw.targets.into_iter().enumerate() {
            let Some(image) = image else {
                continue;
            };
            use crate::shaders::dxbc::ComponentType;
            let layout = ColorLayout::select(image.format()).ok_or(RenderError::Unsupported)?;
            let (expected, can_blend) = match layout.kind {
                Kind::Uint => (ComponentType::Uint, false),
                Kind::Sint => (ComponentType::Sint, false),
                _ => (ComponentType::Float, true),
            };
            if draw.pipeline.pixel_target_components()[slot].is_some_and(|kind| kind != expected)
                || !can_blend && draw.color_outputs[slot].blend.is_some()
                || draw.raster.logic_op.is_some() && layout.kind != Kind::Uint
            {
                return Err(RenderError::InvalidCall);
            }
            if image.tiled_resource().is_none()
                && !self.uses_packed_samples(image)
                && !self.can_bridge_color(image)
            {
                return Err(RenderError::Unsupported);
            }
            color_layouts[slot] = Some(layout);
        }
        let first_attachment = draw.attachments().next();
        let samples = first_attachment.map_or(1, Image::sample_count);
        if draw.alpha_to_coverage
            && samples > 1
            && !draw.pipeline.writes_coverage()
            && (draw.pipeline.pixel_target_write_masks()[0] & 8 == 0
                || draw.pipeline.pixel_target_components()[0]
                    != Some(crate::shaders::dxbc::ComponentType::Float))
        {
            return Err(RenderError::Unsupported);
        }
        let vertex_count = if inline_vertex {
            corners
        } else {
            draw.range.end - draw.range.start
        };
        if vertex_count < corners {
            return Ok(());
        }
        let indexed = !inline_vertex && captured.is_none() && draw.indices.is_some();
        let assemble =
            !inline_vertex && captured.is_none() && (indexed || strip || guest_bounds.is_some());
        let units = if indexed {
            vertex_count
        } else if strip {
            vertex_count - corners + 1
        } else {
            vertex_count / corners
        };
        let total = if inline_vertex {
            1
        } else {
            units
                .checked_mul(draw.instances.end - draw.instances.start)
                .ok_or(RenderError::Unsupported)?
        };
        if total == 0 {
            return Ok(());
        }
        if scopes.iter().any(|scope| scope.size() != 4)
            || draw.occlusion_counts.iter().any(|scope| scope.size() != 8)
            || draw
                .pipeline_statistics
                .iter()
                .any(|scope| scope.size() as usize != crate::graphics::PipelineStatistics::SIZE)
        {
            return Err(RenderError::InvalidCall);
        }
        let stages = draw
            .pipeline
            .software
            .as_ref()
            .ok_or(RenderError::Unsupported)?;
        let mut storage_textures = match inline_plan {
            Some((_, inputs)) => inputs,
            None => self.captured_fragment_inputs(draw)?,
        };
        let mut binding_plan = fragment_binding_plan(
            &binding_limits,
            draw,
            storage_textures.as_ref(),
            inline_mode,
        )?;
        let shared_depth = binding_plan.constant_storage.shared_depth;
        let ordered_layers =
            if ordered_vertices && draw.raster_enabled && draw.pipeline.selects_target_layer() {
                draw.render_layers.layer_count().max(1)
            } else {
                1
            };
        let mut colors = self.software_color_bindings(
            draw,
            color_layouts,
            scissor,
            shared_depth,
            ordered_layers == 1,
        )?;
        let (native_depth, depth) = self.software_depth_binding(draw.depth, scissor)?;
        let stencil_write = draw
            .raster
            .stencil
            .into_iter()
            .chain(draw.raster.ccw_stencil)
            .any(StencilState::writes);
        let nonempty_scissor = scissor.left < scissor.right && scissor.top < scissor.bottom;
        let physical_windows = nonempty_scissor
            && colors.tile(scissor, depth.as_ref(), scissor.top).bottom < scissor.bottom;
        let needs_ordered_attachments = ordered_vertices
            && draw.raster_enabled
            && nonempty_scissor
            && (has_color_attachment(draw) || draw.depth.is_some())
            && (ordered_layers > 1 || physical_windows);
        if needs_ordered_attachments {
            if !super::supports_ordered_attachments(self) {
                return Err(RenderError::Unsupported);
            }
            let limit = self.limits.max_storage_textures_per_shader_stage
                - binding_plan
                    .ordered_stream
                    .map_or(0, ordered_stream::Layout::storage_textures);
            if storage_textures
                .as_ref()
                .map_or(0, typed::Inputs::storage_texture_count)
                >= limit
            {
                let mut limits = binding_limits.clone();
                limits.max_storage_textures_per_shader_stage = limits
                    .max_storage_textures_per_shader_stage
                    .checked_sub(1)
                    .ok_or(RenderError::Unsupported)?;
                let inputs = typed::Inputs::for_pixel_fallback(self, draw, 1, 1, |inputs| {
                    fragment_binding_plan(&limits, draw, Some(inputs), inline_mode).is_ok()
                })?;
                binding_plan = fragment_binding_plan(&limits, draw, Some(&inputs), inline_mode)?;
                storage_textures = Some(inputs);
            }
        }
        let FragmentBindings {
            constant_storage,
            buffer_arena,
            packed_uavs,
            ordered_stream,
        } = binding_plan;
        self.realize_pixel_textures(storage_textures.as_ref())?;
        let arena = (buffer_arena[1] != PixelBufferArena::Direct)
            .then(|| {
                self.software_buffer_arena(
                    draw,
                    buffer_arena[1] == PixelBufferArena::Paged,
                    packed_uavs.as_ref(),
                )
            })
            .transpose()?;
        let inline_constant_bytes = inline_mode.map_or(0, |_| inline_vertex_constant_bytes(draw));
        let available = capture_buffers::sampled_limits(
            &self.limits,
            buffer_arena[1] == PixelBufferArena::Paged && !draw.pipeline.buffer_srvs[1].is_empty(),
        );
        let available =
            capture_buffers::sampled_limits(&available, buffer_arena[0] == PixelBufferArena::Paged);
        let available =
            capture_buffers::sampled_limits(&available, buffer_arena[2] == PixelBufferArena::Paged);
        let available =
            capture_buffers::sampled_limits(&available, buffer_arena[3] == PixelBufferArena::Paged);
        let available =
            capture_buffers::sampled_limits(&available, buffer_arena[4] == PixelBufferArena::Paged);
        let available = capture_buffers::sampled_limits(
            &available,
            inline_mode.is_some_and(inline::Mode::paged),
        );
        let sampled = sampled_resources(draw, inline_mode);
        let sampled_atlas = crate::webgpu::modern::textures::software_draw_atlas(
            draw,
            sampled,
            &available,
            self.features,
        );
        let counters = self.prepare_pixel_uavs_in(
            draw,
            arena
                .as_ref()
                .and_then(super::buffers::Arena::counter_binding),
            arena.is_some(),
        )?;
        if arena.is_none() {
            self.prepare_raster_buffer_srvs(draw, 1..2)?;
        }
        let storage_layout = storage_textures.as_ref().map(typed::Inputs::layout);
        let resident_stages = resident_raster_stages(draw, inline_mode);
        let tessellation = draw.tessellation.filter(|_| resident_stages.is_some());
        let geometry = draw.geometry.filter(|_| resident_stages.is_some());
        let ordered_attachments = if needs_ordered_attachments {
            Some(self.ordered_attachments(
                draw,
                color_layouts,
                scissor,
                (&mut colors, depth.as_ref()),
                ordered_layers,
                draw.raster.depth_write || stencil_write,
            )?)
        } else {
            None
        };
        let shared_depth = shared_depth && !needs_ordered_attachments;
        let output_layer = if needs_ordered_attachments {
            [ordered_layers, 0]
        } else {
            output_layer
        };
        let ordered_atomics = storage_layout.is_some_and(|layout| layout.uses_ordered_atomics());
        let serial =
            ordered_vertices || draw.pipeline.requires_serial_pixel_fences() || ordered_atomics;
        let limit_serial_tile = serial && !ordered_vertices;
        // The pre-binned mesh describes one packet. A counted stream can
        // change the input range and base vertex between any two patches.
        let shared = if counted.is_none() {
            self.shared_tessellation_work(draw, inline_mode, scissor, serial)
        } else {
            SharedTessellationWork::default()
        };
        let key = ProgramKey {
            pipeline: Rc::as_ptr(draw.pipeline),
            color_attachment: has_color_attachment(draw),
            depth_attachment: draw.depth.is_some(),
            forced_samples: draw.raster.forced_sample_count,
            custom_positions: draw.raster_regions.sample_positions().is_some(),
            sixteen_samples: samples == 16,
            conservative: draw.raster.conservative
                == crate::graphics::programmable::ConservativeRasterizationMode::On,
            logic: draw.raster.logic_op.is_some(),
            dual_source: draw.uses_dual_source_blend(),
            ordered_vertices,
            ordered_attachments: needs_ordered_attachments,
            ordered_stream,
            storage_layout,
            buffer_arena,
            packed_uavs: packed_uavs.as_ref().map(|plan| plan.layout),
            separate_constants: constant_storage.separate,
            packed_constants: constant_storage.packed.map_or(0, |spill| spill.bindings),
            sampler_biases: [
                if let Some(resident) = resident_stages {
                    SamplerSettings::stage_atlas(
                        resident.vertex.sampled_resources(),
                        crate::graphics::modern::TextureBindings {
                            textures: draw.textures[0],
                            samplers: draw.samplers[0],
                        },
                        sampled_atlas.enabled(),
                    )
                } else {
                    inline_vertex_samples(draw, inline_mode).map_or_else(
                        SamplerSettings::default,
                        |_| {
                            SamplerSettings::draw(
                                draw,
                                ResourceStage::Vertex,
                                sampled_atlas.enabled(),
                            )
                        },
                    )
                },
                SamplerSettings::draw(draw, ResourceStage::Pixel, sampled_atlas.enabled()),
                tessellation.map_or_else(SamplerSettings::default, |tessellation| {
                    SamplerSettings::stage_atlas(
                        tessellation.pipeline.hull.sampled_resources(),
                        tessellation.hull_resources,
                        sampled_atlas.enabled(),
                    )
                }),
                tessellation.map_or_else(SamplerSettings::default, |tessellation| {
                    SamplerSettings::stage_atlas(
                        tessellation.pipeline.domain.sampled_resources(),
                        tessellation.domain_resources,
                        sampled_atlas.enabled(),
                    )
                }),
                geometry.map_or_else(SamplerSettings::default, |geometry| {
                    geometry.pipeline.stage.shader().map_or_else(
                        SamplerSettings::default,
                        |shader| {
                            SamplerSettings::stage_atlas(
                                shader.sampled_resources(),
                                geometry.resources,
                                sampled_atlas.enabled(),
                            )
                        },
                    )
                }),
            ],
            sampled_atlas,
            pipeline_statistics: !draw.pipeline_statistics.is_empty(),
            inline_vertex: inline_mode,
            counted: counted.is_some(),
            addressed: counted.is_some_and(|args| {
                matches!(
                    args.kind,
                    InlinePacketKind::Counted {
                        addressed: true,
                        ..
                    }
                )
            }),
            shared_depth,
            shared_tessellation: shared.patches != 0,
        };
        let state = &mut self.software.draw;
        let program = if let Some((_, program)) = state.programs.get(&key) {
            program.clone()
        } else {
            state
                .programs
                .retain(|_, (owner, _)| owner.strong_count() > 0);
            if state.programs.len() >= 64 {
                state.programs.clear();
            }
            let program = Rc::new(Program::new(&self.device, draw, stages, corners, &key)?);
            state
                .programs
                .insert(key, (Rc::downgrade(draw.pipeline), program.clone()));
            program
        };
        if !inline_vertex && program.capture.is_some() == captured.is_some() {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let fragment_resources = program
            .fragment_resources
            .as_ref()
            .map(|layout| {
                self.software_fragment_resources(
                    draw,
                    (sampled, true),
                    (layout, &program.sampled_bindings),
                    storage_textures.as_ref(),
                    arena.as_ref(),
                    sampled_atlas,
                )
            })
            .transpose()?;
        let statistics_resources = resident_stages
            .map(|resident| resident.producer_samples.resources())
            .or_else(|| inline_vertex_samples(draw, inline_mode))
            .filter(|producer| {
                first_layer && (producer.uses_texture_metadata() || !producer.samplers.is_empty())
            })
            .zip(program.setup.as_ref())
            .map(|(vertex, setup)| {
                self.software_fragment_resources(
                    draw,
                    (vertex, false),
                    (&setup.get_bind_group_layout(1), &program.sampled_bindings),
                    None,
                    None,
                    sampled_atlas.for_subset(vertex.textures),
                )
            })
            .transpose()?;
        let shared_resources = program
            .shared_tessellation
            .as_ref()
            .zip(resident_stages.map(|resident| resident.producer_samples.resources()))
            .filter(|(_, sampled)| sampled.uses_texture_metadata() || !sampled.samplers.is_empty())
            .map(|(build, sampled)| {
                self.software_fragment_resources(
                    draw,
                    (sampled, false),
                    (
                        &build[0].get_bind_group_layout(1),
                        &program.sampled_bindings,
                    ),
                    None,
                    None,
                    sampled_atlas.for_subset(sampled.textures),
                )
            })
            .transpose()?;
        let regions = draw
            .pipeline
            .selects_viewport()
            .then(|| uniform(&self.device, region::words(draw, scissor).as_flattened()));
        let depth_copy_back = depth
            .as_ref()
            .filter(|_| draw.raster.depth_write || stencil_write);
        // The post-stage draw is conservatively sized on the CPU. The kernel
        // uses the produced GPU count and larger pages avoid one workgroup
        // grid over the whole scissor for each 128 possible empty primitives.
        let indexed_list = indexed && !strip;
        let page_length = total.min(if captured.is_some() {
            8192
        } else if indexed_list {
            PAGE_PRIMITIVES * corners
        } else {
            PAGE_PRIMITIVES
        });
        let length = if indexed_list {
            page_length.div_ceil(corners)
        } else {
            page_length
        };
        let assembly = assemble
            .then(|| PrimitiveAssembly::raster(self, draw, guest_bounds, length * corners, corners))
            .transpose()?;
        let output_bytes = program.output_registers * 16;
        let edges = if draw.raster.fill == FillMode::Wireframe && corners == 3 {
            3
        } else {
            1
        };
        let capture_buffers = program
            .capture
            .as_ref()
            .map(|capture| {
                let input = self.geometry_buffer(length * corners, (capture.registers + 1) * 16)?;
                let output = self.geometry_buffer(length * corners, output_bytes)?;
                let input_memory = self.adopt_buffer_memory(input.clone(), input.size() as u32)?;
                let output_memory =
                    self.adopt_buffer_memory(output.clone(), output.size() as u32)?;
                Ok(CaptureBuffers {
                    input,
                    output,
                    input_memory,
                    output_memory,
                })
            })
            .transpose()?;
        let empty_count = self
            .software
            .draw
            .empty_count
            .get_or_insert_with(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D unused software captured count"),
                    size: 4,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                })
            })
            .clone();
        let constants: Vec<_> = draw.constants[0]
            .iter()
            .map(|constant| {
                constant.as_ref().map(|data| match data {
                    BufferData::Host(bytes) => BufferMemory::new(bytes.clone()),
                    BufferData::Device(memory) => memory.clone(),
                })
            })
            .collect();
        let mut pixel_constants: Vec<_> = draw
            .pipeline
            .constant_buffers()
            .iter()
            .filter(|buffer| buffer.stage == ShaderStage::Pixel)
            .map(|buffer| {
                let memory = draw.constants[1]
                    .get(buffer.slot as usize)
                    .and_then(Option::as_ref)
                    .map(|data| match data {
                        BufferData::Host(bytes) => BufferMemory::new(bytes.clone()),
                        BufferData::Device(memory) => memory.clone(),
                    });
                let size = u64::from(buffer.registers) * 16;
                Ok((
                    buffer.binding(),
                    size,
                    self.compute_uniform(memory.as_ref(), size)?,
                ))
            })
            .collect::<Result<_>>()?;
        let height = scissor.bottom - scissor.top;
        let width = scissor.right.saturating_sub(scissor.left);
        let tile = |top| {
            if needs_ordered_attachments
                || ordered_vertices && (!draw.raster_enabled || !nonempty_scissor)
            {
                return scissor;
            }
            let mut tile = colors.tile(scissor, depth.as_ref(), top);
            if limit_serial_tile {
                let rows = (SERIAL_TILE_PIXELS / width.max(1)).max(1);
                tile.bottom = tile.bottom.min(top + rows);
            }
            tile
        };
        let paged = tile(scissor.top).bottom < scissor.bottom;
        if ordered_vertices && paged {
            // Each execution must own all consumers of the producer registers.
            return Err(RenderError::Unsupported);
        }
        let workspace_bytes = inline_mode.map_or(0, inline::Mode::workspace_bytes);
        let mesh_pool = workspace_bytes != 0;
        let pool_groups = if mesh_pool {
            self.resident_mesh_group_limit(workspace_bytes)
        } else {
            0
        };
        let resident_tile = resident_tile_width(&self.limits);
        let workgroups =
            |rows: u32| raster_workgroups(width, rows, serial, pool_groups, resident_tile);
        let measure_mesh = !ordered_vertices
            && matches!(
                inline_mode,
                Some(inline::Mode::Tessellation { .. } | inline::Mode::Geometry { .. })
            )
            && first_layer
            && !draw.pipeline_statistics.is_empty();
        let mesh_measure_groups = if measure_mesh {
            if mesh_pool {
                pool_groups.min(64)
            } else {
                self.limits.max_compute_workgroups_per_dimension.min(64)
            }
        } else {
            0
        };
        let pool_workers = workgroups(height)[0].max(mesh_measure_groups);
        let workspace = if mesh_pool {
            (u64::from(pool_workers) * workspace_bytes)
                .max(4)
                .max(shared.bytes)
        } else {
            0
        };
        let mut guarded = None;
        let mut guarded_tiles = HashMap::new();
        if let Some(predicate) = draw.predicate {
            use crate::webgpu::predication::Arguments;
            let mut guard =
                |groups: [u32; 3]| self.guard_arguments(predicate, Arguments::Direct(&groups));
            if paged {
                let mut top = scissor.top;
                while top < scissor.bottom {
                    let tile = tile(top);
                    let groups = workgroups(tile.bottom - tile.top);
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        guarded_tiles.entry(groups)
                    {
                        entry.insert(guard(groups)?);
                    }
                    top = tile.bottom;
                }
            } else {
                guarded = Some(guard(workgroups(height))?);
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let header_bytes = primitive_page_header(draw);
        let primitive_page = if let Some(arguments) = inline_arguments {
            let page = match arguments.kind {
                InlinePacketKind::Arguments => {
                    self.prepare_inline_control_page(
                        &mut encoder,
                        draw,
                        arguments.buffer,
                        arguments.offset,
                        workspace,
                    )
                    .0
                }
                InlinePacketKind::Counted {
                    addressed: _,
                    count,
                    count_offset,
                    records,
                    stride,
                } => {
                    let page = self.inline_control_page(workspace);
                    let offset = u64::from(header_bytes);
                    let words = if draw.indices.is_some() { 5 } else { 4 };
                    self.queue.write_buffer(
                        &page,
                        offset + 4,
                        bytemuck::cast_slice(&[
                            *records,
                            stride / 4,
                            (arguments.offset / 4) as u32,
                            words,
                        ]),
                    );
                    encoder.copy_buffer_to_buffer(
                        count,
                        u64::from(*count_offset),
                        &page,
                        offset,
                        4,
                    );
                    page
                }
                InlinePacketKind::ControlPage => {
                    if arguments.buffer.size() < INLINE_CONTROL_PAGE_BYTES + workspace {
                        return Err(RenderError::Unsupported);
                    }
                    arguments.buffer.clone()
                }
            };
            if !scopes.is_empty()
                || !draw.occlusion_counts.is_empty()
                || !draw.pipeline_statistics.is_empty()
            {
                encoder.clear_buffer(&page, 0, Some(u64::from(header_bytes)));
            }
            page
        } else {
            self.geometry_buffer(1, header_bytes + length * edges * program.primitive_bytes)?
        };
        let mut pending_arena = None;
        let (mut stream_writes, stage_buffers) = if first_layer
            && !ordered_vertices
            && let Some(arguments) = inline_arguments
            && draw
                .geometry
                .is_some_and(|geometry| geometry.captures_stream_output())
        {
            // The resident raster pass owns the entire draw's pipeline statistics.
            let capture = Draw {
                range: draw.range.clone(),
                instances: draw.instances.clone(),
                raster: draw.raster.clone(),
                pipeline_statistics: &[],
                ..*draw
            };
            self.encode_geometry_stream_packet(
                &mut encoder,
                &capture,
                arguments.buffer,
                arguments.offset,
                &mut pending_arena,
            )?
        } else {
            Default::default()
        };
        let ordered_stream = ordered_stream
            .map(|layout| {
                ordered_stream::Packet::prepare(
                    self,
                    &mut encoder,
                    draw.geometry.unwrap(),
                    layout,
                    &program.draw.get_bind_group_layout(ordered_stream::GROUP),
                )
            })
            .transpose()?;
        let inline = inline_mode
            .map(|mode| {
                inline::DrawBindings::new(
                    self,
                    &mut encoder,
                    draw,
                    (mode, buffer_arena, stage_buffers),
                    &mut pending_arena,
                )
            })
            .transpose()?;
        let vertex_constants = if inline_constant_bytes != 0 {
            let stash = &mut self.software.draw.vertex_constant_arena;
            if stash
                .as_ref()
                .is_none_or(|buffer| buffer.size() < inline_constant_bytes)
            {
                *stash = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D software vertex constant storage"),
                    size: inline_constant_bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let arena = stash.as_ref().unwrap().clone();
            let mut bindings = [None; 14];
            let captured_constants = draw
                .tessellation
                .map(|tessellation| {
                    (
                        &tessellation.pipeline.capture,
                        tessellation.vertex_constants,
                    )
                })
                .or_else(|| {
                    inline::passthrough_geometry(draw)
                        .map(|geometry| (&geometry.pipeline.capture, geometry.vertex_constants))
                });
            if let Some((capture, values)) = captured_constants {
                for constant in capture.constant_buffers() {
                    let slot = constant.slot as usize;
                    let memory = values.get(slot).and_then(Option::as_ref);
                    bindings[slot] = Some((memory, u64::from(constant.registers) * 16));
                }
            } else {
                for constant in draw
                    .pipeline
                    .constant_buffers()
                    .iter()
                    .filter(|constant| constant.stage == ShaderStage::Vertex)
                {
                    let slot = constant.slot as usize;
                    let memory = constants.get(slot).and_then(Option::as_ref);
                    bindings[slot] = Some((memory, u64::from(constant.registers) * 16));
                }
            }
            let mut offset = 0;
            for (memory, size) in bindings.into_iter().flatten() {
                let source = self.compute_uniform(memory, size)?;
                encoder.copy_buffer_to_buffer(&source, 0, &arena, offset, size);
                offset += size;
            }
            debug_assert_eq!(offset, inline_constant_bytes);
            Some((
                SOFTWARE_VERTEX_CONSTANTS_BINDING,
                inline_constant_bytes,
                arena,
            ))
        } else {
            None
        };
        let stage_constants = if let Some(tessellation) = draw
            .tessellation
            .filter(|_| matches!(inline_mode, Some(inline::Mode::Tessellation { .. })))
        {
            let bytes = resident_constant_bytes(tessellation);
            if bytes != 0 {
                let cached = &mut self.software.draw.resident_constant_arena;
                if cached.as_ref().is_none_or(|buffer| buffer.size() < bytes) {
                    *cached = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D resident tessellation constants"),
                        size: bytes,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
                }
                let buffer = cached.as_ref().unwrap().clone();
                let mut offset = 0;
                for (size, memory) in resident_constant_inputs(tessellation) {
                    let source = self.compute_uniform(memory, size)?;
                    encoder.copy_buffer_to_buffer(&source, 0, &buffer, offset, size);
                    offset += size;
                }
                Some((RESIDENT_TESSELLATION_CONSTANTS_BINDING, bytes, buffer))
            } else {
                None
            }
        } else {
            None
        };
        let inline_constants = [vertex_constants, stage_constants];
        if let Some(spill) = constant_storage.packed {
            let arena = &mut self.software.draw.constant_arena;
            if arena
                .as_ref()
                .is_none_or(|buffer| buffer.size() < spill.bytes)
            {
                *arena = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D software pixel constant storage"),
                    size: spill.bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let buffer = arena.as_ref().unwrap();
            let mut offset = 0;
            pixel_constants.sort_unstable_by_key(|&(slot, _, _)| slot);
            for (_, size, source) in
                pixel_constants.extract_if(.., |(slot, _, _)| spill.bindings & (1 << *slot) != 0)
            {
                encoder.copy_buffer_to_buffer(&source, 0, buffer, offset, size);
                offset += size;
            }
            debug_assert_eq!(offset, spill.bytes);
            pixel_constants.push((SOFTWARE_CONSTANT_ARENA_BINDING, spill.bytes, buffer.clone()));
        }
        pixel_constants.extend(inline_constants.iter().flatten().cloned());
        if let Some(arena) = &arena {
            arena.transfer(&mut encoder, true);
        }
        if let Some(counters) = &counters {
            counters.transfer(&mut encoder, true);
        }
        let typed = fragment_resources
            .as_ref()
            .and_then(|resources| resources.typed.as_ref());
        if let Some(typed) = typed {
            typed.copy_in_ordered(&mut encoder, self);
        }
        let mut tile_transfers = super::tiled_attachment::AttachmentTransfers::new(scissor);
        let depth_writes = draw.raster.depth_write || stencil_write;
        for (_, color) in colors.targets() {
            tile_transfers.add(color.image, &color.words.0, true);
        }
        if let (Some(image), Some(depth)) = (draw.depth, &depth) {
            tile_transfers.add(image, &depth.0, depth_writes);
        }
        if let Some(ordered) = &ordered_attachments {
            for (index, layer) in ordered.layers.iter().enumerate() {
                for (_, color) in layer.colors.targets() {
                    tile_transfers.add(color.image, &color.words.0, true);
                }
                let depth_image = draw.render_layers.select(index as u32 + 1).depth;
                if let (Some(image), Some(depth)) = (depth_image, &layer.depth_words) {
                    tile_transfers.add(image, &depth.0, depth_writes);
                }
            }
        }
        tile_transfers.gather(self, &mut encoder)?;
        colors.read(&mut self.software.native, &self.device, &mut encoder);
        if let Some(native) = &native_depth {
            native.read(&mut self.software.native_depth, &self.device, &mut encoder);
        }
        if let Some(ordered) = &ordered_attachments {
            for layer in &ordered.layers {
                layer
                    .colors
                    .read(&mut self.software.native, &self.device, &mut encoder);
                if let Some(depth) = &layer.depth {
                    depth.read(&mut self.software.native_depth, &self.device, &mut encoder);
                }
            }
            ordered.arena.transfer(&mut encoder, true);
        } else if !paged {
            colors.stage_rows(&mut encoder, depth.as_ref(), scissor, true);
        }
        let mut first = 0;
        while first < total {
            let first_on_instance = first % units;
            let mut page_units = (total - first).min(page_length);
            if assemble {
                page_units = page_units.min(units - first_on_instance);
            }
            let primitives_on_page = if indexed_list {
                page_units.div_ceil(corners)
            } else {
                page_units
            };
            let assembled_count;
            let (output, vertex_count, first_captured) = if inline.is_some() {
                (&empty_count, &empty_count, 0)
            } else if let Some((output, vertex_count, _)) = captured {
                (output, vertex_count, first)
            } else {
                let capture = program.capture.as_ref().unwrap();
                let buffers = capture_buffers.as_ref().unwrap();
                let vertices = primitives_on_page * corners;
                let expanded;
                let (input, capture_start, vertex_count) = if let Some(assembly) = &assembly {
                    assembled_count = assembly.encode(
                        self,
                        &mut encoder,
                        draw,
                        &Page {
                            count: page_units,
                            first_primitive: first_on_instance,
                            first_instance: 0,
                            primitives_per_instance: units,
                        },
                    );
                    let instance = draw.instances.start + first / units;
                    expanded = Draw {
                        instances: instance..instance + 1,
                        ..assembly.draw(draw, vertices)
                    };
                    (&expanded, 0, &assembled_count)
                } else {
                    (draw, first, &empty_count)
                };
                self.assemble_raster_vertices(
                    &mut encoder,
                    input,
                    capture.registers,
                    corners,
                    [primitives_on_page, capture_start],
                    &buffers.input,
                )?;
                let view = |buffer: &BufferMemory, bytes| {
                    Some(StorageView {
                        counter: None,
                        components: Default::default(),
                        typed_format: None,
                        buffer: buffer.clone(),
                        offset: 0,
                        size: vertices * bytes,
                    })
                };
                let input = [view(&buffers.input_memory, (capture.registers + 1) * 16)];
                let shader_resources = crate::webgpu::compute::capture_inputs(
                    &capture.shader,
                    draw.buffer_srvs[0],
                    &input,
                );
                self.prepare_compute(
                    raster_samples(draw),
                    &Dispatch {
                        pipeline_statistics: &[],
                        textures: draw.textures[0],
                        samplers: draw.samplers[0],
                        predicate: None,
                        shader: &capture.shader,
                        groups: DispatchGroups::Direct([vertices.div_ceil(64), 1, 1]),
                        constants: &constants,
                        shader_resources: &shader_resources,
                        unordered_access: &[view(&buffers.output_memory, output_bytes)],
                        storage_textures: &[],
                    },
                )?
                .encode(&mut encoder);
                (&buffers.output, vertex_count, 0)
            };
            let setup_groups = if counted.is_some() {
                1
            } else if measure_mesh {
                mesh_measure_groups
            } else {
                primitives_on_page.div_ceil(64)
            };
            let guarded_setup = if first_layer
                && !draw.pipeline_statistics.is_empty()
                && let Some(predicate) = draw.predicate
            {
                Some(self.guard_arguments(
                    predicate,
                    crate::webgpu::predication::Arguments::Direct(&[setup_groups, 1, 1]),
                )?)
            } else {
                None
            };
            let configuration = |tile: Rect| {
                let rows = [
                    if needs_ordered_attachments {
                        scissor.top
                    } else {
                        colors.binding(tile.top).map_or(0, |(_, row)| row)
                    },
                    if shared_depth || needs_ordered_attachments {
                        tile.top
                    } else {
                        depth.as_ref().map_or(0, |depth| depth.at(tile.top).1)
                    },
                    scissor.top,
                    scissor.bottom,
                ];
                let [primitive_base, primitive_source] = if let Some((_, _, ids)) = captured {
                    [0, ids as u32]
                } else if assemble {
                    [0, CapturedPrimitiveIds::Sequential as u32]
                } else {
                    [first % units, 0]
                };
                uniform(
                    &self.device,
                    &params(
                        draw,
                        tile,
                        first_attachment,
                        &program,
                        !scopes.is_empty() || !draw.occlusion_counts.is_empty(),
                        [
                            if shared.patches != 0 {
                                shared.patches
                            } else {
                                primitives_on_page
                            },
                            if shared.patches != 0 {
                                shared.projected_patches
                            } else {
                                first_captured
                            },
                            u32::from(captured.is_some() || assemble),
                            primitive_base,
                            primitive_source,
                            units,
                        ],
                        (
                            &colors,
                            rows,
                            output_layer,
                            ordered_attachments.as_ref().map(|ordered| ordered.params),
                        ),
                    ),
                )
            };
            let config = configuration(scissor);
            if let Some(setup) = program
                .setup
                .as_ref()
                .filter(|_| !inline_vertex || first_layer)
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                let buffers = [
                    (1, &primitive_page),
                    (4, &config),
                    (0, output),
                    (6, vertex_count),
                ];
                bind(
                    &self.device,
                    &mut pass,
                    setup,
                    buffers[..if inline_vertex { 2 } else { buffers.len() }]
                        .iter()
                        .copied()
                        .chain(counted.map(|args| (6, args.buffer))),
                    inline_constants.iter().flatten(),
                    regions.as_ref(),
                    (inline.as_ref(), None),
                );
                if let Some(resources) = &statistics_resources {
                    pass.set_bind_group(1, &resources.group, &[]);
                }
                if let Some(indirect) = &guarded_setup {
                    pass.dispatch_workgroups_indirect(indirect, 0);
                } else {
                    pass.dispatch_workgroups(setup_groups, 1, 1);
                }
            }
            let mut top = scissor.top;
            let mut run_frontend = ordered_vertices && top == scissor.bottom;
            while top < scissor.bottom || run_frontend {
                let tile = tile(top);
                let color_words = colors.binding(top).map(|(words, _)| words);
                let depth_words = depth
                    .as_ref()
                    .filter(|_| !shared_depth)
                    .map(|depth| depth.at(top).0);
                let tile_config = paged.then(|| {
                    colors.stage_rows(&mut encoder, depth.as_ref(), tile, true);
                    configuration(tile)
                });
                let config = tile_config.as_ref().unwrap_or(&config);
                if let Some([mesh, bounds, bins]) = &program.shared_tessellation {
                    let screen_bins = width.div_ceil(RESIDENT_SHARED_BIN_EDGE)
                        * (tile.bottom - tile.top).div_ceil(RESIDENT_SHARED_BIN_EDGE);
                    for (phase, pipeline, x, y, z) in [
                        (0, mesh, shared.patches, 1, 1),
                        (
                            1,
                            bounds,
                            RESIDENT_SHARED_PRIMITIVES.div_ceil(64),
                            shared.patches,
                            1,
                        ),
                        (
                            2,
                            bins,
                            RESIDENT_SHARED_PRIMITIVES.div_ceil(32 * 64),
                            screen_bins,
                            shared.patches,
                        ),
                    ] {
                        let mut pass = encoder.begin_compute_pass(&Default::default());
                        bind(
                            &self.device,
                            &mut pass,
                            pipeline,
                            [(1, &primitive_page), (4, config)].into_iter(),
                            inline_constants.iter().flatten().filter(|_| phase == 0),
                            None,
                            (inline.as_ref().filter(|_| phase == 0), None),
                        );
                        if phase == 0
                            && let Some(resources) = &shared_resources
                        {
                            pass.set_bind_group(1, &resources.group, &[]);
                        }
                        pass.dispatch_workgroups(x, y, z);
                    }
                }
                let mut pass = encoder.begin_compute_pass(&Default::default());
                let buffers = [
                    (1, Some(&primitive_page)),
                    (2, color_words.filter(|_| !needs_ordered_attachments)),
                    (3, depth_words.filter(|_| !needs_ordered_attachments)),
                    (4, Some(config)),
                    (0, (!inline_vertex).then_some(output)),
                    (6, counted.map(|args| args.buffer)),
                ]
                .into_iter()
                .filter_map(|(binding, buffer)| Some((binding, buffer?)));
                bind(
                    &self.device,
                    &mut pass,
                    &program.draw,
                    buffers,
                    pixel_constants.iter(),
                    regions.as_ref(),
                    (
                        inline.as_ref(),
                        ordered_attachments
                            .as_ref()
                            .map(|ordered| &ordered.arena.view),
                    ),
                );
                if let Some(resources) = &fragment_resources {
                    pass.set_bind_group(1, &resources.group, &[]);
                }
                if let Some(packet) = &ordered_stream {
                    packet.bind(&mut pass);
                }
                let [x, y, z] = workgroups(tile.bottom - tile.top);
                let indirect = guarded.as_ref().or_else(|| guarded_tiles.get(&[x, y, z]));
                if let Some(indirect) = indirect {
                    pass.dispatch_workgroups_indirect(indirect, 0);
                } else {
                    pass.dispatch_workgroups(x, y, z);
                }
                drop(pass);
                if paged {
                    colors.stage_rows(&mut encoder, depth_copy_back, tile, false);
                }
                top = tile.bottom;
                run_frontend = false;
            }
            first += page_units;
        }
        if let Some(ordered) = &ordered_attachments {
            ordered.arena.transfer(&mut encoder, false);
            for layer in &ordered.layers {
                layer
                    .colors
                    .write(&mut self.software.native, &self.device, &mut encoder);
                if let Some(depth) = &layer.depth {
                    depth.write(
                        &mut self.software.native_depth,
                        &self.device,
                        &mut encoder,
                        draw.raster.depth_write,
                        stencil_write,
                    );
                }
            }
        } else if !paged {
            colors.stage_rows(&mut encoder, depth_copy_back, scissor, false);
        }
        colors.write(&mut self.software.native, &self.device, &mut encoder);
        if let Some(native) = &native_depth {
            native.write(
                &mut self.software.native_depth,
                &self.device,
                &mut encoder,
                draw.raster.depth_write,
                stencil_write,
            );
        }
        for (pending, counted) in [(scopes, false), (draw.occlusion_counts, true)] {
            for scope in pending {
                let result = self.realize_buffer_memory(scope)?;
                let state = &mut self.software.draw;
                let (pipeline, entry) = if counted {
                    (&mut state.count_reduction, "reduce_counted")
                } else {
                    (&mut state.predicate_reduction, "reduce_predicate")
                };
                let pipeline = pipeline.get_or_insert_with(|| {
                    kernel(
                        &self.device,
                        "Direct3D software occlusion",
                        include_str!("reduce.wgsl"),
                        entry,
                    )
                });
                encode(
                    &mut encoder,
                    &self.device,
                    pipeline,
                    &[&primitive_page, &result],
                    [1, 1],
                    None,
                );
            }
        }
        for scope in draw.pipeline_statistics {
            let result = self.realize_buffer_memory(scope)?;
            let pipeline = self
                .software
                .draw
                .statistics_reduction
                .get_or_insert_with(|| {
                    kernel(
                        &self.device,
                        "Direct3D software raster pipeline statistics",
                        include_str!("reduce.wgsl"),
                        "reduce_pipeline_statistics",
                    )
                });
            encode(
                &mut encoder,
                &self.device,
                pipeline,
                &[&primitive_page, &result],
                [1, 1],
                None,
            );
        }
        if let Some(packet) = ordered_stream {
            packet.finish(self, &mut encoder, &mut stream_writes)?;
        }
        if let Some(counters) = &counters {
            counters.transfer(&mut encoder, false);
        }
        if let Some(arena) = &arena {
            arena.transfer(&mut encoder, false);
        }
        if let Some(typed) = typed {
            typed.copy_out(&mut encoder);
        }
        tile_transfers.scatter(self, &mut encoder, draw.predicate)?;
        self.queue.submit([encoder.finish()]);
        tile_transfers.publish(self);
        self.publish_inline_arena(pending_arena);
        for memory in stream_writes {
            self.mark_buffer_memory_written(&memory);
        }
        self.mark_pixel_uavs(draw);
        if let Some(arena) = &arena {
            arena.mark_sparse_written(self);
        }
        self.mark_pixel_textures(draw);
        if let Some(typed) = typed {
            typed.publish_ordered_layers(self);
        }
        for scope in scopes
            .iter()
            .chain(draw.occlusion_counts)
            .chain(draw.pipeline_statistics)
        {
            self.mark_buffer_memory_written(scope);
        }
        if let Some(capture) = &program.capture {
            self.release_compute_bindings(&capture.shader);
        }
        let written_colors = colors.targets().map(|(_, target)| target.image);
        for image in written_colors.chain(draw.depth) {
            if image.tiled_resource().is_some() || self.uses_packed_samples(image) {
                image.mark_gpu_write();
            } else {
                self.mark(image);
            }
        }
        self.stats.batches += 1;
        self.stats.draws += 1;
        Ok(())
    }
}

fn bind<'a>(
    device: &wgpu::Device,
    pass: &mut wgpu::ComputePass<'_>,
    pipeline: &wgpu::ComputePipeline,
    buffers: impl Iterator<Item = (u32, &'a wgpu::Buffer)>,
    constants: impl Iterator<Item = &'a (u32, u64, wgpu::Buffer)>,
    regions: Option<&wgpu::Buffer>,
    (inline, attachments): (Option<&inline::DrawBindings>, Option<&wgpu::TextureView>),
) {
    let mut entries = Vec::with_capacity(buffers.size_hint().1.unwrap_or(0));
    entries.extend(buffers.map(|(binding, buffer)| wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }));
    if let Some(regions) = regions {
        entries.push(wgpu::BindGroupEntry {
            binding: region::BINDING,
            resource: regions.as_entire_binding(),
        });
    }
    if let Some(inline) = inline {
        inline.append(&mut entries);
    }
    if let Some(attachments) = attachments {
        entries.push(wgpu::BindGroupEntry {
            binding: ORDERED_ATTACHMENT_BINDING,
            resource: wgpu::BindingResource::TextureView(attachments),
        });
    }
    entries.extend(
        constants.map(|&(binding, size, ref buffer)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: 0,
                size: wgpu::BufferSize::new(size),
            }),
        }),
    );
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Direct3D software raster draw"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &group, &[]);
}

fn params(
    draw: &Draw<'_>,
    scissor: Rect,
    attachment: Option<&Image>,
    program: &Program,
    count: bool,
    [
        primitives,
        first,
        bounded,
        primitive_base,
        primitive_source,
        primitives_per_instance,
    ]: [u32; 6],
    (colors, rows, output_layer, ordered_attachment): (
        &ColorBindings<'_>,
        [u32; 4],
        [u32; 2],
        Option<[u32; 4]>,
    ),
) -> Vec<u32> {
    let samples = attachment.map_or(1, Image::sample_count);
    let uav_only = attachment.is_none()
        && (draw.pixel_uavs.iter().any(Option::is_some)
            || draw.pixel_storage_textures.iter().any(Option::is_some));
    let count = count && (!uav_only || draw.raster.sample_mask & 1 != 0);
    let viewport = draw.viewport;
    let depth_format = draw
        .depth
        .and_then(|image| depth_kind(image.format()))
        .unwrap_or(0);
    let stencil = |state: Option<StencilState>| {
        state.map_or([0; 8], |state| {
            [
                1,
                state.test as u32,
                draw.stencil_reference,
                u32::from(state.read_mask),
                u32::from(state.write_mask),
                state.fail as u32,
                state.depth_fail as u32,
                state.pass as u32,
            ]
        })
    };
    let positions = draw.raster_regions.sample_positions();
    let extra = 4 * (usize::from(positions.is_some()) + usize::from(ordered_attachment.is_some()));
    let mut words = Vec::with_capacity(60 + 16 * program.color_slots + extra);
    words.extend(
        [
            viewport.x,
            viewport.y,
            viewport.width,
            viewport.height,
            viewport.near,
            viewport.far,
            draw.depth
                .map_or(1., |image| depth_words(image.format()) as f32),
            draw.depth_bias_slope,
        ]
        .map(f32::to_bits),
    );
    words.extend([scissor.left, scissor.top, scissor.right, scissor.bottom]);
    words.extend([
        primitives,
        program.output_registers,
        program.position,
        samples,
    ]);
    words.extend([
        attachment.map_or(0, Image::width),
        match draw.raster.cull {
            Cull::None => 0,
            Cull::Clockwise => 1,
            Cull::CounterClockwise => 2,
        },
        if uav_only { 1 } else { draw.raster.sample_mask },
        u32::from(count),
    ]);
    words.extend([
        depth_format,
        draw.raster.depth_test as u32,
        u32::from(draw.raster.depth_write),
        u32::from(draw.pipeline.writes_depth())
            | (u32::from(draw.pipeline.forces_early_depth_stencil()) << 1),
    ]);
    words.extend(stencil(draw.raster.stencil));
    words.extend(stencil(draw.raster.ccw_stencil.or(draw.raster.stencil)));
    words.extend(draw.blend_constant.map(f32::to_bits));
    words.extend([
        first,
        bounded,
        draw.raster.depth_bias as u32,
        draw.depth_bias_clamp.to_bits(),
    ]);
    words.extend([
        u32::from(draw.depth_clip_enable),
        u32::from(draw.front_counter_clockwise),
        draw.line_rasterization as u32 | (u32::from(draw.raster.fill == FillMode::Wireframe) << 2),
        u32::from(draw.alpha_to_coverage && samples > 1 && !draw.pipeline.writes_coverage())
            | (u32::from(draw.sample_pattern == crate::graphics::modern::SamplePattern::Center)
                << 1)
            | (u32::from(draw.raster_enabled) << 2)
            | (u32::from(positions.is_some_and(|p| p.pixel_count() == 4)) << 3),
    ]);
    words.extend([
        primitive_base,
        primitive_source,
        primitives_per_instance,
        (output_layer[0] << 16) | output_layer[1],
    ]);
    if let Some(positions) = positions {
        words.extend(positions.packed());
    }
    colors.append_params(&mut words, draw, program.color_slots, rows);
    words.extend(ordered_attachment.into_iter().flatten());
    words
}
