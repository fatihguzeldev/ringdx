mod buffer_target;
mod draw_ids;
mod input;
mod occlusion;
mod pipeline;
mod srv;
pub(super) mod textures;
mod uav;
pub(in crate::webgpu) mod uniforms;

pub(super) use input::guest_streams;

use super::{Renderer, Resident, Result, compute::typed, image};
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
    indirect_ids: Option<wgpu::ComputePipeline>,
    draw_auto: Option<wgpu::ComputePipeline>,
    index_remap_layout: Option<wgpu::BindGroupLayout>,
    texture_cache: textures::Cache,
    occlusion: occlusion::State,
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
                .streams
                .iter()
                .zip(&draw.pipeline.inputs)
                .all(|(bound, input)| {
                    let stream = draw.streams[input.slot as usize].as_ref().unwrap();
                    bound.matches(&stream.data, stream.byte_offset)
                })
            && match (&self.index, draw.indices) {
                (None, None) => true,
                (Some((bound, width)), Some(index)) => {
                    *width == index.format && bound.matches(&index.data, index.byte_offset)
                }
                _ => false,
            }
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

    pub(super) fn prune_bindings(&mut self) {
        self.texture_cache.retain(textures::Bindings::live);
        self.uniforms.prune_bindings();
        self.packed.prune();
        for recent in &mut self.recent {
            if recent.as_ref().is_some_and(|entry| {
                entry.owner.strong_count() == 0
                    || entry.streams.iter().any(|stream| !stream.live())
                    || entry.index.as_ref().is_some_and(|(index, _)| !index.live())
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
            || draw.pipeline.selects_viewport()
            || draw.pipeline.pulls_interpolation
            || draw.pipeline.reads_primitive_id
            || draw.pipeline.clips_or_culls()
            || draw.pipeline.requires_serial_pixel_fences()
            || draw.pipeline.requires_quad_for_subroutines()
            || (wide_varyings && !capture_stage && !captured)
            || software_depth_clip
            || software_lines
            || wireframe
            || software_viewport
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
            || self.exceeds_native_color_budget(draw)
            || !captured
                && super::compute::capture_buffers::requires_individual_paging(
                    draw.pipeline.buffer_srvs[0].iter().copied(),
                    draw.buffer_srvs[0],
                    &self.limits,
                )
            || uniforms::needs_buffer_packing(draw, self, wide_varyings && captured)
    }

    fn needs_cpu_indirect(&self, draw: &Draw<'_>, scopes: &[BufferMemory]) -> bool {
        draw.tessellation.is_some()
            || draw.geometry.is_some()
            || draw.pipeline.has_stepped_instances()
            || self.uses_software_raster(draw, scopes, false)
    }

    pub(super) async fn render_indirect_with_readback(
        &mut self,
        draw: &Draw<'_>,
        arguments: &BufferMemory,
        offset: u32,
        scopes: &[BufferMemory],
    ) -> Result<()> {
        if !self.needs_cpu_indirect(draw, scopes)
            || arguments.is_initial_zero()
            || arguments.cpu_contents().is_some()
        {
            return self.render_indirect(draw, arguments, offset, scopes);
        }
        self.live()?;
        let range = indirect_argument_range(draw, arguments, offset)?;
        let bytes = self
            .read_buffer_region(arguments, offset, range.end - range.start)
            .await?;
        self.render_indirect_arguments(draw, &bytes, scopes)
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
        let packet = Draw {
            range: range(word(2), word(0))?,
            instances: range(word(if indexed { 4 } else { 3 }), word(1))?,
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
        let indexed = draw.indices.is_some();
        let size = range.end - range.start;
        let cpu = arguments.cpu_contents();
        if self.needs_cpu_indirect(draw, scopes)
            || cpu.is_some()
                && (draw.pipeline.inputs().len() > self.limits.max_vertex_buffers as usize
                    || input::needs_vertex_pull(draw.pipeline.inputs(), &self.limits))
        {
            if arguments.is_initial_zero() {
                return Ok(());
            }
            let data = cpu.ok_or(RenderError::Unsupported)?;
            return self.render_indirect_arguments(
                draw,
                &data[range.start as usize..range.end as usize],
                scopes,
            );
        }
        if draw.pipeline.inputs().len() > self.limits.max_vertex_buffers as usize
            || !self
                .features
                .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
        {
            return Err(RenderError::Unsupported);
        }

        let buffer = self.realize_buffer_memory(arguments)?;
        let ids = if draw.pipeline.uses_vertex_id() || draw.pipeline.uses_instance_id() {
            self.flush()?;
            let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
            let start = u64::from(offset) / alignment * alignment;
            let words = ((u64::from(offset) - start) / 4) as u32;
            let source_size = u64::from(words * 4 + size);
            let parameters = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D indirect draw argument location"),
                    contents: bytemuck::bytes_of(&[words, u32::from(indexed), 0, 0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let values = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D indirect draw system offsets"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let pipeline = self.modern.indirect_ids.get_or_insert_with(|| {
                let module = self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Direct3D indirect draw system offsets"),
                        source: wgpu::ShaderSource::Wgsl(
                            include_str!("modern/indirect_ids.wgsl").into(),
                        ),
                    });
                self.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D indirect draw system offsets"),
                        module: &module,
                        entry_point: Some("prepare_ids"),
                        cache: None,
                        layout: None,
                        compilation_options: Default::default(),
                    })
            });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D indirect draw system offset resources"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &buffer,
                            offset: start,
                            size: wgpu::BufferSize::new(source_size),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: values.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: parameters.as_entire_binding(),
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
            Some(self.modern.draw_ids.gpu_binding(&self.device, &values))
        } else {
            None
        };
        self.render_modern_draw(
            draw,
            scopes,
            Some(&IndirectRaster {
                buffer,
                offset: u64::from(offset),
                ids,
                bounds_geometry: false,
                captured: None,
                primitive_ids: CapturedPrimitiveIds::default(),
            }),
        )
    }

    pub(super) fn render_auto(
        &mut self,
        draw: &Draw<'_>,
        cursor: &BufferMemory,
        [offset, stride, bytes]: [u32; 3],
        scopes: &[BufferMemory],
    ) -> Result<()> {
        self.live()?;
        if cursor.size() != 4 || stride == 0 {
            return Err(RenderError::InvalidCall);
        }
        let capacity = bytes.saturating_sub(offset) / stride;
        if capacity == 0 {
            return Ok(());
        }
        self.flush()?;
        let filled = self.realize_buffer_memory(cursor)?;
        let arguments = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D DrawAuto arguments"),
            size: 16,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::STORAGE,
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
            }),
        )
    }

    pub(super) fn render_modern_draw(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        indirect: Option<&IndirectRaster>,
    ) -> Result<()> {
        let buffer_targets = draw.geometry.is_none()
            && draw.tessellation.is_none()
            && draw.buffer_targets.iter().any(Option::is_some);
        if buffer_targets {
            self.copy_buffer_targets(draw, true)?;
        }
        self.render_with_index_remap(draw, scopes, indirect, None, false)?;
        if buffer_targets {
            self.copy_buffer_targets(draw, false)?;
        }
        Ok(())
    }

    fn render_with_index_remap(
        &mut self,
        draw: &Draw<'_>,
        scopes: &[BufferMemory],
        indirect: Option<&IndirectRaster>,
        remap: Option<&input::pack::Remapped>,
        already_packed: bool,
    ) -> Result<()> {
        self.live()?;
        if draw.range.start > draw.range.end
            || draw.instances.start > draw.instances.end
            || !draw.depth_bias_slope.is_finite()
            || !draw.depth_bias_clamp.is_finite()
        {
            return Err(RenderError::InvalidCall);
        }
        if indirect.is_none() && (draw.range.is_empty() || draw.instances.is_empty()) {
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
        let bounds = first_attachment.map(Image::bounds).or_else(|| {
            (!draw.pipeline.pixel_uavs.is_empty()
                || !draw.pipeline.pixel_storage_textures.is_empty()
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
                    let x = draw.viewport.x.floor();
                    let y = draw.viewport.y.floor();
                    Rect {
                        left: bound(x),
                        top: bound(y),
                        right: bound(x + draw.viewport.width.floor()),
                        bottom: bound(y + draw.viewport.height.floor()),
                    }
                })
        });
        let v = draw.viewport;
        let right = v.x + v.width;
        let bottom = v.y + v.height;
        let scissor = bounds.map(|bounds| {
            if selects_viewport {
                return super::software::regions_bounds(draw, bounds);
            }
            let rect = draw.scissor.unwrap_or(bounds);
            Rect {
                left: rect.left.max(bounds.left).max(v.x.floor() as u32),
                top: rect.top.max(bounds.top).max(v.y.floor() as u32),
                right: rect.right.min(bounds.right).min(right.floor() as u32),
                bottom: rect.bottom.min(bounds.bottom).min(bottom.floor() as u32),
            }
        });
        let empty_scissor =
            scissor.is_some_and(|rect| rect.left >= rect.right || rect.top >= rect.bottom);
        let empty_viewport = !selects_viewport && (v.width == 0.0 || v.height == 0.0);
        if let Some(geometry) = draw.geometry
            && geometry.pipeline.stream_output().is_some_and(|layout| {
                layout.rasterized_stream.is_none()
                    || if measuring {
                        !draw.raster_enabled
                    } else {
                        bounds.is_none() || empty_scissor || empty_viewport
                    }
            })
        {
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
            return self.run_geometry(&capture, geometry, scopes, false, geometry_bounds);
        }
        let wide_varyings =
            draw.pipeline.varying_count > self.limits.max_inter_stage_shader_variables;
        let Some(bounds) = bounds else {
            return Ok(());
        };
        let samples = first_attachment.map_or(1, Image::sample_count);
        let captured = indirect.is_some_and(|args| args.captured.is_some());
        if self.uses_software_raster(draw, scopes, captured) {
            if indirect.is_some_and(|args| !args.bounds_geometry && args.captured.is_none())
                || remap.is_some()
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
            if !measuring && (empty_scissor || empty_viewport) {
                return Ok(());
            }
            let rasterize = !measuring || draw.raster_enabled;
            if let Some(pass) = draw.tessellation {
                input::validate(draw, &self.limits, &mut self.modern.scanned, 32, false)?;
                return self.run_tessellation(draw, pass, scopes, geometry_bounds, rasterize);
            }
            if let Some(geometry) = draw.geometry {
                input::validate(draw, &self.limits, &mut self.modern.scanned, 32, false)?;
                return self.run_geometry(draw, geometry, scopes, rasterize, geometry_bounds);
            }
            let captured = indirect
                .and_then(|args| Some((args.captured.as_ref()?, &args.buffer, args.primitive_ids)));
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
                return self.render_software(&frontend, empty, scopes, captured, guest_bounds);
            }
            return self.render_software(draw, scissor.unwrap(), scopes, captured, guest_bounds);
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
        let pull_varyings = wide_varyings && captured;
        let pulled = pull_varyings || input::needs_vertex_pull(&draw.pipeline.inputs, &self.limits);
        let available_streams = if overflow {
            guest_streams(&self.limits)
        } else {
            physical_streams
        };
        let validated = input::validate(
            draw,
            &self.limits,
            &mut self.modern.scanned,
            available_streams,
            indirect.is_none() && remap.is_none(),
        )?;
        if overflow
            || validated.repair
            || validated.gather
            || (!already_packed
                && ((pulled && !pull_varyings) || draw.pipeline.has_stepped_instances()))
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
                true,
            );
        }
        let sampled_atlas = textures::draw_atlas(
            draw,
            draw.pipeline.textures(),
            draw.pipeline.sample_pairs(),
            &self.limits,
            self.features,
        );
        textures::validate(draw, &self.limits, self.features, sampled_atlas)?;
        self.prepare_raster_buffer_srvs(draw, 0..2)?;
        let storage_textures = self.prepare_pixel_textures(draw, textures::GROUP)?;
        let remap_ids = remap.and_then(|remap| remap.ids.as_ref());
        let storage_constants = uniforms::storage_bindings(
            draw.pipeline,
            &self.limits,
            pulled,
            remap_ids.is_some(),
            pull_varyings,
            storage_textures.as_ref().map_or([0; 2], |inputs| {
                [inputs.atomic_buffer_count(), inputs.uniform_count()]
            }),
        )?;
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

        let indexed = draw.indices.is_some();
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
        let streams = draw
            .pipeline
            .inputs
            .iter()
            .map(|input| {
                let stream = draw.streams[input.slot as usize].as_ref().unwrap();
                buffer(&stream.data, stream.byte_offset)
            })
            .collect::<Result<Vec<_>>>()?;
        let index = draw
            .indices
            .map(|indices| Ok((buffer(&indices.data, indices.byte_offset)?, indices.format)))
            .transpose()?;
        let pulled = key
            .pulled
            .then(|| self.bind_pulled_inputs(draw, remap, key.pull_varyings))
            .transpose()?;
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
