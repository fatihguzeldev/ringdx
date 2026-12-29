use super::{
    Buffer, CommandList, Device, Error, HeapType, QueueType, ResourceState as S, Result, Texture,
    commands::Command,
    descriptors::{Bindings, ShaderTable},
    root::heap::SharedArrays,
    state::GroupStates,
};
use crate::{
    graphics::{
        CountedIndirect, PixelFormat, Renderer, SignedRect,
        modern::{
            self, BufferData, BufferMemory, IndexBuffer, VertexAttribute, VertexFormat,
            VertexInput, VertexStream, Viewport,
        },
        programmable::{Assembly, IndexWidth},
    },
    shaders::{
        ShaderStage,
        dxbc::{self, ComponentType, SystemValue},
    },
};
use std::{ops::Range, rc::Rc};

mod attachments;
mod bound;
pub(crate) use bound::Bound;
mod buffer_target;
pub(crate) use attachments::{Attachment, AttachmentRange};
pub use buffer_target::BufferRenderTarget;
pub(crate) use buffer_target::BufferTargetRange;
mod input;
mod mesh;
mod pipeline;
mod streams;
pub(crate) use pipeline::Element;
pub use pipeline::ShaderSet;
mod output;
pub(crate) mod pass;
pub(crate) use output::OutputState;

#[derive(Clone)]
pub struct GraphicsPipeline {
    mesh: Option<Rc<mesh::Producer>>,
    device: super::device::Owner,
    pub(super) pipeline: Rc<modern::Pipeline>,
    pub(super) geometry: Option<Rc<modern::GeometryPipeline>>,
    pub(super) tessellation: Option<Rc<modern::TessellationPipeline>>,
    pub(super) vertex: Rc<dxbc::Shader>,
    // The renderer has one physical graphics UAV file. Stage visibility
    // remains a PSO property even when several stages use the same location.
    pub(super) uav_stages: Option<Rc<[u64; 5]>>,
    writes_uavs: bool,
    topology: modern::InputTopology,
    strip: Option<Rc<modern::stages::Program>>,
    output: Option<Rc<OutputState>>,
}

fn stage_error(error: modern::stages::LinkError) -> Error {
    match error {
        modern::stages::LinkError::Unsupported => Error::UNSUPPORTED,
        _ => Error::INVALID_ARGUMENT,
    }
}

#[derive(Clone)]
pub struct GraphicsTable {
    pub(super) next_layout: Option<Rc<Self>>,
    pipeline: GraphicsPipeline,
    vertex: ShaderTable,
    pixel: ShaderTable,
    extra: [Option<ShaderTable>; 5],
}

impl GraphicsPipeline {
    pub fn create_table(&self) -> Result<GraphicsTable> {
        self.device.check_live()?;
        use dxbc::ResourceStage::*;
        let stage = |stage| {
            self.producer(stage)
                .map(|_| ShaderTable::producer(self.device.clone(), self, stage))
        };
        let mut table = GraphicsTable {
            next_layout: None,
            pipeline: self.clone(),
            vertex: stage(Vertex).unwrap_or_else(|| {
                ShaderTable::graphics(
                    self.device.clone(),
                    self.pipeline.clone(),
                    ShaderStage::Vertex,
                )
            }),
            pixel: ShaderTable::graphics(
                self.device.clone(),
                self.pipeline.clone(),
                ShaderStage::Pixel,
            ),
            extra: [
                stage(Geometry),
                stage(Hull),
                stage(Domain),
                self.mesh
                    .as_ref()
                    .and_then(|m| m.parent.as_ref())
                    .filter(|p| !p.resources.is_empty())
                    .map(|p| ShaderTable::compute(self.device.clone(), p.compute.clone())),
                self.mesh
                    .as_ref()
                    .filter(|m| !m.resources.is_empty())
                    .map(|m| ShaderTable::compute(self.device.clone(), m.shader.clone())),
            ],
        };
        if let Some(mask) = &self.uav_stages {
            let shared = table.pixel.clone();
            table.vertex.share_writes(&shared, mask[0]);
            table.pixel.share_writes(&shared, mask[1]);
            for (entry, &slots) in table.extra.iter_mut().zip(&mask[2..]) {
                if let Some(stage) = entry {
                    stage.share_writes(&shared, slots);
                }
            }
        }
        Ok(table)
    }
}

type StageViews = [Option<Rc<Bindings>>; 7];

pub(super) struct TableSnapshot {
    views: StageViews,
    selected: Option<Rc<GraphicsTable>>,
}

impl GraphicsTable {
    pub(super) fn amplification(&self) -> Result<&ShaderTable> {
        self.extra[3].as_ref().ok_or(Error::INVALID_ARGUMENT)
    }
    pub(super) fn mesh(&self) -> Result<&ShaderTable> {
        self.extra[4].as_ref().ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn geometry(&self) -> Result<&ShaderTable> {
        self.extra[0].as_ref().ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn hull(&self) -> Result<&ShaderTable> {
        self.extra[1].as_ref().ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn domain(&self) -> Result<&ShaderTable> {
        self.extra[2].as_ref().ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn vertex(&self) -> &ShaderTable {
        &self.vertex
    }
    pub fn pixel(&self) -> &ShaderTable {
        &self.pixel
    }
    pub(super) fn capture(
        &self,
        device: &Device,
        shared: &mut SharedArrays,
    ) -> Result<TableSnapshot> {
        if !device.dxgi_device().same_device(&self.pipeline.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut table = self;
        let mut selected = None;
        while let Some(next) = &table.next_layout
            && table.exceeds_projection()
        {
            selected = Some(next);
            table = next;
        }
        Ok(TableSnapshot {
            views: table.snapshot(shared)?,
            selected: selected.cloned(),
        })
    }

    fn exceeds_projection(&self) -> bool {
        self.vertex.exceeds_projection()
            || self.pixel.exceeds_projection()
            || self
                .extra
                .iter()
                .flatten()
                .any(ShaderTable::exceeds_projection)
    }

    pub(super) fn snapshot(&self, shared: &mut SharedArrays) -> Result<StageViews> {
        let mut result: StageViews = Default::default();
        shared.begin_table();
        let mut bind = |table: &ShaderTable| table.snapshot_with_arrays(shared);
        result[0] = Some(bind(&self.vertex)?);
        result[1] = Some(bind(&self.pixel)?);
        for (slot, stage) in result[2..].iter_mut().zip(&self.extra) {
            *slot = stage.as_ref().map(&mut bind).transpose()?;
        }
        let pixel = result[1].as_ref().unwrap().clone();
        if !pixel.writes.is_empty() {
            for stage in result.iter_mut().flatten() {
                *stage = stage.isolate_reads(&pixel)?;
            }
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum AttachmentScope {
    #[default]
    Explicit,
    Pass {
        allow_uav_writes: bool,
    },
}

pub(super) enum Binding {
    Pipeline(GraphicsPipeline),
    Topology(Option<modern::InputTopology>),
    Table(GraphicsTable),
    Attachments(Vec<Attachment>, Option<Attachment>, AttachmentScope),
    Blend([f32; 4]),
    Stencil(u8),
    Stream(u32, Option<streams::Target>),
    Viewports(Box<[Viewport]>),
    Scissors(Box<[SignedRect]>),
    SamplePositions(Option<modern::SamplePositions>),
    Vertex(u32, Option<(input::View, u32)>),
    Index(Option<(input::View, IndexWidth)>),
}

pub(super) enum IndirectDraw<'a> {
    Packet(&'a BufferMemory, u32),
    Stream(CountedIndirect<'a>),
    Addressed(CountedIndirect<'a>),
}

pub(super) struct Draw {
    pub indexed: bool,
    range: Range<u32>,
    instances: Range<u32>,
    base_vertex: i32,
}

impl Draw {
    pub(super) fn is_empty(&self) -> bool {
        self.range.is_empty() || self.instances.is_empty()
    }
}

impl CommandList {
    fn graphics(&self) -> bool {
        matches!(self.kind(), QueueType::Direct | QueueType::Bundle)
    }

    pub(crate) fn set_topology(&mut self, topology: Option<modern::InputTopology>) {
        self.record(Ok(Command::Graphics(Binding::Topology(topology))));
    }

    pub fn set_graphics_pipeline(&mut self, pipeline: &GraphicsPipeline) {
        self.record(
            if self.graphics() && self.device().same_device(&pipeline.device) {
                Ok(Command::Graphics(Binding::Pipeline(pipeline.clone())))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }

    pub fn set_graphics_table(&mut self, table: &GraphicsTable) {
        self.record(
            if self.graphics() && self.device().same_device(&table.pipeline.device) {
                Ok(Command::Graphics(Binding::Table(table.clone())))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }

    /// Sets the attachment, full viewport and full scissor in one operation.
    pub fn set_render_target(&mut self, target: &Texture) {
        self.set_render_targets(std::slice::from_ref(target), None);
    }

    pub fn set_viewports(&mut self, viewports: &[Viewport]) {
        self.record(
            if self.kind() != QueueType::Direct
                || viewports.len() > modern::RASTER_REGION_SLOTS
                || viewports.iter().any(|v| {
                    ![v.x, v.y, v.width, v.height, v.near, v.far]
                        .into_iter()
                        .all(f32::is_finite)
                        || v.x < -32768.
                        || v.y < -32768.
                        || v.width < 0.
                        || v.height < 0.
                        || v.x + v.width > 32767.
                        || v.y + v.height > 32767.
                        || !(0.0..=1.).contains(&v.near)
                        || !(v.near..=1.).contains(&v.far)
                })
            {
                Err(Error::INVALID_ARGUMENT)
            } else {
                Ok(Command::Graphics(Binding::Viewports(viewports.into())))
            },
        );
    }

    pub fn set_scissor_rects(&mut self, scissors: &[SignedRect]) {
        self.record(
            if self.kind() != QueueType::Direct
                || scissors.len() > modern::RASTER_REGION_SLOTS
                || scissors
                    .iter()
                    .any(|s| s.left > s.right || s.top > s.bottom)
            {
                Err(Error::INVALID_ARGUMENT)
            } else {
                Ok(Command::Graphics(Binding::Scissors(scissors.into())))
            },
        );
    }

    pub fn draw_instanced(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        self.draw(Draw {
            indexed: false,
            range: vertices,
            instances,
            base_vertex: 0,
        });
    }

    pub fn draw_indexed_instanced(
        &mut self,
        indices: Range<u32>,
        instances: Range<u32>,
        base_vertex: i32,
    ) {
        self.draw(Draw {
            indexed: true,
            range: indices,
            instances,
            base_vertex,
        });
    }

    fn draw(&mut self, draw: Draw) {
        self.record(
            if !self.graphics()
                || draw.range.start > draw.range.end
                || draw.instances.start > draw.instances.end
            {
                Err(Error::INVALID_ARGUMENT)
            } else {
                Ok(Command::Draw(draw))
            },
        );
    }
}

#[derive(Default)]
pub(super) struct Graphics<'a> {
    pub pipeline: Option<&'a GraphicsPipeline>,
    topology: Option<modern::InputTopology>,
    viewports: &'a [Viewport],
    scissors: &'a [SignedRect],
    pub(super) positions: Option<&'a modern::SamplePositions>,
    views: Option<&'a StageViews>,
    targets: &'a [Attachment],
    depth: Option<&'a Attachment>,
    attachment_scope: AttachmentScope,
    blend: Option<[f32; 4]>,
    stencil: u8,
    streams: [Option<&'a streams::Target>; 4],
    pub(super) indirect_inputs: &'a [super::IndirectInput],
    vertex: [Option<&'a (input::View, u32)>; 32],
    index: Option<&'a (input::View, IndexWidth)>,
}

impl<'a> Graphics<'a> {
    pub(super) fn writes(&self, buffer: &Buffer) -> bool {
        self.views.is_some_and(|views| {
            views.iter().flatten().any(|stage| {
                stage
                    .writes
                    .iter()
                    .flatten()
                    .any(|w| w.buffer.id() == buffer.memory().id())
            })
        })
    }

    pub(super) fn cleared() -> Self {
        Self {
            blend: Some([0.; 4]),
            ..Self::default()
        }
    }

    pub fn bind(
        &mut self,
        binding: &'a Binding,
        snapshots: &mut std::slice::Iter<'a, TableSnapshot>,
    ) {
        match binding {
            Binding::Pipeline(state) => {
                self.pipeline = Some(state);
                self.views = None;
            }
            Binding::Table(table) => {
                let snapshot = snapshots
                    .next()
                    .expect("every recorded graphics table was captured");
                self.pipeline = Some(&snapshot.selected.as_deref().unwrap_or(table).pipeline);
                self.views = Some(&snapshot.views);
            }
            Binding::Topology(t) => self.topology = *t,
            Binding::Viewports(v) => self.viewports = v,
            Binding::Scissors(s) => self.scissors = s,
            Binding::SamplePositions(p) => self.positions = p.as_ref(),
            Binding::Attachments(colors, depth, scope) => {
                self.attachment_scope = *scope;
                self.targets = colors;
                self.depth = depth.as_ref();
            }
            Binding::Blend(factor) => self.blend = Some(*factor),
            Binding::Stencil(reference) => self.stencil = *reference,
            Binding::Stream(slot, target) => self.streams[*slot as usize] = target.as_ref(),
            Binding::Vertex(slot, binding) => self.vertex[*slot as usize] = binding.as_ref(),
            Binding::Index(binding) => self.index = binding.as_ref(),
        }
    }

    pub fn validate(
        &self,
        states: &mut GroupStates<'a>,
        indexed: bool,
        empty: bool,
        predicated: bool,
    ) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        if pipeline.mesh.is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.validate_outputs(pipeline, states, empty, predicated)?;
        self.validate_inputs(pipeline, states, indexed)
    }

    fn validate_outputs(
        &self,
        pipeline: &GraphicsPipeline,
        states: &mut GroupStates<'a>,
        empty: bool,
        predicated: bool,
    ) -> Result<()> {
        if pipeline.writes_uavs
            && matches!(
                self.attachment_scope,
                AttachmentScope::Pass {
                    allow_uav_writes: false
                }
            )
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let capture = pipeline.geometry.as_ref().and_then(|g| g.stream_output());
        if let Some(layout) = capture {
            self.validate_output(layout, states)?;
        }
        if pipeline
            .output
            .as_ref()
            .is_some_and(|s| !s.matches(self.targets, self.depth, self.attachment_scope))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(pattern) = self.positions {
            let forced = pipeline
                .output
                .as_ref()
                .map_or(0, |o| o.raster.forced_sample_count);
            // UAV-only draws use a single sample unless the PSO forces coverage.
            let count = if forced != 0 {
                forced
            } else {
                self.targets
                    .first()
                    .or(self.depth)
                    .map_or(1, |target| target.image().sample_count())
            };
            if pattern.sample_count() != count {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        for target in self.targets {
            target.validate_color(states)?;
        }
        if let Some(depth) = self.depth {
            let may_write = !empty
                && pipeline
                    .output
                    .as_ref()
                    .is_some_and(|o| o.raster.depth_write)
                && !self.scissors.is_empty()
                && self.viewports.iter().any(|v| v.width > 0. && v.height > 0.)
                && capture.is_none_or(|layout| layout.rasterized_stream.is_some());
            depth.validate_depth(
                states,
                pipeline.output.as_deref(),
                self.positions,
                may_write,
                predicated,
            )?;
        }
        if let Some(views) = self.views {
            // The pixel table owns the UAV slots shared by all five stages.
            let writes = views[1].as_deref().ok_or(Error::INVALID_ARGUMENT)?;
            for view in views[5..].iter().flatten() {
                view.validate(states, S::NON_PIXEL_SHADER_RESOURCE)?;
            }
            for (i, view) in views[..5].iter().enumerate() {
                if let Some(view) = view {
                    view.validate_with_uavs(
                        states,
                        if i == 1 {
                            S::PIXEL_SHADER_RESOURCE
                        } else {
                            S::NON_PIXEL_SHADER_RESOURCE
                        },
                        writes,
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn encode(
        &self,
        renderer: &mut impl Renderer,
        args: &Draw,
        indirect: Option<IndirectDraw<'_>>,
        queries: &super::queries::Active,
    ) -> Result<()> {
        self.encode_draw(renderer, args, indirect, queries, None)
    }

    fn encode_draw(
        &self,
        renderer: &mut impl Renderer,
        args: &Draw,
        indirect: Option<IndirectDraw<'_>>,
        queries: &super::queries::Active,
        generated: Option<mesh::Generated<'_>>,
    ) -> Result<()> {
        if indirect.is_none() && args.is_empty() {
            return Ok(());
        }
        let attachment = self.targets.first().or(self.depth);
        let image = attachment.map(Attachment::image);
        let state = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let capture = state.geometry.as_ref().and_then(|g| g.stream_output());
        // Native command lists start without viewports or scissors. The typed
        // helper defaults to the full target when no output state is supplied.
        // Empty raster state must not discard geometry stream capture.
        let viewport = self.viewports.first().copied().unwrap_or(Viewport {
            x: 0.,
            y: 0.,
            width: image.map_or(1., |i| i.width() as f32),
            height: image.map_or(1., |i| i.height() as f32),
            near: 0.,
            far: 1.,
        });
        let has_output = image.is_some()
            || state.uav_stages.as_ref().map_or_else(
                || {
                    !state.pipeline.pixel_uavs.is_empty()
                        || !state.pipeline.pixel_storage_textures.is_empty()
                },
                |masks| masks[1] != 0,
            )
            || !queries.counts.is_empty()
            || !queries.binary.is_empty()
            || !queries.pipeline.is_empty();
        let viewports = if self.viewports.is_empty() && state.output.is_none() {
            std::slice::from_ref(&viewport)
        } else {
            self.viewports
        };
        let scissors =
            (!self.scissors.is_empty() || state.output.is_some()).then_some(self.scissors);
        let raster_enabled = has_output
            && viewports.iter().any(|v| v.width > 0. && v.height > 0.)
            && scissors.is_none_or(|s| !s.is_empty())
            && capture.is_none_or(|layout| layout.rasterized_stream.is_some());
        if !raster_enabled
            && capture.is_none()
            && queries.pipeline.is_empty()
            && state.uav_stages.is_none()
        {
            return Ok(());
        }
        let mut regions = modern::RasterRegions::new(viewports, scissors);
        regions.positions = self.positions;
        let output = state.output.as_deref();
        let raster = output.map(|o| o.raster.clone()).unwrap_or_default();
        let outputs = output.map(|o| o.outputs).unwrap_or_default();
        let mut targets = [None; modern::COLOR_TARGET_SLOTS];
        let mut layers = [None; modern::COLOR_TARGET_SLOTS];
        let mut buffer_targets = [None; modern::COLOR_TARGET_SLOTS];
        for (slot, color) in self.targets.iter().enumerate() {
            targets[slot] = Some(color.image());
            buffer_targets[slot] = color.buffer().map(BufferRenderTarget::output);
            layers[slot] = color.layers();
        }
        let (streams, indices) = if let Some(generated) = generated {
            generated.streams()
        } else {
            (
                self.vertex_streams(state, renderer)?,
                args.indexed
                    .then(|| self.index_stream(renderer))
                    .transpose()?,
            )
        };
        let stages = self.views.map_or([None; 5], |views| {
            std::array::from_fn(|i| views[i].as_deref())
        });
        for stage in stages.into_iter().flatten() {
            stage.gather_arrays(renderer)?;
        }
        let [vertex, _, gs, hs, ds] = stages;
        let resources = |v: Option<&'a Bindings>| modern::TextureBindings {
            textures: v.map_or(&[][..], |v| v.textures.as_slice()),
            samplers: v.map_or(&[][..], |v| v.samplers.as_slice()),
        };
        let vertex_constants = vertex.map_or(&[][..], |v| v.constants.as_slice());
        let strip = state
            .strip
            .as_ref()
            .filter(|_| generated.is_none() && self.topology.is_some_and(|t| t != state.topology));
        let geometry = strip.map_or(&state.geometry, |p| &p.geometry);
        let stages = [vertex, stages[1]];
        let stream_outputs = self.prepare_output(renderer, capture)?;
        let packet = modern::Draw {
            predicate: queries.predicate.as_ref(),
            targets,
            buffer_targets,
            depth: self.depth.map(Attachment::image),
            render_layers: modern::RenderLayers::new(
                layers,
                self.depth.and_then(Attachment::layers),
            ),
            depth_read_only: self.depth.map(|d| d.read_only).unwrap_or_default(),
            sample_pattern: attachment.map_or(Default::default(), Attachment::sample_pattern),
            pipeline: generated
                .map(|g| g.pipeline)
                .unwrap_or_else(|| strip.map_or(&state.pipeline, |p| &p.raster)),
            geometry: geometry.as_ref().map(|pipeline| modern::GeometryDraw {
                pipeline,
                vertex_constants,
                geometry_constants: gs.map_or(&[][..], |v| v.constants.as_slice()),
                resources: resources(gs),
                shader_resources: gs.map_or(&[][..], |v| v.reads.as_slice()),
                stream_outputs: &stream_outputs,
                queries: &queries.streams,
            }),
            occlusion_counts: &queries.counts,
            pipeline_statistics: if generated.is_some() {
                &queries.mesh
            } else {
                &queries.pipeline
            },
            raster_enabled,
            tessellation: state
                .tessellation
                .as_ref()
                .map(|pipeline| modern::TessellationDraw {
                    pipeline,
                    vertex_constants,
                    hull_constants: hs.map_or(&[][..], |v| v.constants.as_slice()),
                    domain_constants: ds.map_or(&[][..], |v| v.constants.as_slice()),
                    hull_resources: resources(hs),
                    domain_resources: resources(ds),
                    hull_buffers: hs.map_or(&[][..], |v| v.reads.as_slice()),
                    domain_buffers: ds.map_or(&[][..], |v| v.reads.as_slice()),
                }),
            streams: &streams,
            constants: stages.map(|v| v.map_or(&[][..], |v| v.graphics_constants.as_slice())),
            textures: stages.map(|v| v.map_or(&[][..], |v| v.textures.as_slice())),
            pixel_uavs: stages[1].map_or(&[][..], |v| v.writes.as_slice()),
            buffer_srvs: stages.map(|v| v.map_or(&[][..], |v| v.reads.as_slice())),
            pixel_storage_textures: stages[1]
                .map_or(&[][..], |v| v.graphics_storage_textures.as_slice()),
            samplers: stages.map(|v| v.map_or(&[][..], |v| v.samplers.as_slice())),
            indices: indices.as_ref(),
            range: args.range.clone(),
            instances: args.instances.clone(),
            base_vertex: args.base_vertex,
            viewport,
            raster_regions: regions,
            raster,
            color_outputs: outputs,
            alpha_to_coverage: output.is_some_and(|s| s.alpha_to_coverage),
            depth_bias_slope: output.map_or(0., |s| s.bias_slope),
            depth_bias_clamp: output.map_or(0., |s| s.bias_clamp),
            depth_clip_enable: output.is_none_or(|o| o.depth_clip),
            front_counter_clockwise: output.is_some_and(|o| o.front_ccw),
            line_rasterization: output.map_or(modern::LineRasterization::Aliased, |s| s.lines),
            stencil_reference: self.stencil.into(),
            blend_constant: self.blend.unwrap_or([1.; 4]),
            scissor: regions.scissor(0),
        };
        match indirect {
            Some(IndirectDraw::Packet(buffer, offset)) => {
                renderer.draw_modern_indirect(&packet, buffer, offset, &queries.binary)?
            }
            Some(IndirectDraw::Addressed(span)) => {
                renderer.draw_modern_addressed(&packet, span, &queries.binary)?
            }
            Some(IndirectDraw::Stream(span)) => {
                renderer.draw_modern_counted(&packet, span, &queries.binary)?
            }
            None if !queries.binary.is_empty() => {
                renderer.draw_modern_with_occlusion(&packet, &queries.binary)?
            }
            None => renderer.draw_modern(&packet)?,
        }
        if capture.is_some() {
            self.finish_output(renderer, &stream_outputs)?;
        }
        Ok(())
    }

    pub fn indirect(
        &self,
        renderer: &mut impl Renderer,
        indexed: bool,
        source: IndirectDraw<'_>,
        queries: &super::queries::Active,
    ) -> Result<()> {
        self.encode(
            renderer,
            &Draw {
                indexed,
                range: 0..0,
                instances: 0..0,
                base_vertex: 0,
            },
            Some(source),
            queries,
        )
    }
}
