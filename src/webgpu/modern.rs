mod buffer_target;
mod demand;
mod draw_ids;
mod input;
mod occlusion;
mod pipeline;
mod srv;
pub(super) mod textures;
mod uav;
pub(in crate::webgpu) mod uniforms;

pub(super) use input::guest_streams;
pub(super) use input::pull::{InlineArena, RawMode as InlineArenaMode};

use super::{
    Renderer, Resident, Result,
    compute::typed,
    image,
    software::{InlineArguments, InlinePacketKind},
};
use crate::graphics::{
    Image, PixelFormat, Rect, RenderError,
    modern::{
        BufferData, BufferMemory, COLOR_TARGET_SLOTS, Draw, Pipeline, SamplePattern, Viewport,
        WeakBufferMemory,
    },
    programmable::{Assembly, FillMode, IndexWidth},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    rc::{Rc, Weak},
};
use wgpu::util::DeviceExt;

// WebGPU budgets BGRA8 render targets at eight bytes per sample.
pub(super) const COLOR_ATTACHMENT_COST: u32 = 8;

#[derive(Default)]
pub(super) struct State {
    pipelines: HashMap<pipeline::Key, pipeline::Cached>,
    pass: Option<Pass>,
    commands: Vec<Command>,
    recent: [Option<Rc<Bindings>>; 2],
    scanned: input::IndexBounds,
    packed: input::pack::Cache,
    pull: input::pull::State,
    uniforms: uniforms::Cache,
    draw_ids: draw_ids::Cache,
    demand: demand::State,
    indirect_packets: [Option<CachedIndirect<Rc<[u8]>>>; 4],
    indirect_gpu: [Option<CachedIndirect<IndirectGpuPacket>>; 4],
    draw_auto: Option<wgpu::ComputePipeline>,
    tiled_buffer_target_scratch: Option<BufferMemory>,
    index_remap_layout: Option<wgpu::BindGroupLayout>,
    texture_cache: textures::Cache,
    occlusion: occlusion::State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IndirectPacketKey {
    buffer: u64,
    revision: u64,
    offset: u32,
    size: u32,
}

impl IndirectPacketKey {
    fn new(buffer: &BufferMemory, range: &Range<u32>) -> Self {
        Self {
            buffer: buffer.id(),
            revision: buffer.revision(),
            offset: range.start,
            size: range.end - range.start,
        }
    }
}

struct CachedIndirect<T> {
    key: IndirectPacketKey,
    value: T,
}

#[derive(Clone)]
struct IndirectGpuPacket {
    ids: Rc<draw_ids::Binding>,
    arguments: Option<wgpu::Buffer>,
    lookup_indices: bool,
    remap_instance: bool,
}

struct ColorAttachment {
    id: u64,
    resident: Rc<Resident>,
    clear: Option<wgpu::Color>,
}

struct Pass {
    colors: [Option<ColorAttachment>; COLOR_TARGET_SLOTS],
    depth: Option<(u64, Rc<Resident>)>,
    sampled: HashSet<u64>,
}

impl Pass {
    fn matches(&self, draw: &Draw<'_>) -> bool {
        let current = |id, resident: &Resident, image: &Image| {
            id == image.id()
                && resident.revision.get() == image.revision()
                && resident.owner.same_interpretation(image)
        };
        self.colors
            .iter()
            .zip(draw.targets)
            .all(|(previous, image)| match (previous, image) {
                (None, None) => true,
                (Some(previous), Some(image)) => current(previous.id, &previous.resident, image),
                _ => false,
            })
            && match (&self.depth, draw.depth) {
                (None, None) => true,
                (Some((id, resident)), Some(image)) => current(*id, resident, image),
                _ => false,
            }
    }
}

struct Binding {
    source: Source,
    offset: u32,
    buffer: wgpu::Buffer,
}

enum Source {
    Host(Weak<[u8]>),
    Device(u64, WeakBufferMemory),
}

impl Binding {
    fn matches(&self, data: &BufferData, offset: u32) -> bool {
        self.offset == offset
            && match (&self.source, data) {
                (Source::Host(old), BufferData::Host(bytes)) => {
                    std::ptr::addr_eq(old.as_ptr(), Rc::as_ptr(bytes))
                }
                (Source::Device(id, _), BufferData::Device(memory)) => *id == memory.id(),
                _ => false,
            }
    }

    fn live(&self) -> bool {
        match &self.source {
            Source::Host(source) => source.strong_count() != 0,
            Source::Device(_, source) => source.is_live(),
        }
    }

    fn slice(&self) -> wgpu::BufferSlice<'_> {
        self.buffer.slice(u64::from(self.offset)..)
    }
}

struct Bindings {
    key: pipeline::Key,
    owner: Weak<Pipeline>,
    pipeline: wgpu::RenderPipeline,
    streams: Vec<Binding>,
    index: Option<(Binding, IndexWidth)>,
    uniforms: Option<Rc<uniforms::Bindings>>,
    textures: Option<Rc<textures::Bindings>>,
    pulled: Option<wgpu::BindGroup>,
    pulled_indices: Option<wgpu::BindGroup>,
    raw_inputs: Option<input::pull::RawInputs>,
}

impl Bindings {
    fn matches(
        &self,
        key: &pipeline::Key,
        draw: &Draw<'_>,
        original_ids: Option<&input::pack::OriginalIds>,
        storage_textures: Option<&typed::Inputs<'_>>,
    ) -> bool {
        &self.key == key
            && (!key.pulled || self.pulled_indices.as_ref() == original_ids.map(|ids| &ids.group))
            && self
                .raw_inputs
                .as_ref()
                .is_none_or(|inputs| inputs.matches(draw))
            && self
                .streams
                .iter()
                .zip(&draw.pipeline.inputs)
                .all(|(bound, input)| {
                    let stream = draw.streams[input.slot as usize].as_ref().unwrap();
                    bound.matches(&stream.data, stream.byte_offset)
                })
            && (key.raw_pull.is_some_and(|pull| pull.index_arity != 0)
                || match (&self.index, draw.indices) {
                    (None, None) => true,
                    (Some((bound, width)), Some(index)) => {
                        *width == index.format && bound.matches(&index.data, index.byte_offset)
                    }
                    _ => false,
                })
            && self
                .uniforms
                .as_ref()
                .is_none_or(|uniforms| uniforms.matches(draw))
            && self
                .textures
                .as_ref()
                .is_none_or(|textures| textures.matches(draw, storage_textures))
    }
}

#[derive(Clone)]
pub(super) struct IndirectRaster {
    buffer: wgpu::Buffer,
    offset: u64,
    ids: Option<Rc<draw_ids::Binding>>,
    bounds_geometry: bool,
    captured: Option<wgpu::Buffer>,
    primitive_ids: CapturedPrimitiveIds,
    raw_pull: Option<RawPull>,
    demand_vertex: Option<demand::Vertex>,
    inline_software: Option<InlinePacketKind>,
    output_layer: [u32; 2],
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct RawPull {
    mode: input::pull::RawMode,
    index_arity: u32,
    remap_instance: bool,
}

enum IndirectRoute {
    Gpu(Option<RawPull>),
    InlineSoftware,
    Cpu,
}

#[derive(Clone, Copy, Default)]
#[repr(u32)]
pub(super) enum CapturedPrimitiveIds {
    Sequential = 1,
    Tessellation = 2,
    #[default]
    Geometry = 3,
}

impl IndirectRaster {
    pub(super) fn captured(
        buffer: &wgpu::Buffer,
        captured: &wgpu::Buffer,
        primitive_ids: CapturedPrimitiveIds,
    ) -> Self {
        Self {
            buffer: buffer.clone(),
            offset: 0,
            ids: None,
            bounds_geometry: false,
            captured: Some(captured.clone()),
            primitive_ids,
            raw_pull: None,
            demand_vertex: None,
            inline_software: None,
            output_layer: [0; 2],
        }
    }
}

struct Command {
    bindings: Rc<Bindings>,
    viewport: Viewport,
    range: Range<u32>,
    indirect: Option<IndirectRaster>,
    base_vertex: i32,
    instances: Range<u32>,
    ids: Option<Rc<draw_ids::Binding>>,
    scissor: Rect,
    stencil: u32,
    blend: Option<wgpu::Color>,
    occlusion_run: Option<u32>,
    index_remap: Option<wgpu::BindGroup>,
}

impl State {
    pub(super) fn pending_use(&self, image: u64) -> bool {
        self.pass.as_ref().is_some_and(|pass| {
            pass.colors.iter().flatten().any(|color| color.id == image)
                || pass.depth.as_ref().is_some_and(|(id, _)| *id == image)
                || pass.sampled.contains(&image)
        })
    }

    pub(super) fn prune_textures(&mut self, keep: impl Fn(u64) -> bool) {
        self.texture_cache
            .retain(|textures| textures.images().all(&keep));
        for recent in &mut self.recent {
            if recent
                .as_ref()
                .and_then(|entry| entry.textures.as_ref())
                .is_some_and(|textures| !textures.images().all(&keep))
            {
                *recent = None;
            }
        }
    }

    pub(super) fn cached_pipelines(&self) -> usize {
        self.pipelines.len()
    }

    pub(super) fn evict_uniform_buffer(&mut self, memory: &BufferMemory, buffer: &wgpu::Buffer) {
        self.uniforms.evict_ranged_buffer(buffer);
        self.retain_uniform_bindings(|bindings| !bindings.references_buffer(memory));
    }

    pub(super) fn prune_ranged_uniform_bindings(&mut self) {
        self.uniforms.prune_ranged_bindings();
    }

    pub(super) fn trim_buffer_target_scratch(&mut self) {
        self.tiled_buffer_target_scratch = None;
    }

    pub(super) fn trim_uniform_bindings(&mut self) {
        self.uniforms.clear_ranged_bindings();
        self.retain_uniform_bindings(|_| false);
    }

    fn retain_uniform_bindings(&mut self, keep: impl Fn(&uniforms::Bindings) -> bool) {
        self.uniforms.retain_recent_bindings(&keep);
        for recent in &mut self.recent {
            if recent
                .as_ref()
                .and_then(|bindings| bindings.uniforms.as_ref())
                .is_some_and(|bindings| !keep(bindings))
            {
                *recent = None;
            }
        }
    }

    pub(super) fn prune_bindings(&mut self) {
        self.texture_cache.retain(textures::Bindings::live);
        self.uniforms
            .retain_recent_bindings(uniforms::Bindings::live);
        self.packed.prune();
        for recent in &mut self.recent {
            if recent.as_ref().is_some_and(|entry| {
                entry.owner.strong_count() == 0
                    || entry.streams.iter().any(|stream| !stream.live())
                    || entry.index.as_ref().is_some_and(|(index, _)| !index.live())
                    || entry
                        .raw_inputs
                        .as_ref()
                        .is_some_and(|inputs| !inputs.live())
                    || entry
                        .uniforms
                        .as_ref()
                        .is_some_and(|uniforms| !uniforms.live())
                    || entry
                        .textures
                        .as_ref()
                        .is_some_and(|textures| !textures.live())
            }) {
                *recent = None;
            }
        }
    }
}

fn indirect_argument_range(
    draw: &Draw<'_>,
    arguments: &BufferMemory,
    offset: u32,
) -> Result<std::ops::Range<u32>> {
    let size = if draw.indices.is_some() { 20 } else { 16 };
    let end = offset
        .checked_add(size)
        .filter(|&end| offset.is_multiple_of(4) && end <= arguments.size())
        .ok_or(RenderError::InvalidCall)?;
    Ok(offset..end)
}

fn native_color_format(
    pixel: PixelFormat,
    features: wgpu::Features,
) -> Option<wgpu::TextureFormat> {
    if let PixelFormat::Typed(format) = pixel {
        super::typed::Layout::color_attachment(format, features).map(|(format, _)| format)
    } else if pixel.rgba8_target() {
        Some(if pixel.is_srgb() {
            image::COLOR.add_srgb_suffix()
        } else {
            image::COLOR
        })
    } else {
        None
    }
}

fn native_color_bytes(bytes: u32, format: wgpu::TextureFormat) -> Option<u32> {
    let alignment = format.target_component_alignment()?;
    Some(bytes.next_multiple_of(alignment) + format.target_pixel_byte_cost()?)
}

impl Renderer {
    fn exceeds_native_color_budget(&self, draw: &Draw<'_>) -> bool {
        let capacity = self.limits.max_color_attachment_bytes_per_sample;
        // Every native color texel uses at most sixteen bytes and its alignment divides sixteen.
        let max_targets = capacity / 16;
        if max_targets >= COLOR_TARGET_SLOTS as u32
            || draw
                .targets
                .iter()
                .skip(max_targets as usize)
                .all(Option::is_none)
        {
            return false;
        }
        let mut bytes = 0;
        for target in draw.targets.iter().flatten() {
            let Some(total) = native_color_format(target.format(), self.features)
                .and_then(|format| native_color_bytes(bytes, format))
            else {
                return false;
            };
            if total > capacity {
                return true;
            }
            bytes = total;
        }
        false
    }

    fn uses_software_raster(
        &self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        captured: bool,
    ) -> bool {
        let first_attachment = draw.attachments().next();
        let samples = first_attachment.map_or(1, Image::sample_count);
        let wide_varyings =
            draw.pipeline.varying_count > self.limits.max_inter_stage_shader_variables;
        let v = draw.viewport;
        let right = v.x + v.width;
        let bottom = v.y + v.height;
        let software_target = draw.targets.iter().flatten().any(|target| {
            super::software::emulates_color(target.format())
                || matches!(target.format(), PixelFormat::Typed(format) if format.packed16_channels().is_some())
        });
        let capture_stage = draw.tessellation.is_some() || draw.geometry.is_some();
        let software_depth_clip =
            !draw.depth_clip_enable && !self.features.contains(wgpu::Features::DEPTH_CLIP_CONTROL);
        let software_lines = matches!(
            draw.pipeline.topology,
            Assembly::Lines | Assembly::LineStrip
        ) && draw.line_rasterization
            != crate::graphics::modern::LineRasterization::Aliased;
        let wireframe = draw.raster.fill == FillMode::Wireframe
            && matches!(
                draw.pipeline.topology,
                Assembly::Triangles | Assembly::TriangleStrip
            );
        let extent = self.limits.max_texture_dimension_2d as f32;
        let headroom = 2.0 * extent;
        let software_viewport = v.width > extent
            || v.height > extent
            || v.x < -headroom
            || v.y < -headroom
            || right > headroom - 1.0
            || bottom > headroom - 1.0;
        let unbound_coverage_target = draw.alpha_to_coverage
            && samples > 1
            && !draw.pipeline.writes_coverage()
            && draw.targets[0].is_none();
        first_attachment.is_none()
            || draw
                .attachments()
                .any(|image| image.tiled_resource().is_some())
            || draw.pipeline.selects_viewport()
            || draw.tessellation.is_none()
                && draw.geometry.is_none()
                && !captured
                && draw.pipeline.selects_target_layer()
            || draw.pipeline.pulls_interpolation
            || draw.pipeline.reads_primitive_id
            || draw.pipeline.clips_or_culls()
            || draw.pipeline.requires_serial_pixel_fences()
            || draw.pipeline.pixel_storage_textures.iter().any(|binding| {
                draw.pixel_storage_textures
                    .get(binding.slot as usize)
                    .and_then(Option::as_ref)
                    .and_then(|view| view.as_storage_texture().images.first())
                    .is_some_and(|image| image.tiled_resource().is_some())
            })
            || draw.pipeline.rasterizer_ordered_uavs() != 0
            || draw.pipeline.writes_stencil_ref()
            || draw.pipeline.reads_inner_coverage()
            || draw.raster.conservative
                == crate::graphics::programmable::ConservativeRasterizationMode::On
            || draw
                .pipeline
                .requires_software_quad(self.features.contains(wgpu::Features::SUBGROUP))
            || (wide_varyings && !capture_stage && !captured)
            || software_depth_clip
            || software_lines
            || wireframe
            || software_viewport
            || draw.raster_regions.sample_positions().is_some()
            || samples > 1
                && (draw.sample_pattern != SamplePattern::Default
                    || draw
                        .pipeline
                        .software
                        .as_ref()
                        .and_then(|stages| stages.pixel.as_ref())
                        .is_some_and(|pixel| pixel.reads_centroid_position()))
            || unbound_coverage_target
            || draw
                .attachments()
                .any(|image| self.uses_packed_samples(image))
            || !draw.occlusion_counts.is_empty()
            || !draw.pipeline_statistics.is_empty()
            || (draw.pipeline.forces_early_depth_stencil()
                && (draw.depth.is_some() || !scopes.is_empty()))
            || software_target
            || draw.uses_dual_source_blend()
                && !self.features.contains(wgpu::Features::DUAL_SOURCE_BLENDING)
            || draw
                .pixel_uavs
                .iter()
                .flatten()
                .any(|view| view.buffer.tiled_resource().is_some())
            || draw.raster.logic_op.is_some()
            || draw.raster.forced_sample_count != 0
            || self.exceeds_native_color_budget(draw)
            || !captured
                && super::compute::capture_buffers::requires_individual_paging(
                    draw.pipeline.buffer_srvs[0].iter().copied(),
                    draw.buffer_srvs[0],
                    &self.limits,
                )
            || uniforms::needs_buffer_packing(draw, self, wide_varyings && captured)
    }

    fn indirect_route(
        &self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        scopes: &[BufferMemory],
    ) -> Result<IndirectRoute> {
        let fallback = || {
            if self.can_inline_software_indirect(draw) {
                IndirectRoute::InlineSoftware
            } else {
                IndirectRoute::Cpu
            }
        };
        if draw.tessellation.is_some()
            || draw.geometry.is_some()
            || self.uses_software_raster(draw, scopes, false)
        {
            return Ok(fallback());
        }
        let remap_instance = !self
            .features
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        let needs_packing = input::needs_indirect_packing(draw, &self.limits);
        if !(needs_packing || remap_instance) {
            return Ok(IndirectRoute::Gpu(None));
        }
        // The ordinary packer can limit uploads to the exact CPU-known draw range.
        if (!remap_instance && arguments.cpu_contents().is_some()) || arguments.is_initial_zero() {
            return Ok(IndirectRoute::Cpu);
        }
        let index_arity = if needs_packing && let Some(index) = draw.indices {
            let arity = match draw.pipeline.topology {
                Assembly::Points => 1,
                Assembly::Lines => 2,
                Assembly::Triangles => 3,
                Assembly::LineStrip | Assembly::TriangleStrip => {
                    // Physical indexed draws discard the entire draw on an out-of-range
                    // index fetch. The GPU assembly cursor preserves the D3D zero fetches.
                    return Ok(fallback());
                }
            };
            if index.data.host().is_none() {
                arity
            } else {
                0
            }
        } else {
            0
        };
        let mode = self.raw_pull_mode(draw, index_arity).and_then(|mode| {
            let pull = RawPull {
                mode,
                index_arity,
                remap_instance,
            };
            let (limits, atlas) = self.raw_shader_textures(draw, Some(pull));
            textures::validate(draw, &limits, self.features, atlas)?;
            uniforms::storage_bindings(
                draw.pipeline,
                &limits,
                true,
                false,
                false,
                Some(pull),
                typed::pixel_buffer_budget(draw, self)?,
            )?;
            Ok(pull)
        });
        match mode {
            Ok(mode) => Ok(IndirectRoute::Gpu(Some(mode))),
            Err(RenderError::Unsupported) => Ok(fallback()),
            Err(error) => Err(error),
        }
    }

    fn raw_shader_textures(
        &self,
        draw: &Draw<'_>,
        raw_pull: Option<RawPull>,
    ) -> (std::borrow::Cow<'_, wgpu::Limits>, textures::atlas::Mode) {
        let limits = super::compute::capture_buffers::sampled_limits(
            &self.limits,
            raw_pull.is_some_and(|pull| pull.mode.paged()),
        );
        let atlas = textures::draw_atlas(
            draw,
            draw.pipeline.textures(),
            draw.pipeline.sample_pairs(),
            &limits,
            self.features,
        );
        (limits, atlas)
    }

    pub(super) async fn render_indirect_with_readback(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        offset: u32,
        scopes: &[BufferMemory],
    ) -> Result<()> {
        if arguments.tiled_resource().is_some() {
            return self.render_indirect(draw, arguments, offset, scopes);
        }
        self.live()?;
        let range = indirect_argument_range(draw, arguments, offset)?;
        let key = IndirectPacketKey::new(arguments, &range);
        if let Some(result) = self.try_render_indirect(draw, arguments, key, scopes) {
            return result;
        }
        let bytes = self.read_buffer_region(arguments, offset, key.size).await?;
        self.modern.indirect_packets.rotate_right(1);
        self.modern.indirect_packets[0] = Some(CachedIndirect {
            key,
            value: bytes.clone(),
        });
        self.render_indirect_arguments(draw, &bytes, scopes)
    }

    fn has_expanded_writes(draw: &Draw<'_>) -> bool {
        draw.geometry.is_some_and(|pass| {
            pass.pipeline.capture.uav_write_mask() != 0
                || pass
                    .pipeline
                    .stage
                    .shader()
                    .is_some_and(|shader| shader.uav_shader().is_some())
        }) || draw.tessellation.is_some_and(|pass| {
            pass.pipeline.capture.uav_write_mask() != 0
                || pass.pipeline.hull.has_unordered_access()
                || pass.pipeline.domain.has_unordered_access()
        })
    }

    fn has_draw_effects(draw: &Draw<'_>) -> bool {
        draw.raster_enabled
            || Self::has_expanded_writes(draw)
            || super::software::requires_primitive_order(draw)
            || !draw.pipeline_statistics.is_empty()
            || draw
                .geometry
                .is_some_and(|geometry| geometry.captures_stream_output())
    }

    fn try_render_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
    ) -> Option<Result<()>> {
        if !Self::has_draw_effects(draw) {
            return Some(Ok(()));
        }
        if super::software::requires_primitive_order(draw) {
            return Some(self.render_inline_software_indirect(draw, arguments, key, scopes));
        }
        let route = match self.indirect_route(draw, arguments, scopes) {
            Ok(route) => route,
            Err(error) => return Some(Err(error)),
        };
        if let IndirectRoute::Gpu(raw_pull) = route {
            return Some(self.render_native_indirect(draw, arguments, key, scopes, raw_pull));
        }
        let inline_software = matches!(route, IndirectRoute::InlineSoftware);
        if let Some(result) =
            self.render_cached_indirect(draw, arguments, key, scopes, inline_software)
        {
            return Some(result);
        }
        if let Some(result) = self.render_passthrough_stream_indirect(draw, arguments, key, scopes)
        {
            return Some(result);
        }
        if let Some(result) = self.render_geometry_stream_indirect(draw, arguments, key.offset) {
            return Some(result);
        }
        if let Some(result) = self.render_expanded_indirect(draw, arguments, key, scopes) {
            return Some(result);
        }
        inline_software.then(|| self.render_inline_software_indirect(draw, arguments, key, scopes))
    }

    fn passthrough_stream_raster<'a>(draw: &Draw<'a>) -> Option<&'a Rc<Pipeline>> {
        let geometry = draw.geometry?;
        let pipeline = geometry.pipeline;
        if draw.tessellation.is_some()
            && pipeline.stage.shader().is_none()
            && pipeline
                .stream_output()
                .is_some_and(|layout| layout.rasterized_stream == Some(0))
        {
            // The captured signature already describes the domain shader's outputs.
            Some(draw.pipeline)
        } else {
            pipeline.passthrough_raster.as_ref()
        }
    }

    fn render_passthrough_stream_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
    ) -> Option<Result<()>> {
        let geometry = draw.geometry?;
        let raster = Self::passthrough_stream_raster(draw)?;
        let capture = Draw {
            pipeline_statistics: &[],
            range: draw.range.clone(),
            instances: draw.instances.clone(),
            raster: draw.raster.clone(),
            ..*draw
        };
        let captures_stream_output = geometry.captures_stream_output();
        if !draw.raster_enabled
            || (captures_stream_output && !self.can_encode_geometry_stream(&capture))
        {
            return None;
        }
        let constants: [_; 14] = std::array::from_fn(|slot| {
            geometry
                .vertex_constants
                .get(slot)
                .and_then(Option::as_ref)
                .cloned()
                .map(BufferData::Device)
        });
        let raster = Draw {
            pipeline: raster,
            geometry: None,
            constants: [&constants, draw.constants[1]],
            range: draw.range.clone(),
            instances: draw.instances.clone(),
            raster: draw.raster.clone(),
            ..*draw
        };
        let route = match self.indirect_route(&raster, arguments, scopes) {
            Ok(IndirectRoute::Cpu) => return None,
            Ok(route) => route,
            Err(error) => return Some(Err(error)),
        };
        if !captures_stream_output {
            return Some(match route {
                IndirectRoute::Gpu(raw) => {
                    self.render_native_indirect(&raster, arguments, key, scopes, raw)
                }
                IndirectRoute::InlineSoftware => {
                    self.render_inline_software_indirect(&raster, arguments, key, scopes)
                }
                IndirectRoute::Cpu => unreachable!(),
            });
        }
        Some((|| {
            self.flush()?;
            let arguments_gpu = self.realize_buffer_memory(arguments)?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let aliased = geometry
                .stream_outputs
                .iter()
                .flatten()
                .any(|target| target.memory.id() == arguments.id());
            let inline_page = if aliased && matches!(route, IndirectRoute::InlineSoftware) {
                Some(self.pin_inline_control_page(
                    &mut encoder,
                    &raster,
                    Self::raster_clip(&raster, scopes).map(|(_, scissor)| scissor),
                    &arguments_gpu,
                    u64::from(key.offset),
                )?)
            } else {
                None
            };
            let pinned = if aliased && inline_page.is_none() {
                // Preserve the native raster packet before stream output overwrites its source.
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D stream output raster arguments"),
                    size: u64::from(key.size),
                    usage: wgpu::BufferUsages::INDIRECT
                        | wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                encoder.copy_buffer_to_buffer(
                    &arguments_gpu,
                    u64::from(key.offset),
                    &buffer,
                    0,
                    u64::from(key.size),
                );
                Some(self.adopt_buffer_memory(buffer, key.size)?)
            } else {
                None
            };
            let mut pending = None;
            let (writes, _) = self.encode_geometry_stream_packet(
                &mut encoder,
                &capture,
                &arguments_gpu,
                u64::from(key.offset),
                &mut pending,
            )?;
            self.queue.submit([encoder.finish()]);
            self.publish_inline_arena(pending);
            for memory in writes {
                self.mark_buffer_memory_written(&memory);
            }
            match route {
                IndirectRoute::Gpu(raw) => {
                    let (arguments, key) = pinned.as_ref().map_or((arguments, key), |memory| {
                        (memory, IndirectPacketKey::new(memory, &(0..key.size)))
                    });
                    self.render_native_indirect(&raster, arguments, key, scopes, raw)
                }
                IndirectRoute::InlineSoftware => {
                    let packet = inline_page.map_or(
                        (
                            arguments_gpu,
                            u64::from(key.offset),
                            InlinePacketKind::Arguments,
                        ),
                        |(buffer, offset)| (buffer, offset, InlinePacketKind::ControlPage),
                    );
                    self.render_opaque_software(&raster, packet, scopes)
                }
                IndirectRoute::Cpu => unreachable!(),
            }
        })())
    }

    fn render_cached_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
        inline_software: bool,
    ) -> Option<Result<()>> {
        if arguments.is_initial_zero() {
            return Some(Ok(()));
        }
        let render = |renderer: &mut Self, data: &[u8]| {
            if inline_software {
                let mut words = data
                    .chunks_exact(4)
                    .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()));
                let vertex_count = words.next().unwrap();
                let instances = words.next().unwrap();
                let first_vertex = words.next().unwrap();
                let first_instance = words.nth(usize::from(draw.indices.is_some())).unwrap();
                if first_vertex.checked_add(vertex_count).is_none()
                    || first_instance.checked_add(instances).is_none()
                    || vertex_count != 0
                        && instances != 0
                        && renderer.uses_software_raster(draw, scopes, false)
                        && !renderer.captured_fragment_fits(draw)
                {
                    return renderer.render_inline_software_indirect(draw, arguments, key, scopes);
                }
            }
            renderer.render_indirect_arguments(draw, data, scopes)
        };
        if let Some(bytes) = arguments.cpu_contents() {
            let start = key.offset as usize;
            let end = start + key.size as usize;
            return Some(render(self, &bytes[start..end]));
        }
        let mut packet = [0u32; 5];
        let words = &mut packet[..key.size as usize / 4];
        if arguments.read_known_words(key.offset, words) {
            return Some(render(self, bytemuck::cast_slice(words)));
        }
        let cached = self
            .modern
            .indirect_packets
            .iter()
            .flatten()
            .find(|entry| entry.key == key)?
            .value
            .clone();
        Some(render(self, &cached))
    }

    fn render_indirect_arguments(
        &mut self,
        draw: &Draw<'_>,
        data: &[u8],
        scopes: &[BufferMemory],
    ) -> Result<()> {
        let word = |index: usize| {
            let start = index * 4;
            u32::from_le_bytes(data[start..start + 4].try_into().unwrap())
        };
        let range = |first: u32, count: u32| {
            Ok(first..first.checked_add(count).ok_or(RenderError::InvalidCall)?)
        };
        let indexed = draw.indices.is_some();
        let has_no_ia_bindings = if let Some(tessellation) = draw.tessellation {
            tessellation.pipeline.inputs.is_empty()
        } else {
            draw.geometry
                .is_some_and(|geometry| geometry.pipeline.inputs.is_empty())
        };
        // Without IA fetches, the start offsets cannot affect shader-relative IDs.
        let (first_vertex, first_instance) = if !indexed && has_no_ia_bindings {
            (0, 0)
        } else {
            (word(2), word(if indexed { 4 } else { 3 }))
        };
        let packet = Draw {
            range: range(first_vertex, word(0))?,
            instances: range(first_instance, word(1))?,
            base_vertex: if indexed { word(3) as i32 } else { 0 },
            raster: draw.raster.clone(),
            ..*draw
        };
        self.render_modern_draw(&packet, scopes, None)
    }

    pub(super) fn render_modern(&mut self, draw: &Draw<'_>, scopes: &[BufferMemory]) -> Result<()> {
        self.render_modern_draw(draw, scopes, None)
    }

    pub(super) fn render_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        offset: u32,
        scopes: &[BufferMemory],
    ) -> Result<()> {
        self.live()?;
        let range = indirect_argument_range(draw, arguments, offset)?;
        if arguments.tiled_resource().is_some() {
            if !Self::has_draw_effects(draw) {
                return Ok(());
            }
            let packet =
                self.gather_tiled_buffer(arguments, range.start, range.end - range.start)?;
            let key = IndirectPacketKey::new(&packet, &(0..packet.size()));
            return self
                .try_render_indirect(draw, &packet, key, scopes)
                .unwrap_or(Err(RenderError::Unsupported));
        }
        let key = IndirectPacketKey::new(arguments, &range);
        self.try_render_indirect(draw, arguments, key, scopes)
            .unwrap_or(Err(RenderError::Unsupported))
    }

    pub(super) fn render_counted_indirect(
        &mut self,
        draw: &Draw<'_>,
        span: crate::graphics::CountedIndirect<'_>,
        scopes: &[BufferMemory],
        addressed: bool,
    ) -> Result<()> {
        let width = if draw.indices.is_some() { 20 } else { 16 };
        if span.width != width
            || span.stride < width
            || span.first != 0
            || !(span.stride | span.offset | span.count_offset).is_multiple_of(4)
            || u64::from(span.offset) + u64::from(span.stride) * u64::from(span.records)
                > u64::from(span.source.size())
            || span
                .count_offset
                .checked_add(4)
                .is_none_or(|end| end > span.count.size())
        {
            return Err(RenderError::InvalidCall);
        }
        if span.records == 0 {
            return Ok(());
        }
        let window = u64::from(span.records) * u64::from(span.stride);
        if draw.geometry.is_some_and(|g| g.captures_stream_output())
            || (!draw.pipeline_statistics.is_empty()
                && (draw.geometry.is_some() || draw.tessellation.is_some()))
            || super::software::requires_primitive_order(draw)
            || !self.can_inline_counted(draw)
            || window > self.limits.max_storage_buffer_binding_size
        {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        // Count is copied into the control page before dispatch. Records
        // stay bound during raster, so isolate just their byte range if
        // a placed UAV shares the allocation or the heap is too large.
        let backing = |v: &BufferMemory| v.view_source().map_or(v, |(source, _)| source).id();
        let id = backing(span.source);
        let isolate = u64::from(span.source.size()).next_multiple_of(4)
            > self.limits.max_storage_buffer_binding_size
            || draw.pixel_uavs.iter().flatten().any(|view| {
                std::iter::once(&view.buffer)
                    .chain(&view.counter)
                    .any(|v| backing(v) == id)
            });
        let (source, offset) = if addressed {
            if isolate || span.source.tiled_resource().is_some() {
                return Err(RenderError::InvalidCall);
            }
            (
                self.realize_buffer_memory(span.source)?,
                u64::from(span.offset),
            )
        } else if isolate && span.source.tiled_resource().is_none() {
            // The bounds check above proves the window fits a u32-sized allocation.
            let scratch = BufferMemory::zeroed(window as u32);
            self.copy_buffer_memory(span.source, span.offset, &scratch, 0, window as u32, None)?;
            (self.realize_buffer_memory(&scratch)?, 0)
        } else {
            self.indirect_binding(span.source, u64::from(span.offset), window)?
        };
        let (count, count_offset) =
            self.indirect_binding(span.count, u64::from(span.count_offset), 4)?;
        let kind = InlinePacketKind::Counted {
            addressed,
            count,
            count_offset: count_offset as u32,
            records: span.records,
            stride: span.stride,
        };
        self.render_opaque_software(draw, (source, offset, kind), scopes)
    }

    fn render_inline_software_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
    ) -> Result<()> {
        let buffer = self.realize_buffer_memory(arguments)?;
        self.render_opaque_software(
            draw,
            (buffer, u64::from(key.offset), InlinePacketKind::Arguments),
            scopes,
        )
    }

    fn render_opaque_software(
        &mut self,
        draw: &Draw<'_>,
        (buffer, offset, kind): (wgpu::Buffer, u64, InlinePacketKind),
        scopes: &[BufferMemory],
    ) -> Result<()> {
        let layer_count = draw.render_layers.layer_count();
        let pin = matches!(kind, InlinePacketKind::Arguments);
        let mut indirect = IndirectRaster {
            buffer,
            offset,
            ids: None,
            bounds_geometry: false,
            captured: None,
            primitive_ids: CapturedPrimitiveIds::default(),
            raw_pull: None,
            inline_software: Some(kind),
            output_layer: [0; 2],
            demand_vertex: None,
        };
        if layer_count <= 1
            || !draw.pipeline.selects_target_layer()
            || super::software::requires_primitive_order(draw)
        {
            return self.render_modern_draw(draw, scopes, Some(&indirect));
        }

        if pin {
            // Preserve one packet before the first layer can publish UAV or SO writes.
            self.flush()?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            // All layers of the bound views have the same mip extent and scissor.
            (indirect.buffer, indirect.offset) = self.pin_inline_control_page(
                &mut encoder,
                draw,
                Self::raster_clip(draw, scopes).map(|(_, scissor)| scissor),
                &indirect.buffer,
                offset,
            )?;
            self.queue.submit([encoder.finish()]);
            indirect.inline_software = Some(InlinePacketKind::ControlPage);
        }
        for layer in 0..layer_count {
            indirect.output_layer = [layer_count, layer];
            let attachments = draw.render_layers.select(layer);
            self.render_modern_draw(
                &Draw {
                    targets: attachments.targets,
                    depth: attachments.depth,
                    range: draw.range.clone(),
                    instances: draw.instances.clone(),
                    raster: draw.raster.clone(),
                    ..*draw
                },
                scopes,
                Some(&indirect),
            )?;
        }
        Ok(())
    }

    fn render_native_indirect(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        key: IndirectPacketKey,
        scopes: &[BufferMemory],
        raw_pull: Option<RawPull>,
    ) -> Result<()> {
        let buffer = self.realize_buffer_memory(arguments)?;
        let lookup = raw_pull.is_some_and(|pull| pull.index_arity != 0);
        let remap_instance = raw_pull.is_some_and(|pull| pull.remap_instance);
        let gpu_packet = if raw_pull.is_some()
            || draw.pipeline.uses_vertex_id()
            || draw.pipeline.uses_instance_id()
        {
            Some(self.prepare_indirect_gpu_packet(key, &buffer, lookup, remap_instance)?)
        } else {
            None
        };
        let ids = gpu_packet.as_ref().map(|packet| packet.ids.clone());
        let (buffer, offset) = if let Some(packet) = gpu_packet.and_then(|packet| packet.arguments)
        {
            (packet, 0)
        } else {
            (buffer, u64::from(key.offset))
        };
        self.render_modern_draw(
            draw,
            scopes,
            Some(&IndirectRaster {
                buffer,
                offset,
                ids,
                bounds_geometry: false,
                captured: None,
                primitive_ids: CapturedPrimitiveIds::default(),
                raw_pull,
                demand_vertex: None,
                inline_software: None,
                output_layer: [0; 2],
            }),
        )
    }

    fn prepare_indirect_gpu_packet(
        &mut self,
        key: IndirectPacketKey,
        source: &wgpu::Buffer,
        lookup_indices: bool,
        remap_instance: bool,
    ) -> Result<IndirectGpuPacket> {
        if let Some(cached) = self.modern.indirect_gpu.iter().flatten().find(|entry| {
            entry.key == key
                && entry.value.lookup_indices == lookup_indices
                && entry.value.remap_instance == remap_instance
        }) {
            return Ok(cached.value.clone());
        }
        self.flush()?;
        let values = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D indirect draw system offsets"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // In each packet the vertex bias and first instance are consecutive words.
        let base = if key.size == 20 { 12 } else { 8 };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(source, u64::from(key.offset) + base, &values, 0, 8);
        let arguments = (lookup_indices || remap_instance).then(|| {
            let size = if lookup_indices {
                16
            } else {
                u64::from(key.size)
            };
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D remapped indirect arguments"),
                size,
                usage: wgpu::BufferUsages::INDIRECT
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let start = u64::from(key.offset);
            encoder.copy_buffer_to_buffer(source, start, &buffer, 0, size - 4);
            if lookup_indices {
                if !remap_instance {
                    encoder.copy_buffer_to_buffer(source, start + 16, &buffer, 12, 4);
                }
                encoder.copy_buffer_to_buffer(source, start, &values, 8, 4);
                encoder.copy_buffer_to_buffer(source, start + 8, &values, 12, 4);
            }
            buffer
        });
        self.queue.submit([encoder.finish()]);
        let packet = IndirectGpuPacket {
            ids: self.modern.draw_ids.gpu_binding(&self.device, &values),
            arguments,
            lookup_indices,
            remap_instance,
        };
        self.modern.indirect_gpu.rotate_right(1);
        self.modern.indirect_gpu[0] = Some(CachedIndirect {
            key,
            value: packet.clone(),
        });
        Ok(packet)
    }

    pub(super) fn render_auto(
        &mut self,
        draw: &Draw<'_>,
        cursor: &BufferMemory,
        [offset, stride, bytes]: [u32; 3],
        scopes: &[BufferMemory],
    ) -> Result<()> {
        self.live()?;
        if cursor.size() != crate::graphics::modern::STREAM_OUTPUT_CURSOR_BYTES || stride == 0 {
            return Err(RenderError::InvalidCall);
        }
        let capacity = bytes.saturating_sub(offset) / stride;
        if capacity == 0 || !Self::has_draw_effects(draw) {
            return Ok(());
        }
        self.flush()?;
        let filled = self.realize_buffer_memory(cursor)?;
        let arguments = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D DrawAuto arguments"),
            size: 16,
            usage: wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D DrawAuto input layout"),
                contents: bytemuck::bytes_of(&[offset, stride, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.modern.draw_auto.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Direct3D DrawAuto arguments"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("modern/draw_auto.wgsl").into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Direct3D DrawAuto arguments"),
                    module: &module,
                    entry_point: Some("draw_auto"),
                    cache: None,
                    layout: None,
                    compilation_options: Default::default(),
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D DrawAuto resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: filled.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: arguments.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        if super::software::requires_primitive_order(draw) {
            return self.render_opaque_software(
                draw,
                (arguments, 0, InlinePacketKind::Arguments),
                scopes,
            );
        }
        if let Some(result) = self.render_expanded_auto(draw, &arguments, scopes) {
            return result;
        }
        if Self::passthrough_stream_raster(draw).is_some() {
            let memory = self.adopt_buffer_memory(arguments.clone(), 16)?;
            let key = IndirectPacketKey::new(&memory, &(0..16));
            if let Some(result) =
                self.render_passthrough_stream_indirect(draw, &memory, key, scopes)
            {
                return result;
            }
        }
        if let Some(result) = self.render_geometry_stream_packet(draw, 0, |_| Ok(arguments.clone()))
        {
            return result;
        }
        if (draw.geometry.is_some()
            || draw.tessellation.is_some()
            || self.uses_software_raster(draw, scopes, false))
            && self.can_inline_software_indirect(draw)
        {
            return self.render_opaque_software(
                draw,
                (arguments, 0, InlinePacketKind::Arguments),
                scopes,
            );
        }
        let upper = Draw {
            range: 0..capacity,
            instances: 0..1,
            raster: draw.raster.clone(),
            ..*draw
        };
        let ids = if draw.geometry.is_some() || draw.tessellation.is_some() {
            None
        } else {
            self.modern.draw_ids.record(
                &self.device,
                &self.limits,
                &upper,
                &mut self.stats.geometry_bytes_uploaded,
            )?
        };
        self.render_modern_draw(
            &upper,
            scopes,
            Some(&IndirectRaster {
                buffer: arguments,
                offset: 0,
                ids,
                bounds_geometry: true,
                captured: None,
                primitive_ids: CapturedPrimitiveIds::default(),
                raw_pull: None,
                demand_vertex: None,
                inline_software: None,
                output_layer: [0; 2],
            }),
        )
    }

    pub(super) fn render_modern_draw(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        indirect: Option<&IndirectRaster>,
    ) -> Result<()> {
        if indirect.is_none()
            && draw.pipeline.selects_target_layer()
            && draw.render_layers.layer_count() > 1
            && draw.geometry.is_none()
            && draw.tessellation.is_none()
            && !super::software::requires_primitive_order(draw)
        {
            return self.render_layered_raster(draw, scopes, None);
        }
        self.render_modern_draw_layer(
            draw,
            scopes,
            indirect,
            indirect.map_or([0; 2], |args| args.output_layer),
        )
    }

    pub(super) fn render_layered_raster(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        captured: Option<&IndirectRaster>,
    ) -> Result<()> {
        let layers = draw.render_layers.layer_count();
        if layers <= 1 || !draw.pipeline.selects_target_layer() {
            return self.render_modern_draw_layer(draw, scopes, captured, [0; 2]);
        }
        for layer in 0..layers {
            let attachments = draw.render_layers.select(layer);
            self.render_modern_draw_layer(
                &Draw {
                    targets: attachments.targets,
                    depth: attachments.depth,
                    range: draw.range.clone(),
                    instances: draw.instances.clone(),
                    raster: draw.raster.clone(),
                    ..*draw
                },
                scopes,
                captured,
                [layers, layer],
            )?;
        }
        Ok(())
    }

    fn render_modern_draw_layer(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        indirect: Option<&IndirectRaster>,
        output_layer: [u32; 2],
    ) -> Result<()> {
        if indirect.is_none() && super::software::requires_primitive_order(draw) {
            let indexed = draw.indices.is_some();
            let words = [
                draw.range.end.saturating_sub(draw.range.start),
                draw.instances.end.saturating_sub(draw.instances.start),
                draw.range.start,
                if indexed {
                    draw.base_vertex as u32
                } else {
                    draw.instances.start
                },
                draw.instances.start,
            ];
            let buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D ordered vertex arguments"),
                    contents: bytemuck::cast_slice(&words[..4 + usize::from(indexed)]),
                    usage: wgpu::BufferUsages::COPY_SRC,
                });
            return self.render_opaque_software(
                draw,
                (buffer, 0, InlinePacketKind::Arguments),
                scopes,
            );
        }
        if indirect.is_none()
            && draw.raster_enabled
            && draw.predicate.is_some()
            && draw.instances.start != 0
            && draw.geometry.is_none()
            && draw.tessellation.is_none()
            && !self
                .features
                .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && !self.uses_software_raster(draw, scopes, false)
        {
            return self.render_portable_predicated_instances(draw, scopes);
        }
        if indirect.is_none()
            && draw.raster_enabled
            && draw.tessellation.is_some()
            && let Some((_, scissor)) = Self::raster_clip(draw, scopes)
            && self.prefer_binned_direct_tessellation(draw, scissor)
        {
            let words = [draw.range.end, draw.instances.end, 0, 0];
            let packet = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D binned tessellation arguments"),
                    contents: bytemuck::cast_slice(&words),
                    usage: wgpu::BufferUsages::COPY_SRC,
                });
            return self.render_opaque_software(
                draw,
                (packet, 0, InlinePacketKind::Arguments),
                scopes,
            );
        }
        // Captured pages make their own transfers. Resident stages rasterize in this draw.
        let rasterizes_here = draw.raster_enabled
            && ((draw.geometry.is_none() && draw.tessellation.is_none())
                || indirect.is_some_and(|args| args.inline_software.is_some()));
        let buffer_targets = rasterizes_here && draw.buffer_targets.iter().any(Option::is_some);
        if buffer_targets {
            self.copy_buffer_targets(draw, true)?;
        }
        self.render_with_index_remap(draw, scopes, indirect, None, (false, output_layer))?;
        if buffer_targets {
            self.copy_buffer_targets(draw, false)?;
        }
        Ok(())
    }

    fn render_portable_predicated_instances(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
    ) -> Result<()> {
        let count = draw
            .range
            .end
            .checked_sub(draw.range.start)
            .ok_or(RenderError::InvalidCall)?;
        let instances = draw
            .instances
            .end
            .checked_sub(draw.instances.start)
            .ok_or(RenderError::InvalidCall)?;
        if count == 0 || instances == 0 {
            return Ok(());
        }
        let indexed = draw.indices.is_some();
        let words = [
            count,
            instances,
            draw.range.start,
            if indexed {
                draw.base_vertex as u32
            } else {
                draw.instances.start
            },
            draw.instances.start,
        ];
        let bytes: &[u8] = bytemuck::cast_slice(&words[..4 + usize::from(indexed)]);
        let arguments = BufferMemory::new(Rc::from(bytes));
        let key = IndirectPacketKey::new(&arguments, &(0..arguments.size()));
        match self.indirect_route(draw, &arguments, scopes)? {
            IndirectRoute::Gpu(raw) => {
                self.render_native_indirect(draw, &arguments, key, scopes, raw)
            }
            _ if self.can_inline_software_indirect(draw) => {
                self.render_inline_software_indirect(draw, &arguments, key, scopes)
            }
            _ => Err(RenderError::Unsupported),
        }
    }

    fn raster_clip(draw: &Draw<'_>, scopes: &[BufferMemory]) -> Option<(Rect, Rect)> {
        let selects_viewport = draw.pipeline.selects_viewport();
        let measuring = !draw.pipeline_statistics.is_empty();
        let v = draw.viewport;
        let right = v.x + v.width;
        let bottom = v.y + v.height;
        let bounds = draw.attachments().next().map(Image::bounds).or_else(|| {
            (!draw.pipeline.pixel_uavs.is_empty()
                || !draw.pipeline.pixel_storage_textures.is_empty()
                || !draw.occlusion_counts.is_empty()
                || !scopes.is_empty()
                || measuring)
                .then(|| {
                    if selects_viewport {
                        return Rect {
                            left: 0,
                            top: 0,
                            right: 16_384,
                            bottom: 16_384,
                        };
                    }
                    // D3D11 §16.11 clips targetless rasterization to a 2D texture's
                    // maximum extent, even when the viewport extends beyond it.
                    let bound = |edge: f32| edge.clamp(0., 16_384.) as u32;
                    Rect {
                        left: bound(v.x),
                        top: bound(v.y),
                        right: bound(right),
                        bottom: bound(bottom),
                    }
                })
        })?;
        let scissor = if selects_viewport {
            super::software::regions_bounds(draw, bounds)
        } else {
            let rect = draw.scissor.unwrap_or(bounds);
            Rect {
                left: rect.left.max(bounds.left).max(v.x.floor() as u32),
                top: rect.top.max(bounds.top).max(v.y.floor() as u32),
                right: rect.right.min(bounds.right).min(right.floor() as u32),
                bottom: rect.bottom.min(bounds.bottom).min(bottom.floor() as u32),
            }
        };
        Some((bounds, scissor))
    }

    fn render_with_index_remap(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        indirect: Option<&IndirectRaster>,
        remap: Option<&input::pack::Remapped>,
        (already_packed, output_layer): (bool, [u32; 2]),
    ) -> Result<()> {
        self.live()?;
        if draw.range.start > draw.range.end
            || draw.instances.start > draw.instances.end
            || !draw.depth_bias_slope.is_finite()
            || !draw.depth_bias_clamp.is_finite()
        {
            return Err(RenderError::InvalidCall);
        }
        if !Self::has_draw_effects(draw)
            || indirect.is_none() && (draw.range.is_empty() || draw.instances.is_empty())
        {
            return Ok(());
        }
        let specialized = self.specialize_texture_views(draw)?;
        let rewritten = specialized.as_ref().map(|pipeline| Draw {
            pipeline,
            range: draw.range.clone(),
            instances: draw.instances.clone(),
            raster: draw.raster.clone(),
            ..*draw
        });
        let draw = rewritten.as_ref().unwrap_or(draw);
        let geometry_bounds = indirect
            .filter(|args| args.bounds_geometry)
            .map(|args| &args.buffer);
        let first_attachment = draw.attachments().next();
        let selects_viewport = draw.pipeline.selects_viewport();
        let measuring = !draw.pipeline_statistics.is_empty();
        let v = draw.viewport;
        let ordered_vertices = super::software::requires_primitive_order(draw);
        let empty = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let (bounds, scissor) = Self::raster_clip(draw, scopes)
            .or_else(|| ordered_vertices.then_some((empty, empty)))
            .map_or((None, None), |(bounds, scissor)| {
                (Some(bounds), Some(scissor))
            });
        let empty_scissor =
            scissor.is_some_and(|rect| rect.left >= rect.right || rect.top >= rect.bottom);
        let empty_viewport = !selects_viewport && (v.width == 0.0 || v.height == 0.0);
        // Empty raster coverage still runs pre-raster invocations with
        // observable side effects, including expanded wave collectives.
        let raster_empty = !draw.raster_enabled
            || !measuring && (bounds.is_none() || empty_scissor || empty_viewport);
        let capture_only = draw.geometry.is_some_and(|geometry| {
            geometry
                .pipeline
                .stream_output()
                .is_some_and(|layout| layout.rasterized_stream.is_none() || raster_empty)
        });
        let writes = raster_empty && Self::has_expanded_writes(draw);
        if !ordered_vertices && (capture_only || writes) {
            if indirect.is_some_and(|args| args.output_layer[1] != 0) {
                return Ok(());
            }
            if let Some(arguments) = indirect.filter(|args| args.inline_software.is_some())
                && self.can_encode_geometry_stream(draw)
            {
                self.flush()?;
                return self.render_geometry_capture_without_raster(
                    draw,
                    &arguments.buffer,
                    arguments.offset,
                );
            }
            let capture = Draw {
                viewport: Viewport {
                    x: 0.,
                    y: 0.,
                    width: 1.,
                    height: 1.,
                    near: 0.,
                    far: 1.,
                },
                range: draw.range.clone(),
                instances: draw.instances.clone(),
                raster: draw.raster.clone(),
                ..*draw
            };
            input::validate(&capture, &self.limits, &mut self.modern.scanned, 32, false)?;
            if let Some(pass) = capture.tessellation {
                return self.run_tessellation(&capture, pass, scopes, geometry_bounds, false);
            }
            if let Some(geometry) = capture.geometry {
                return self.run_geometry(&capture, geometry, scopes, false, geometry_bounds);
            }
        }
        let wide_varyings =
            draw.pipeline.varying_count > self.limits.max_inter_stage_shader_variables;
        let Some(bounds) = bounds else {
            return Ok(());
        };
        let samples = first_attachment.map_or(1, Image::sample_count);
        let captured = indirect.is_some_and(|args| args.captured.is_some());
        let inline_software = indirect.is_some_and(|args| args.inline_software.is_some());
        if inline_software
            || output_layer[0] > 1
            || self.uses_software_raster(draw, scopes, captured)
        {
            if indirect.is_some_and(|args| {
                !args.bounds_geometry && args.captured.is_none() && args.inline_software.is_none()
            }) || remap.is_some()
            {
                return Err(RenderError::Unsupported);
            }
            for attachment in draw.attachments() {
                if attachment.leased() {
                    return Err(RenderError::WouldBlock);
                }
                if attachment.bounds() != bounds || attachment.sample_count() != samples {
                    return Err(RenderError::InvalidCall);
                }
            }
            if !measuring && !ordered_vertices && (empty_scissor || empty_viewport) {
                return Ok(());
            }
            let rasterize = draw.raster_enabled;
            if !inline_software && let Some(pass) = draw.tessellation {
                input::validate(draw, &self.limits, &mut self.modern.scanned, 32, false)?;
                return self.run_tessellation(draw, pass, scopes, geometry_bounds, rasterize);
            }
            if !inline_software && let Some(geometry) = draw.geometry {
                input::validate(draw, &self.limits, &mut self.modern.scanned, 32, false)?;
                return self.run_geometry(draw, geometry, scopes, rasterize, geometry_bounds);
            }
            let captured = indirect
                .and_then(|args| Some((args.captured.as_ref()?, &args.buffer, args.primitive_ids)));
            let inline = indirect.and_then(|args| {
                Some(InlineArguments {
                    buffer: &args.buffer,
                    offset: args.offset,
                    kind: args.inline_software.as_ref()?,
                })
            });
            let guest_bounds = if captured.is_none() {
                geometry_bounds
            } else {
                None
            };
            if !rasterize || empty_scissor || empty_viewport {
                let frontend = Draw {
                    targets: [None; crate::graphics::modern::COLOR_TARGET_SLOTS],
                    depth: None,
                    range: draw.range.clone(),
                    instances: draw.instances.clone(),
                    raster: draw.raster.clone(),
                    ..*draw
                };
                let empty = Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                return self.render_software(
                    &frontend,
                    empty,
                    scopes,
                    captured,
                    guest_bounds,
                    (inline, output_layer),
                );
            }
            return self.render_software(
                draw,
                scissor.unwrap(),
                scopes,
                captured,
                guest_bounds,
                (inline, output_layer),
            );
        }
        if !matches!(samples, 1 | 4)
            || draw
                .targets
                .iter()
                .skip(self.limits.max_color_attachments as usize)
                .any(Option::is_some)
        {
            return Err(RenderError::Unsupported);
        }
        let features = self.features;
        let mut colors = [None; COLOR_TARGET_SLOTS];
        let mut attachment_bytes = 0u32;
        let target_components = draw.pipeline.pixel_target_components();
        for (slot, target) in draw.targets.iter().enumerate() {
            let Some(target) = target else {
                continue;
            };
            let format =
                native_color_format(target.format(), features).ok_or(RenderError::Unsupported)?;
            if let Some(component) = target_components[slot] {
                use crate::shaders::dxbc::ComponentType;
                let sample = format.sample_type(None, Some(features));
                if !matches!(
                    (component, sample),
                    (
                        ComponentType::Float,
                        Some(wgpu::TextureSampleType::Float { .. })
                    ) | (ComponentType::Uint, Some(wgpu::TextureSampleType::Uint))
                        | (ComponentType::Sint, Some(wgpu::TextureSampleType::Sint))
                ) {
                    return Err(RenderError::InvalidCall);
                }
            }
            let flags = format.guaranteed_format_features(features).flags;
            if draw.raster.blend.is_some()
                && !flags.contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
            {
                return Err(RenderError::Unsupported);
            }
            attachment_bytes =
                native_color_bytes(attachment_bytes, format).ok_or(RenderError::Unsupported)?;
            colors[slot] = Some(format);
        }
        if attachment_bytes > self.limits.max_color_attachment_bytes_per_sample {
            return Err(RenderError::Unsupported);
        }
        for attachment in draw.attachments() {
            if attachment.leased() {
                return Err(RenderError::WouldBlock);
            }
            if attachment.bounds() != bounds || attachment.sample_count() != samples {
                return Err(RenderError::InvalidCall);
            }
        }
        if draw.targets.iter().enumerate().any(|(slot, target)| {
            target.is_some_and(|target| {
                draw.targets[..slot]
                    .iter()
                    .flatten()
                    .any(|other| target.id() == other.id())
            })
        }) {
            return Err(RenderError::InvalidCall);
        }
        if draw.alpha_to_coverage
            && samples > 1
            && !draw.pipeline.writes_coverage()
            && (draw.targets[0].is_none() || draw.pipeline.pixel_target_write_masks()[0] & 8 == 0)
        {
            return Err(RenderError::Unsupported);
        }
        if empty_scissor {
            return Ok(());
        }
        let scissor = scissor.unwrap();
        let depth_format = if let Some(depth) = draw.depth {
            if !depth.format().attachment_depth()
                || draw.raster.stencil.is_some() && !depth.format().has_stencil()
            {
                return Err(RenderError::InvalidCall);
            }
            Some(image::format(depth)?)
        } else {
            None
        };
        let physical_streams = self.limits.max_vertex_buffers;
        if let Some(pass) = draw.tessellation {
            input::validate(draw, &self.limits, &mut self.modern.scanned, 32, false)?;
            return self.run_tessellation(draw, pass, scopes, geometry_bounds, true);
        }
        if let Some(geometry) = draw.geometry {
            input::validate(draw, &self.limits, &mut self.modern.scanned, 32, false)?;
            return self.run_geometry(draw, geometry, scopes, true, geometry_bounds);
        }
        let overflow = draw.pipeline.inputs.len() > physical_streams as usize;
        let raw_pull = indirect.and_then(|args| args.raw_pull);
        let pull_varyings = wide_varyings && captured;
        let pulled = raw_pull.is_some()
            || pull_varyings
            || input::needs_vertex_pull(&draw.pipeline.inputs, &self.limits);
        let available_streams = if overflow {
            guest_streams(&self.limits)
        } else {
            physical_streams
        };
        let validated = if raw_pull.is_some() {
            input::validate_raw_indirect(draw, &self.limits, &mut self.modern.scanned)?
        } else {
            input::validate(
                draw,
                &self.limits,
                &mut self.modern.scanned,
                available_streams,
                indirect.is_none() && remap.is_none(),
            )?
        };
        if raw_pull.is_none()
            && (overflow
                || validated.repair
                || validated.gather
                || (!already_packed
                    && ((pulled && !pull_varyings) || draw.pipeline.has_stepped_instances())))
        {
            let mut cache = std::mem::take(&mut self.modern.packed);
            let packed = cache.prepare(self, draw, validated.vertices, validated.gather);
            self.modern.packed = cache;
            let packed = packed?;
            return self.render_with_index_remap(
                &packed.draw(draw),
                scopes,
                indirect,
                packed.remapped().or(remap),
                (true, output_layer),
            );
        }
        let (texture_limits, sampled_atlas) = self.raw_shader_textures(draw, raw_pull);
        textures::validate(draw, &texture_limits, self.features, sampled_atlas)?;
        let storage_textures = self.pixel_texture_inputs(draw, textures::GROUP)?;
        let remap_ids = remap.and_then(|remap| remap.ids.as_ref());
        let storage_constants = uniforms::storage_bindings(
            draw.pipeline,
            &self.limits,
            pulled,
            remap_ids.is_some(),
            pull_varyings,
            raw_pull,
            storage_textures.as_ref().map_or([0; 2], |inputs| {
                [inputs.atomic_buffer_count(), inputs.uniform_count()]
            }),
        )?;
        self.prepare_raster_buffer_srvs(draw, 0..2)?;
        self.realize_pixel_textures(storage_textures.as_ref())?;
        let counters = self.prepare_pixel_uavs(draw)?;
        let mut key = pipeline::Key::new(
            draw,
            validated.strides,
            depth_format,
            samples,
            colors,
            ([remap_ids.is_some(), pulled, pull_varyings], sampled_atlas),
            storage_constants,
        );
        key.raw_pull = raw_pull;
        key.demand_vertex = indirect.and_then(|args| args.demand_vertex);
        key.storage_layout = storage_textures.as_ref().map(typed::Inputs::layout);
        let writable = key.write_masks;
        let bindings = if let Some(recent) = self
            .modern
            .recent
            .iter()
            .flatten()
            .find(|entry| entry.matches(&key, draw, remap_ids, storage_textures.as_ref()))
        {
            recent.clone()
        } else {
            let new =
                Rc::new(self.modern_bindings(key, draw, remap_ids, storage_textures.as_ref())?);
            self.modern.recent.rotate_right(1);
            self.modern.recent[0] = Some(new.clone());
            new
        };
        let guarded = draw
            .predicate
            .map(|predicate| self.guard_modern_draw(draw, indirect, predicate))
            .transpose()?;
        let indirect = guarded.as_ref().or(indirect);
        if (!scopes.is_empty() && self.modern.occlusion.full())
            || !self
                .modern
                .pass
                .as_ref()
                .is_some_and(|pass| pass.matches(draw))
            || self.modern.commands.len() >= 100_000
        {
            self.change_modern_target(draw)?;
        }
        self.modern
            .commands
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let ids = if let Some(indirect) = indirect {
            indirect.ids.clone()
        } else {
            self.modern.draw_ids.record(
                &self.device,
                &self.limits,
                draw,
                &mut self.stats.geometry_bytes_uploaded,
            )?
        };
        let occlusion_run = self.record_occlusion(scopes)?;
        let pass = self.modern.pass.as_mut().unwrap();
        if let Some(textures) = &bindings.textures
            && self
                .modern
                .commands
                .last()
                .and_then(|command| command.bindings.textures.as_ref())
                .is_none_or(|previous| !Rc::ptr_eq(textures, previous))
        {
            pass.sampled.extend(textures.images());
        }
        let auxiliary = bindings
            .pulled
            .clone()
            .or_else(|| remap_ids.map(|ids| ids.group.clone()));
        let storage_bindings = storage_textures
            .is_some()
            .then(|| bindings.textures.clone())
            .flatten();
        self.modern.commands.push(Command {
            bindings,
            occlusion_run,
            index_remap: auxiliary,
            viewport: draw.viewport,
            range: draw.range.clone(),
            indirect: indirect.cloned(),
            base_vertex: draw.base_vertex,
            instances: draw.instances.clone(),
            ids,
            scissor,
            stencil: if draw.raster.stencil.is_some() {
                draw.stencil_reference
            } else {
                0
            },
            blend: draw
                .color_outputs
                .iter()
                .any(|output| output.blend.is_some())
                .then(|| {
                    let [r, g, b, a] = draw.blend_constant.map(f64::from);
                    wgpu::Color { r, g, b, a }
                }),
        });
        for ((mask, image), color) in writable.into_iter().zip(draw.targets).zip(&pass.colors) {
            if mask != 0
                && let (Some(image), Some(color)) = (image, color)
            {
                color.resident.revision.set(image.mark_gpu_write());
            }
        }
        if let (Some(z), Some((_, resident))) = (draw.depth, &pass.depth)
            && (draw.raster.depth_write
                || draw
                    .raster
                    .stencil
                    .is_some_and(crate::graphics::StencilState::writes)
                || draw
                    .raster
                    .ccw_stencil
                    .is_some_and(crate::graphics::StencilState::writes))
        {
            resident.revision.set(z.mark_gpu_write());
        }
        if !draw.pipeline.pixel_uavs.is_empty() || storage_textures.is_some() {
            let typed = storage_bindings
                .as_ref()
                .and_then(|bindings| bindings.typed.as_ref());
            self.flush_modern_with_uavs(counters.as_ref(), typed);
            self.mark_pixel_uavs(draw);
            self.mark_pixel_textures(draw);
        }
        Ok(())
    }

    fn guard_modern_draw(
        &mut self,
        draw: &Draw<'_>,
        indirect: Option<&IndirectRaster>,
        predicate: &crate::graphics::modern::Predicate,
    ) -> Result<IndirectRaster> {
        use super::predication::Arguments;

        let indexed = draw.indices.is_some()
            && !indirect
                .and_then(|args| args.raw_pull)
                .is_some_and(|pull| pull.index_arity != 0);
        let count = if indexed { 5 } else { 4 };
        if let Some(indirect) = indirect {
            let arguments = self.guard_arguments(
                predicate,
                Arguments::Indirect {
                    buffer: &indirect.buffer,
                    offset: indirect.offset,
                    count,
                },
            )?;
            return Ok(IndirectRaster {
                buffer: arguments,
                offset: 0,
                ids: indirect.ids.clone(),
                bounds_geometry: false,
                captured: None,
                primitive_ids: CapturedPrimitiveIds::default(),
                raw_pull: indirect.raw_pull,
                demand_vertex: indirect.demand_vertex,
                inline_software: None,
                output_layer: [0; 2],
            });
        }
        if draw.instances.start != 0
            && !self
                .features
                .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
        {
            return Err(RenderError::Unsupported);
        }
        let words = [
            draw.range.end - draw.range.start,
            draw.instances.end - draw.instances.start,
            draw.range.start,
            if indexed {
                draw.base_vertex as u32
            } else {
                draw.instances.start
            },
            draw.instances.start,
        ];
        let buffer =
            self.guard_arguments(predicate, Arguments::Direct(&words[..count as usize]))?;
        let ids = self.modern.draw_ids.record(
            &self.device,
            &self.limits,
            draw,
            &mut self.stats.geometry_bytes_uploaded,
        )?;
        Ok(IndirectRaster {
            buffer,
            offset: 0,
            ids,
            bounds_geometry: false,
            captured: None,
            primitive_ids: CapturedPrimitiveIds::default(),
            raw_pull: None,
            demand_vertex: None,
            inline_software: None,
            output_layer: [0; 2],
        })
    }

    fn change_modern_target(&mut self, draw: &Draw<'_>) -> Result<()> {
        let folded_slot = if self.modern.pass.is_none() && self.commands.is_empty() {
            self.batch.as_ref().and_then(|batch| {
                batch
                    .depth
                    .is_none()
                    .then(|| {
                        draw.targets.iter().position(|target| {
                            target.is_some_and(|target| {
                                batch.target == target.id()
                                    && batch.color.revision.get() == target.revision()
                            })
                        })
                    })
                    .flatten()
            })
        } else {
            None
        };
        if folded_slot.is_none() {
            self.flush()?;
        }
        let depth = draw
            .depth
            .map(|depth| {
                self.realize(depth, false)
                    .map(|resident| (depth.id(), resident))
            })
            .transpose()?;
        let mut colors: [Option<ColorAttachment>; COLOR_TARGET_SLOTS] = Default::default();
        for (slot, image) in draw.targets.into_iter().enumerate() {
            if let Some(image) = image {
                colors[slot] = Some(ColorAttachment {
                    id: image.id(),
                    resident: self.realize(image, false)?,
                    clear: None,
                });
            }
        }
        if let Some(slot) = folded_slot
            && let Some(batch) = self.batch.take()
        {
            colors[slot] = Some(ColorAttachment {
                id: batch.target,
                resident: batch.color,
                clear: batch.color_clear,
            });
        }
        self.modern.pass = Some(Pass {
            colors,
            depth,
            sampled: HashSet::new(),
        });
        Ok(())
    }

    fn modern_bindings(
        &mut self,
        key: pipeline::Key,
        draw: &Draw<'_>,
        remap: Option<&input::pack::OriginalIds>,
        storage_textures: Option<&typed::Inputs<'_>>,
    ) -> Result<Bindings> {
        let (pipeline, [constants, textures]) =
            self.modern.pipeline(&key, draw.pipeline, &self.device)?;
        // Sampling a pending write may submit the earlier pass before this draw is recorded.
        let textures = textures
            .as_ref()
            .map(|layout| self.modern_textures(draw, layout, storage_textures, key.sampled_atlas))
            .transpose()?;
        let mut buffer = |data: &BufferData, offset| -> Result<Binding> {
            let (source, buffer) = match data {
                BufferData::Host(bytes) => (
                    Source::Host(Rc::downgrade(bytes)),
                    self.bind_program_buffer(bytes)?,
                ),
                BufferData::Device(memory) => (
                    Source::Device(memory.id(), memory.downgrade()),
                    self.realize_buffer_memory(memory)?,
                ),
            };
            Ok(Binding {
                source,
                offset,
                buffer,
            })
        };
        let streams = if key.raw_pull.is_some() {
            Vec::new()
        } else {
            draw.pipeline
                .inputs
                .iter()
                .map(|input| {
                    let stream = draw.streams[input.slot as usize].as_ref().unwrap();
                    buffer(&stream.data, stream.byte_offset)
                })
                .collect::<Result<Vec<_>>>()?
        };
        let index = draw
            .indices
            .filter(|_| !key.raw_pull.is_some_and(|pull| pull.index_arity != 0))
            .map(|indices| Ok((buffer(&indices.data, indices.byte_offset)?, indices.format)))
            .transpose()?;
        let raw_inputs = key
            .raw_pull
            .map(|pull| self.bind_raw_pulled_inputs(draw, pull.mode, pull.index_arity))
            .transpose()?;
        let pulled = if let Some(raw) = &raw_inputs {
            Some(raw.group.clone())
        } else {
            key.pulled
                .then(|| self.bind_pulled_inputs(draw, remap, key.pull_varyings))
                .transpose()?
        };
        let uniforms = constants
            .as_ref()
            .map(|layout| self.bind_draw_uniforms(layout, draw))
            .transpose()?;
        let pulled_indices = remap.filter(|_| key.pulled).map(|ids| ids.group.clone());
        Ok(Bindings {
            key,
            owner: Rc::downgrade(draw.pipeline),
            pipeline,
            streams,
            index,
            uniforms,
            textures,
            pulled,
            pulled_indices,
            raw_inputs,
        })
    }

    pub(super) fn flush_modern(&mut self) {
        self.flush_modern_with_uavs(None, None);
    }

    fn flush_modern_with_uavs(
        &mut self,
        counters: Option<&super::compute::CounterCopies>,
        typed: Option<&typed::Resources>,
    ) {
        let Some(batch) = self.modern.pass.take() else {
            return;
        };
        if self.modern.commands.is_empty()
            && batch
                .colors
                .iter()
                .flatten()
                .all(|color| color.clear.is_none())
        {
            return;
        }
        self.modern.draw_ids.flush(&self.queue);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(counters) = counters {
            counters.transfer(&mut encoder, true);
        }
        if let Some(typed) = typed {
            typed.copy_in(&mut encoder);
        }
        {
            let colors = batch.colors.each_ref().map(|color| {
                color
                    .as_ref()
                    .map(|color| color.resident.color_attachment(color.clear))
            });
            let color_count = colors
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |slot| slot + 1);
            let depth =
                batch
                    .depth
                    .as_ref()
                    .map(|(_, depth)| wgpu::RenderPassDepthStencilAttachment {
                        view: &depth.gpu.view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: depth.gpu.texture.format().has_stencil_aspect().then_some(
                            wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        ),
                    });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Direct3D modern draws"),
                color_attachments: &colors[..color_count],
                depth_stencil_attachment: depth,
                occlusion_query_set: self.modern.occlusion.query_set(),
                ..Default::default()
            });
            let mut bindings = None;
            let mut pipeline = None;
            let mut streams = [None; input::INPUT_SLOTS];
            let mut index_binding = None;
            let mut constants = None;
            let mut textures = None;
            let mut ids = None;
            let mut index_remap = None;
            let mut viewport = None;
            let mut scissor = None;
            let mut blend = None;
            let mut stencil = 0;
            let mut query = None;
            for command in &self.modern.commands {
                if command.occlusion_run != query {
                    if query.is_some() {
                        pass.end_occlusion_query();
                    }
                    query = command.occlusion_run;
                    if let Some(index) = query {
                        pass.begin_occlusion_query(index);
                    }
                }
                if bindings != Some(Rc::as_ptr(&command.bindings)) {
                    let current = &command.bindings;
                    if pipeline != Some(&current.pipeline) {
                        pass.set_pipeline(&current.pipeline);
                        pipeline = Some(&current.pipeline);
                        constants = None;
                        textures = None;
                        ids = None;
                        index_remap = None;
                    }
                    for (slot, (stream, bound)) in current
                        .streams
                        .iter()
                        .filter(|_| current.pulled.is_none())
                        .zip(&mut streams)
                        .enumerate()
                    {
                        let buffer = Some((&stream.buffer, stream.offset));
                        if *bound != buffer {
                            pass.set_vertex_buffer(slot as u32, stream.slice());
                            *bound = buffer;
                        }
                    }
                    if let Some((index, width)) = &current.index {
                        let buffer = Some((&index.buffer, index.offset, *width));
                        if index_binding != buffer {
                            pass.set_index_buffer(index.slice(), pipeline::index_format(*width));
                            index_binding = buffer;
                        }
                    }
                    if let Some(uniforms) = &current.uniforms
                        && constants != Some(&uniforms.group)
                    {
                        pass.set_bind_group(0, &uniforms.group, &[]);
                        constants = Some(&uniforms.group);
                    }
                    if let Some(bound) = &current.textures
                        && textures != Some(&bound.group)
                    {
                        pass.set_bind_group(textures::GROUP, &bound.group, &[]);
                        textures = Some(&bound.group);
                    }
                    bindings = Some(Rc::as_ptr(current));
                }
                if viewport != Some(command.viewport) {
                    let v = command.viewport;
                    pass.set_viewport(v.x, v.y, v.width, v.height, v.near, v.far);
                    viewport = Some(v);
                }
                if scissor != Some(command.scissor) {
                    let r = command.scissor;
                    pass.set_scissor_rect(r.left, r.top, r.right - r.left, r.bottom - r.top);
                    scissor = Some(r);
                }
                if stencil != command.stencil {
                    pass.set_stencil_reference(command.stencil);
                    stencil = command.stencil;
                }
                if let Some(color) = command.blend
                    && blend != Some(color)
                {
                    pass.set_blend_constant(color);
                    blend = Some(color);
                }
                if let Some(binding) = &command.ids {
                    let current = Some(Rc::as_ptr(binding));
                    if ids != current {
                        pass.set_bind_group(1, &binding.group, &[binding.offset()]);
                        ids = current;
                    }
                }
                if let Some(group) = &command.index_remap
                    && index_remap != Some(group)
                {
                    pass.set_bind_group(3, group, &[]);
                    index_remap = Some(group);
                }
                if let Some(indirect) = &command.indirect {
                    if command.bindings.index.is_some() {
                        pass.draw_indexed_indirect(&indirect.buffer, indirect.offset);
                    } else {
                        pass.draw_indirect(&indirect.buffer, indirect.offset);
                    }
                } else if command.bindings.index.is_some() {
                    pass.draw_indexed(
                        command.range.clone(),
                        command.base_vertex,
                        command.instances.clone(),
                    );
                } else {
                    pass.draw(command.range.clone(), command.instances.clone());
                }
            }
            if query.is_some() {
                pass.end_occlusion_query();
            }
        }
        self.modern.occlusion.resolve(&self.device, &mut encoder);
        if let Some(counters) = counters {
            counters.transfer(&mut encoder, false);
        }
        if let Some(typed) = typed {
            typed.copy_out(&mut encoder);
        }
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        self.stats.draws += self.modern.commands.len() as u64;
        self.modern.commands.clear();
        self.modern.prune_bindings();
        self.modern.draw_ids.retire();
    }
}
