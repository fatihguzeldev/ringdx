use super::{
    Buffer, CommandList, Device, Error, HeapType, QueueType, ResourceState as S, Result, Texture,
    commands::Command,
    descriptors::{Bindings, ShaderTable},
    state::GroupStates,
    texture::Color,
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
mod pipeline;
mod streams;
pub(crate) use pipeline::{Element, ShaderSet};
mod output;
pub(crate) use output::OutputState;

#[derive(Clone)]
pub struct GraphicsPipeline {
    device: super::device::Owner,
    pub(super) pipeline: Rc<modern::Pipeline>,
    pub(super) geometry: Option<Rc<modern::GeometryPipeline>>,
    pub(super) tessellation: Option<Rc<modern::TessellationPipeline>>,
    pub(super) vertex: Rc<dxbc::Shader>,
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
    pipeline: GraphicsPipeline,
    vertex: ShaderTable,
    pixel: ShaderTable,
    extra: [Option<ShaderTable>; 3],
}

impl GraphicsPipeline {
    pub fn create_table(&self) -> Result<GraphicsTable> {
        self.device.check_live()?;
        use dxbc::ResourceStage::*;
        let stage = |stage| {
            self.producer(stage)
                .map(|_| ShaderTable::producer(self.device.clone(), self, stage))
        };
        Ok(GraphicsTable {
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
            extra: [stage(Geometry), stage(Hull), stage(Domain)],
        })
    }
}

pub(super) type TableSnapshot = [Option<Rc<Bindings>>; 5];

impl GraphicsTable {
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
    pub(super) fn snapshot(&self) -> Result<TableSnapshot> {
        let mut result: TableSnapshot = Default::default();
        result[0] = Some(self.vertex.snapshot()?);
        result[1] = Some(self.pixel.snapshot()?);
        for (slot, stage) in result[2..].iter_mut().zip(&self.extra) {
            *slot = stage.as_ref().map(ShaderTable::snapshot).transpose()?;
        }
        Ok(result)
    }
}

pub(super) enum Binding {
    Pipeline(GraphicsPipeline),
    Topology(Option<modern::InputTopology>),
    Table(GraphicsTable),
    Attachments(Vec<Rc<Color>>, Option<Rc<Color>>),
    Blend([f32; 4]),
    Stencil(u8),
    Stream(u32, Option<streams::Target>),
    Viewport(Option<Viewport>),
    Scissor(Option<SignedRect>),
    Vertex(Buffer, VertexStream),
    Index(Buffer, IndexBuffer),
    UnbindVertex,
    UnbindIndex,
}

pub(super) enum IndirectDraw<'a> {
    Packet(&'a BufferMemory, u32),
    Stream(CountedIndirect<'a>),
}

pub(super) struct Draw {
    pub indexed: bool,
    range: Range<u32>,
    instances: Range<u32>,
    base_vertex: i32,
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

    fn vertex_offset(&self, buffer: &Buffer, offset: u32) -> Result<u32> {
        if !self.graphics()
            || !self.device().same_device(buffer.device())
            || buffer.heap_type() == HeapType::Readback
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        // The modern IA view runs from its byte offset to the end of the underlying storage.
        if buffer.offset(buffer.size(), 0)? != buffer.memory().size() {
            return Err(Error::UNSUPPORTED);
        }
        buffer.offset(offset, 1)
    }

    pub(crate) fn viewport(&mut self, viewport: Option<Viewport>) {
        self.record(
            if self.kind() != QueueType::Direct
                || viewport.is_some_and(|v| {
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
                Ok(Command::Graphics(Binding::Viewport(viewport)))
            },
        );
    }

    pub(crate) fn scissor(&mut self, scissor: Option<SignedRect>) {
        self.record(
            if self.kind() != QueueType::Direct
                || scissor.is_some_and(|s| s.left > s.right || s.top > s.bottom)
            {
                Err(Error::INVALID_ARGUMENT)
            } else {
                Ok(Command::Graphics(Binding::Scissor(scissor)))
            },
        );
    }

    pub(crate) fn unbind_input(&mut self, indexed: bool) {
        self.record(Ok(Command::Graphics(if indexed {
            Binding::UnbindIndex
        } else {
            Binding::UnbindVertex
        })));
    }

    pub fn set_vertex_buffer(&mut self, buffer: &Buffer, offset: u32, stride: u32) {
        self.record(self.vertex_offset(buffer, offset).and_then(|byte_offset| {
            if stride > 2048 || !(byte_offset | stride).is_multiple_of(4) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let stream = VertexStream {
                slot: 0,
                data: BufferData::Device(buffer.memory().clone()),
                byte_offset,
                stride,
                per_instance: false,
            };
            Ok(Command::Graphics(Binding::Vertex(buffer.clone(), stream)))
        }));
    }

    pub fn set_index_buffer(&mut self, buffer: &Buffer, offset: u32, format: IndexWidth) {
        self.record(self.vertex_offset(buffer, offset).and_then(|byte_offset| {
            if !byte_offset.is_multiple_of(if format == IndexWidth::U16 { 2 } else { 4 }) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let indices = IndexBuffer {
                data: BufferData::Device(buffer.memory().clone()),
                byte_offset,
                format,
            };
            Ok(Command::Graphics(Binding::Index(buffer.clone(), indices)))
        }));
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
    viewport: Option<Viewport>,
    scissor: Option<SignedRect>,
    views: Option<&'a TableSnapshot>,
    targets: &'a [Rc<Color>],
    depth: Option<&'a Color>,
    blend: Option<[f32; 4]>,
    stencil: u8,
    streams: [Option<&'a streams::Target>; 4],
    vertex: Option<(&'a Buffer, &'a VertexStream)>,
    index: Option<(&'a Buffer, &'a IndexBuffer)>,
}

impl<'a> Graphics<'a> {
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
                self.pipeline = Some(&table.pipeline);
                self.views = snapshots.next();
            }
            Binding::Topology(t) => self.topology = *t,
            Binding::Viewport(v) => self.viewport = *v,
            Binding::Scissor(s) => self.scissor = *s,
            Binding::Attachments(colors, depth) => {
                self.targets = colors;
                self.depth = depth.as_deref();
            }
            Binding::Blend(factor) => self.blend = Some(*factor),
            Binding::Stencil(reference) => self.stencil = *reference,
            Binding::Stream(slot, target) => self.streams[*slot as usize] = target.as_ref(),
            Binding::UnbindVertex => self.vertex = None,
            Binding::UnbindIndex => self.index = None,
            Binding::Vertex(buffer, stream) => self.vertex = Some((buffer, stream)),
            Binding::Index(buffer, indices) => self.index = Some((buffer, indices)),
        }
    }

    pub fn validate(&self, states: &mut GroupStates<'a>, indexed: bool) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let capture = pipeline.geometry.as_ref().and_then(|g| g.stream_output());
        if let Some(layout) = capture {
            self.validate_output(layout, states)?;
        }
        if self.targets.is_empty() && self.depth.is_none() && capture.is_none()
            || pipeline
                .output
                .as_ref()
                .is_some_and(|s| !s.matches(self.targets, self.depth))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        for target in self.targets {
            states.access(&target.tracking, S::RENDER_TARGET)?;
        }
        if let Some(depth) = self.depth {
            states.access(&depth.tracking, S::DEPTH_WRITE)?;
        }
        if let Some(views) = self.views {
            for (i, view) in views.iter().enumerate() {
                if let Some(view) = view {
                    view.validate(
                        states,
                        if i == 1 {
                            S::PIXEL_SHADER_RESOURCE
                        } else {
                            S::NON_PIXEL_SHADER_RESOURCE
                        },
                    )?;
                }
            }
        }
        if !pipeline.inputs().is_empty() {
            let (buffer, _) = self.vertex.ok_or(Error::INVALID_ARGUMENT)?;
            states.access_buffer(buffer, S::VERTEX_AND_CONSTANT_BUFFER)?;
        }
        if indexed {
            let (buffer, _) = self.index.ok_or(Error::INVALID_ARGUMENT)?;
            states.access_buffer(buffer, S::INDEX_BUFFER)?;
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
        if indirect.is_none() && (args.range.is_empty() || args.instances.is_empty()) {
            return Ok(());
        }
        let image = self
            .targets
            .first()
            .map(Rc::as_ref)
            .or(self.depth)
            .map(|c| &c.image);
        let state = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let capture = state.geometry.as_ref().and_then(|g| g.stream_output());
        // Native command lists start without viewports or scissors. The typed
        // helper defaults to the full target when no output state is supplied.
        // Empty raster state must not discard geometry stream capture.
        let viewport = self.viewport.unwrap_or(Viewport {
            x: 0.,
            y: 0.,
            width: image.map_or(1., |i| i.width() as f32),
            height: image.map_or(1., |i| i.height() as f32),
            near: 0.,
            far: 1.,
        });
        let raster_enabled = image.is_some()
            && viewport.width > 0.
            && viewport.height > 0.
            && (state.output.is_none() || self.viewport.is_some() && self.scissor.is_some())
            && capture.is_none_or(|layout| layout.rasterized_stream.is_some());
        if !raster_enabled && capture.is_none() {
            return Ok(());
        }
        let regions = modern::RasterRegions::new(
            std::slice::from_ref(&viewport),
            self.scissor.as_ref().map(std::slice::from_ref),
        );
        let output = state.output.as_deref();
        let raster = output.map(|o| o.raster.clone()).unwrap_or_default();
        let outputs = output.map(|o| o.outputs).unwrap_or_default();
        let mut targets = [None; modern::COLOR_TARGET_SLOTS];
        for (target, color) in targets.iter_mut().zip(self.targets) {
            *target = Some(&color.image);
        }
        let streams = [self.vertex.map(|(_, v)| v.clone())];
        let stages = self
            .views
            .map_or([None; 5], |views| views.each_ref().map(Option::as_deref));
        let [vertex, _, gs, hs, ds] = stages;
        let resources = |v: Option<&'a Bindings>| modern::TextureBindings {
            textures: v.map_or(&[][..], |v| v.textures.as_slice()),
            samplers: v.map_or(&[][..], |v| v.samplers.as_slice()),
        };
        let vertex_constants = vertex.map_or(&[][..], |v| v.constants.as_slice());
        let strip = state
            .strip
            .as_ref()
            .filter(|_| self.topology.is_some_and(|t| t != state.topology));
        let geometry = strip.map_or(&state.geometry, |p| &p.geometry);
        let stages = [vertex, stages[1]];
        let stream_outputs = self.prepare_output(renderer, capture)?;
        let packet = modern::Draw {
            predicate: queries.predicate.as_ref(),
            targets,
            buffer_targets: [None; modern::COLOR_TARGET_SLOTS],
            depth: self.depth.map(|v| &v.image),
            render_layers: Default::default(),
            depth_read_only: Default::default(),
            sample_pattern: Default::default(),
            pipeline: strip.map_or(&state.pipeline, |p| &p.raster),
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
            pipeline_statistics: &queries.pipeline,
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
            indices: if args.indexed {
                self.index.map(|(_, v)| v)
            } else {
                None
            },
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
            Some(IndirectDraw::Stream(span)) => renderer.draw_modern_counted(&packet, span)?,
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
