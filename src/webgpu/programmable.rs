mod gather;
mod geometry;
mod pipeline;
mod polygon;
mod rebase;
mod reuse;
pub(super) mod textures;
mod uniforms;
pub(super) mod upload;

use super::{Renderer, Resident, Result, attachment, image, ops};
use crate::graphics::{
    Compare, Image, PixelFormat, Rect, RenderError,
    programmable::{Backend, Draw, PreparedDraw, Viewport},
};
use crate::shaders::ShaderUniforms;
use std::{cell::OnceCell, collections::HashSet, ops::Range, rc::Rc};
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(super) struct State {
    geometry: geometry::Geometry,
    gather: OnceCell<wgpu::ComputePipeline>,
    patch: OnceCell<wgpu::ComputePipeline>,
    polygon_fetch: OnceCell<wgpu::ComputePipeline>,
    rebased_indices: rebase::IndexCache,
    transient: Option<upload::UploadPages>,
    pipelines: pipeline::Pipelines,
    uniforms: OnceCell<uniforms::Uniforms>,
    textures: textures::Textures,
    batch: Option<Pass>,
    pub(super) clear_surface: Option<Image>,
}
struct Target {
    id: u64,
    resident: Rc<Resident>,
    view: wgpu::TextureView,
    resolve: Option<wgpu::TextureView>,
}
struct Pass {
    colors: Vec<Option<Target>>,
    depth: Option<(Target, bool)>,
    srgb: bool,
    padded: Vec<(wgpu::Texture, wgpu::Texture)>,
    samples: HashSet<u64>,
    commands: Vec<Command>,
    calls: Vec<(usize, Range<u32>)>,
    recent: [Option<reuse::Reuse>; 2],
}
struct Command {
    writes: TargetWrites,
    pipeline: wgpu::RenderPipeline,
    groups: [wgpu::BindGroup; 2],
    constant_offsets: [u32; 3],
    polygon: Option<wgpu::BindGroup>,
    streams: Vec<(u32, wgpu::Buffer, u64)>,
    index: Option<(wgpu::Buffer, u64, wgpu::IndexFormat)>,
    range: Range<u32>,
    base_vertex: i32,
    instances: u32,
    viewport: Viewport,
    scissor: Rect,
    stencil: u32,
    blend_constant: Option<u32>,
}
impl State {
    pub(super) fn cached_pipelines(&self) -> usize {
        self.pipelines.len()
    }
    pub(super) fn sample_resident(&self, image: &Image) -> bool {
        self.textures.contains(image)
    }
    pub(super) fn prune_views(&mut self, resident: impl Fn(&u64) -> bool) {
        self.textures.prune(resident)
    }
    pub(super) fn pending_use(&self, id: u64) -> bool {
        self.batch.as_ref().is_some_and(|p| {
            p.colors.iter().flatten().any(|color| color.id == id)
                || p.depth.as_ref().is_some_and(|(depth, _)| depth.id == id)
                || p.samples.contains(&id)
        })
    }
}
impl Pass {
    fn matches(&self, draw: &Draw) -> bool {
        self.srgb == draw.raster.srgb_write
            && self.depth.as_ref().map(|(z, _)| z.id) == draw.depth.map(Image::id)
            && self
                .colors
                .iter()
                .map(|c| c.as_ref().map(|target| target.id))
                .eq(draw.colors.iter().map(|c| c.as_ref().map(Image::id)))
    }
    // The pass holds resident GPU allocations. The caller still owns the logical images.
    fn targets_current(&self, colors: &[Option<Image>], depth: Option<&Image>) -> bool {
        let current = |image: &Image, target: &Target| {
            !image.leased() && target.resident.revision.get() == image.revision()
        };
        self.colors.iter().zip(colors).all(|(target, image)| {
            target
                .as_ref()
                .zip(image.as_ref())
                .is_none_or(|(t, i)| current(i, t))
        }) && self
            .depth
            .as_ref()
            .zip(depth)
            .is_none_or(|((t, _), i)| current(i, t))
    }

    fn record_call(
        &mut self,
        command: usize,
        range: Range<u32>,
        colors: &[Option<Image>],
        depth: Option<&Image>,
    ) {
        self.calls.push((command, range));
        let writes = &self.commands[command].writes;
        for (i, (target, image)) in self.colors.iter().zip(colors).enumerate() {
            if writes.colors & (1 << i) != 0
                && let Some((target, image)) = target.as_ref().zip(image.as_ref())
            {
                target.resident.revision.set(image.mark_gpu_write());
            }
        }
        if writes.depth
            && let Some(((target, _), image)) = self.depth.as_ref().zip(depth)
        {
            target.resident.revision.set(image.mark_gpu_write());
        }
    }
}
impl State {
    pub(super) fn evict_buffer(&mut self, data: &std::rc::Rc<[u8]>) {
        if let Some(derived) = self.rebased_indices.derived(data) {
            self.geometry.evict(derived);
        }
        self.geometry.evict(data)
    }
    pub(super) fn buffer_resident(&self, data: &std::rc::Rc<[u8]>) -> bool {
        self.geometry.resident(data)
            || self
                .rebased_indices
                .derived(data)
                .is_some_and(|derived| self.geometry.resident(derived))
    }
}
fn validate(draw: &Draw, limits: &wgpu::Limits) -> Result<(Viewport, Rect)> {
    let first = draw
        .colors
        .first()
        .and_then(Option::as_ref)
        .ok_or(RenderError::InvalidCall)?;
    let (w, h, samples) = (first.width(), first.height(), first.sample_count());
    let invalid = || RenderError::InvalidCall;
    if draw.colors.len() > 4
        || draw.colors.len() > limits.max_color_attachments as usize
        || draw.textures.len() != draw.shader.textures().len()
    {
        return Err(invalid());
    }
    for (i, color) in draw
        .colors
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.as_ref().map(|c| (i, c)))
    {
        if !matches!(
            color.format(),
            PixelFormat::Argb8888
                | PixelFormat::Abgr8888
                | PixelFormat::Xrgb8888
                | PixelFormat::Bgr24
        ) {
            return Err(RenderError::Unsupported);
        }
        if (color.width(), color.height(), color.sample_count()) != (w, h, samples)
            || draw.colors[..i]
                .iter()
                .flatten()
                .any(|prev| prev.id() == color.id())
        {
            return Err(invalid());
        }
        if color.leased() {
            return Err(RenderError::WouldBlock);
        }
    }
    if draw.depth.is_some_and(|z| {
        !z.format().is_depth()
            || z.sample_count() != samples
            || z.width() < w
            || z.height() < h
            || samples != 1 && (z.width(), z.height()) != (w, h)
    }) || draw.raster.stencil.is_some()
        && draw.depth.is_none_or(|z| z.format() != PixelFormat::Z24S8)
        || draw.depth.is_none()
            && (draw.raster.depth_write
                || draw.raster.depth_test != Compare::Always
                || draw.shader.depth_output())
    {
        return Err(invalid());
    }
    if draw.depth.is_some_and(Image::leased) {
        return Err(RenderError::WouldBlock);
    }
    for binding in draw.textures {
        if binding.images.iter().any(|i| {
            i.format().is_depth()
                || i.sample_count() != 1
                || draw.colors.iter().flatten().any(|c| c.id() == i.id())
        }) {
            return Err(invalid());
        }
    }
    let viewport = draw.viewport.unwrap_or(Viewport {
        x: 0,
        y: 0,
        width: w,
        height: h,
        near: 0.,
        far: 1.,
    });
    if viewport.width == 0
        || viewport.height == 0
        || viewport.width > w
        || viewport.height > h
        || viewport.x > w - viewport.width
        || viewport.y > h - viewport.height
        || !(0.0..=1.0).contains(&viewport.near)
        || !(viewport.near..=1.0).contains(&viewport.far)
    {
        return Err(invalid());
    }
    let rect = draw.scissor.unwrap_or(super::full(first));
    if rect.left > rect.right || rect.top > rect.bottom {
        return Err(invalid());
    }
    let rect = Rect {
        left: rect.left.min(w),
        right: rect.right.min(w),
        top: rect.top.min(h),
        bottom: rect.bottom.min(h),
    };
    Ok((viewport, rect))
}
impl Backend for Renderer {
    fn gather(
        &mut self,
        input: &crate::graphics::modern::BufferMemory,
        op: crate::graphics::programmable::Gather,
    ) -> Result<crate::graphics::modern::BufferMemory> {
        self.gather_geometry(input, op)
    }
    fn draw(&mut self, draw: &Draw) -> Result<()> {
        self.draw_program(draw, false, None)
    }
    fn draw_prepared(
        &mut self,
        prepared: &Rc<PreparedDraw>,
        range: Range<u32>,
        registers: [&Rc<ShaderUniforms>; 2],
    ) -> Result<()> {
        if self.live().is_ok()
            && let Some(p) = self.program.batch.as_mut()
            && let Some(entry) = p.recent.iter().flatten().find(|entry| {
                entry.matches_prepared(prepared, registers, &range, &p.commands[entry.command])
            })
            && p.targets_current(prepared.colors(), prepared.depth())
        {
            p.record_call(entry.command, range, prepared.colors(), prepared.depth());
            return Ok(());
        }
        self.draw_program(&prepared.packet(range, registers), false, Some(prepared))
    }

    fn draw_transient(&mut self, draw: &Draw) -> Result<()> {
        self.draw_program(draw, true, None)
    }
}
impl Renderer {
    fn draw_program(
        &mut self,
        draw: &Draw,
        transient: bool,
        prepared: Option<&Rc<PreparedDraw>>,
    ) -> Result<()> {
        self.record_program(draw, transient, prepared)
            .inspect_err(|error| {
                self.discard_rejected_draw(*error);
            })
    }

    #[cold]
    fn discard_rejected_draw(&mut self, error: RenderError) {
        if error == RenderError::OutOfMemory {
            // A later allocation may fail after staging earlier streams or banks.
            // Submit previously accepted draws before releasing their upload pages.
            self.flush_program();
            self.program.transient = None;
            if let Some(uniforms) = self.program.uniforms.get_mut() {
                uniforms.discard_uploads();
            }
        }
        self.program.pipelines.retire();
    }

    fn record_program(
        &mut self,
        draw: &Draw,
        transient: bool,
        prepared: Option<&Rc<PreparedDraw>>,
    ) -> Result<()> {
        self.live()?;
        let (viewport, scissor) = validate(draw, &self.limits)?;

        if draw.shader.point_expansion() != draw.points.is_some()
            || draw.points.is_some_and(|p| {
                draw.primitive != crate::graphics::programmable::Assembly::Points
                    || !p.size.is_finite()
                    || !p.min.is_finite()
                    || !p.max.is_finite()
                    || p.size < 0.
                    || p.min < 0.
                    || p.max < p.min
            })
        {
            return Err(RenderError::InvalidCall);
        }
        if draw.range.is_empty()
            || draw.instances == 0
            || scissor.left == scissor.right
            || scissor.top == scissor.bottom
        {
            geometry::layout(draw, &self.limits)?;
            return Ok(());
        }
        let fill = polygon::mode(draw);
        // WebKit silently drops indexed draws with a negative GPU base vertex.
        // Expanded faces and point sprites fetch their own guest indices.
        use crate::graphics::programmable::{Assembly, IndexWidth};
        let strip = matches!(
            draw.primitive,
            Assembly::TriangleStrip | Assembly::LineStrip
        );
        let indices = if let Some(source) = draw.indices
            && fill.is_none()
            && draw.points.is_none()
            && (draw.base_vertex < 0 || strip && source.format == IndexWidth::U16)
        {
            self.program.rebased_indices.normalize(
                source,
                draw.range.clone(),
                draw.base_vertex,
                self.limits.max_buffer_size,
            )?
        } else {
            None
        };
        // Rebased indices use backend-local ranges, which cannot certify the caller's range.
        let prepared = prepared.filter(|_| indices.is_none());
        let normalized;
        let draw = if let Some(indices) = &indices {
            normalized = Draw {
                indices: Some(indices),
                base_vertex: 0,
                range: 0..(draw.range.end - draw.range.start),
                raster: draw.raster.clone(),
                ..*draw
            };
            &normalized
        } else {
            draw
        };
        let reusable =
            !transient && fill.is_none() && draw.points.is_none() && draw.textures.is_empty();
        if reusable
            && let Some(p) = self.program.batch.as_mut()
            && p.matches(draw)
            && p.targets_current(draw.colors, draw.depth)
            && let Some(entry) = p.recent.iter_mut().flatten().find(|entry| {
                let cmd = &p.commands[entry.command];
                cmd.viewport == viewport && cmd.scissor == scissor && entry.matches(draw, cmd)
            })
        {
            if let Some(prepared) = prepared {
                entry.prepared = Rc::downgrade(prepared);
            }
            let command = entry.command;
            p.record_call(command, draw.range.clone(), draw.colors, draw.depth);
            return Ok(());
        }
        let mut inputs = geometry::layout(draw, &self.limits)?;
        let faces = fill
            .map(|_| {
                if self.limits.max_bind_groups < 3
                    || self.limits.max_storage_buffers_per_shader_stage == 0
                {
                    return Err(RenderError::Unsupported);
                }
                polygon::Faces::gather(
                    draw,
                    self.limits
                        .max_buffer_size
                        .min(self.limits.max_storage_buffer_binding_size),
                )
            })
            .transpose()?;
        if let Some(faces) = &faces {
            if faces.instances == 0 {
                return Ok(());
            }
            inputs.0.clear();
        }
        let gathered = faces
            .as_ref()
            .filter(|f| f.total as usize > f.records.len())
            .map(|f| self.gather_polygon(draw, f))
            .transpose()?;
        if self.batch.is_some()
            || self
                .program
                .batch
                .as_ref()
                .is_some_and(|p| !p.matches(draw))
        {
            self.flush()?;
        }
        let color_format = if draw.raster.srgb_write {
            image::COLOR.add_srgb_suffix()
        } else {
            image::COLOR
        };
        let colors = draw
            .colors
            .iter()
            .map(|i| i.as_ref().map(|_| color_format))
            .collect();
        let depth = draw.depth.map(image::format).transpose()?;
        let expanded = draw
            .points
            .map(|_| geometry::point_instances(draw, &mut inputs, self.limits.max_buffer_size))
            .transpose()?;
        let streams = expanded
            .as_ref()
            .map_or(draw.streams, |(streams, _)| streams.as_slice());
        let count = expanded
            .as_ref()
            .map_or(draw.instances, |(_, count)| *count);
        let uniforms = self
            .program
            .uniforms
            .get_or_init(|| uniforms::Uniforms::new(&self.device));
        let (pipeline, samples_layout, polygon_layout) = self.program.pipelines.get(
            &self.device,
            &uniforms.layout,
            draw,
            inputs.clone(),
            colors,
            depth,
        );
        let samples = self.shader_textures(draw, &samples_layout)?;
        // Realization orders CPU changes to any color or depth surface after queued draws.
        let colors = draw
            .colors
            .iter()
            .map(|i| {
                i.as_ref()
                    .map(|color| Ok((color.id(), self.realize(color, false)?)))
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let depth = draw
            .depth
            .map(|z| Ok((z.id(), self.realize(z, false)?)))
            .transpose()?;
        let (constants, constant_offsets) = self.program.uniforms.get_mut().unwrap().bind(
            &self.device,
            draw.registers,
            viewport,
            draw.points,
            draw.fixed,
        )?;
        let mut gpu_streams = Vec::new();
        let mut all_resident = true;
        let mut bind = |data: &crate::graphics::modern::BufferData, window, offset| -> Result<_> {
            let data = match data {
                crate::graphics::modern::BufferData::Device(memory) => {
                    return Ok((self.realize_buffer_memory(memory)?, u64::from(offset)));
                }
                crate::graphics::modern::BufferData::Host(data) => data,
            };
            if transient {
                let pages = self.program.transient.get_or_insert_with(|| {
                    upload::UploadPages::new(
                        wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX,
                        4,
                    )
                });
                let slice = pages.put(&self.device, data)?;
                self.stats.geometry_bytes_uploaded += data.len().next_multiple_of(4) as u64;
                Ok((
                    (*slice.buffer).clone(),
                    u64::from(slice.offset) + u64::from(offset),
                ))
            } else {
                let (buffer, full) = self.program.geometry.bind(
                    &self.device,
                    &self.queue,
                    data,
                    window,
                    &mut self.stats.geometry_bytes_uploaded,
                );
                all_resident &= full;
                Ok((buffer, u64::from(offset)))
            }
        };
        for (slot, _) in inputs.0.iter().enumerate().filter(|(_, s)| s.is_some()) {
            let source = streams.iter().find(|s| s.slot == slot as u32).unwrap();
            let (buffer, offset) = bind(
                &source.data,
                geometry::fetch_window(draw, source),
                source.byte_offset,
            )?;
            gpu_streams.push((source.slot, buffer, offset));
        }
        let index = draw
            .indices
            .filter(|_| expanded.is_none() && faces.is_none())
            .map(|i| {
                let (buffer, offset) = bind(&i.data, 0..i.data.size() as usize, i.byte_offset)?;
                Ok::<_, RenderError>((buffer, offset, pipeline::index(i.format)))
            })
            .transpose()?;
        let polygon = faces.as_ref().zip(polygon_layout).map(|(faces, layout)| {
            let buffer = gathered.unwrap_or_else(|| {
                let bytes = bytemuck::cast_slice(&faces.records);
                self.stats.geometry_bytes_uploaded += bytes.len() as u64;
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("polygon corners and vertex inputs"),
                        contents: bytes,
                        usage: wgpu::BufferUsages::STORAGE,
                    })
            });
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("polygon vertex fetch"),
                layout: &layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            })
        });
        let pass = self.program.batch.get_or_insert_with(|| {
            let mut padded = Vec::new();
            let colors = colors
                .into_iter()
                .map(|c| {
                    c.map(|(id, resident)| {
                        let gpu = &resident.gpu;
                        let texture = if let Some((_, z)) = &depth
                            && z.gpu.texture.size() != gpu.texture.size()
                        {
                            // WebGPU requires identically sized attachments. D3D accepts a larger depth
                            // surface. Keep its texels in place and stage only the logical color rectangle.
                            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                                label: Some("color with larger depth attachment"),
                                size: z.gpu.texture.size(),
                                mip_level_count: 1,
                                sample_count: 1,
                                dimension: wgpu::TextureDimension::D2,
                                format: image::COLOR,
                                usage: wgpu::TextureUsages::COPY_DST
                                    | wgpu::TextureUsages::COPY_SRC
                                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                                view_formats: &[image::COLOR.add_srgb_suffix()],
                            });
                            padded.push((gpu.texture.clone(), texture.clone()));
                            Some(texture)
                        } else {
                            None
                        };
                        let view_desc = wgpu::TextureViewDescriptor {
                            format: Some(color_format),
                            // sRGB views cannot inherit STORAGE_BINDING from the linear texture.
                            usage: Some(wgpu::TextureUsages::RENDER_ATTACHMENT),
                            ..Default::default()
                        };
                        let view = if let Some(texture) = texture {
                            texture.create_view(&view_desc)
                        } else if draw.raster.srgb_write {
                            gpu.texture.create_view(&view_desc)
                        } else {
                            gpu.view.clone()
                        };
                        let (view, resolve) = if let Some(ms) = &resident.multisampled_color {
                            let ms = if draw.raster.srgb_write {
                                ms.texture().create_view(&view_desc)
                            } else {
                                ms.clone()
                            };
                            (ms, Some(view))
                        } else {
                            (view, None)
                        };
                        Target {
                            id,
                            resident,
                            view,
                            resolve,
                        }
                    })
                })
                .collect();
            Pass {
                colors,
                depth: depth.map(|(id, resident)| {
                    let stencil = resident.gpu.texture.format().has_stencil_aspect();
                    let view = resident.gpu.view.clone();
                    (
                        Target {
                            id,
                            resident,
                            view,
                            resolve: None,
                        },
                        stencil,
                    )
                }),
                padded,
                srgb: draw.raster.srgb_write,
                samples: Default::default(),
                commands: Vec::new(),
                calls: Vec::new(),
                recent: Default::default(),
            }
        });
        pass.samples.extend(
            draw.textures
                .iter()
                .flat_map(|s| s.images.iter().map(Image::id)),
        );
        let command = pass.commands.len();
        let range = if faces.is_some() {
            0..18
        } else if expanded.is_some() {
            0..6
        } else {
            draw.range.clone()
        };
        if reusable {
            pass.recent.rotate_right(1);
            let mut entry = reuse::Reuse::new(draw, command, all_resident);
            if let Some(prepared) = prepared {
                entry.prepared = Rc::downgrade(prepared);
            }
            pass.recent[0] = Some(entry);
        }
        pass.commands.push(Command {
            writes: TargetWrites::new(draw),
            pipeline,
            groups: [constants, samples],
            constant_offsets,
            polygon,
            streams: gpu_streams,
            index,
            range: range.clone(),
            base_vertex: draw.base_vertex,
            instances: faces.as_ref().map_or(count, |f| f.instances),
            viewport,
            scissor,
            stencil: draw.stencil_reference,
            blend_constant: draw.blend_constant,
        });
        pass.record_call(command, range, draw.colors, draw.depth);
        Ok(())
    }
}
struct TargetWrites {
    colors: u8,
    depth: bool,
}
impl TargetWrites {
    fn new(draw: &Draw) -> Self {
        let mut colors = draw.shader.active_color_outputs(draw.registers[1]);
        for (i, mask) in draw.raster.write_mask.iter().enumerate() {
            if *mask == 0 {
                colors &= !(1 << i);
            }
        }
        Self {
            colors,
            depth: draw.raster.depth_write
                || draw.raster.stencil.is_some_and(|s| s.writes())
                || draw.raster.ccw_stencil.is_some_and(|s| s.writes()),
        }
    }
}
impl Renderer {
    pub(super) fn flush_program(&mut self) {
        let Some(batch) = self.program.batch.take() else {
            return;
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (target, scratch) in &batch.padded {
            encoder.copy_texture_to_texture(
                target.as_image_copy(),
                scratch.as_image_copy(),
                target.size(),
            );
        }
        {
            let colors = batch
                .colors
                .iter()
                .map(|c| {
                    c.as_ref().map(|target| {
                        let mut color = attachment(&target.view, None);
                        color.resolve_target = target.resolve.as_ref();
                        color
                    })
                })
                .collect::<Vec<_>>();
            let depth_stencil_attachment = batch.depth.as_ref().map(|(target, stencil)| {
                wgpu::RenderPassDepthStencilAttachment {
                    view: &target.view,
                    depth_ops: Some(ops(None)),
                    stencil_ops: stencil.then(|| ops(None)),
                }
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Direct3D shader draws"),
                color_attachments: &colors,
                depth_stencil_attachment,
                ..Default::default()
            });
            let mut previous: Option<&Command> = None;
            for (index, range) in &batch.calls {
                let cmd = &batch.commands[*index];
                let changed = previous.is_none_or(|p| !std::ptr::eq(p, cmd));
                if changed {
                    if previous.is_none_or(|p| p.pipeline != cmd.pipeline) {
                        pass.set_pipeline(&cmd.pipeline);
                    }
                    for (i, g) in cmd.groups.iter().enumerate() {
                        if previous.is_none_or(|p| {
                            p.groups[i] != *g
                                || (i == 0 && p.constant_offsets != cmd.constant_offsets)
                        }) {
                            let offsets: &[u32] = if i == 0 { &cmd.constant_offsets } else { &[] };
                            pass.set_bind_group(i as u32, g, offsets);
                        }
                    }
                    if let Some(group) = &cmd.polygon
                        && previous.and_then(|p| p.polygon.as_ref()) != Some(group)
                    {
                        pass.set_bind_group(2, group, &[]);
                    }
                    for (i, buffer, offset) in &cmd.streams {
                        if previous
                            .is_none_or(|p| !p.streams.contains(&(*i, buffer.clone(), *offset)))
                        {
                            pass.set_vertex_buffer(*i, buffer.slice(*offset..));
                        }
                    }
                    if previous.is_none_or(|p| p.viewport != cmd.viewport) {
                        let v = cmd.viewport;
                        pass.set_viewport(
                            v.x as f32,
                            v.y as f32,
                            v.width as f32,
                            v.height as f32,
                            v.near,
                            v.far,
                        );
                    }
                    if previous.is_none_or(|p| p.scissor != cmd.scissor) {
                        let r = cmd.scissor;
                        pass.set_scissor_rect(r.left, r.top, r.right - r.left, r.bottom - r.top);
                    }
                    if let Some(color) = cmd.blend_constant
                        && previous.is_none_or(|p| p.blend_constant != Some(color))
                    {
                        let [a, r, g, b] = color.to_be_bytes().map(|v| f64::from(v) / 255.);
                        pass.set_blend_constant(wgpu::Color { r, g, b, a });
                    }
                    if batch.depth.as_ref().is_some_and(|(_, stencil)| *stencil)
                        && previous.is_none_or(|p| p.stencil != cmd.stencil)
                    {
                        pass.set_stencil_reference(cmd.stencil);
                    }
                }
                if let Some((buffer, offset, format)) = &cmd.index {
                    if changed && previous.is_none_or(|p| p.index != cmd.index) {
                        pass.set_index_buffer(buffer.slice(*offset..), *format);
                    }
                    pass.draw_indexed(range.clone(), cmd.base_vertex, 0..cmd.instances);
                } else {
                    pass.draw(range.clone(), 0..cmd.instances);
                }
                previous = Some(cmd);
            }
        }
        for (target, scratch) in &batch.padded {
            encoder.copy_texture_to_texture(
                scratch.as_image_copy(),
                target.as_image_copy(),
                target.size(),
            );
        }
        self.program.uniforms.get_mut().unwrap().flush(&self.queue);
        if let Some(pages) = &mut self.program.transient {
            pages.flush(&self.queue);
        }
        self.queue.submit([encoder.finish()]);
        if let Some(pages) = &mut self.program.transient {
            pages.retire();
        }
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        self.stats.draws += batch.calls.len() as u64;
        self.program.rebased_indices.retire();
        self.program.geometry.retire();
        self.program.pipelines.retire();
        if let Some(u) = self.program.uniforms.get_mut() {
            u.retire();
        }
        self.retire_images(|_, r| r.owner.upgrade().is_none());
    }
}
