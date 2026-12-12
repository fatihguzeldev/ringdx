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
mod output;
pub(crate) use output::OutputState;

#[derive(Clone)]
pub struct GraphicsPipeline {
    device: super::device::Owner,
    pub(super) pipeline: Rc<modern::Pipeline>,
    output: Option<Rc<OutputState>>,
}

pub(crate) struct Element {
    pub semantic: String,
    pub index: u32,
    pub format: VertexFormat,
    pub offset: u32,
}

impl Device {
    /// A single interleaved stream of floating point attributes in signature location order.
    pub fn create_graphics_pipeline(
        &self,
        vertex: &[u8],
        pixel: &[u8],
        topology: Assembly,
        attributes: &[VertexAttribute],
    ) -> Result<GraphicsPipeline> {
        self.check_live()?;
        let vertex = dxbc::Shader::parse(vertex, ShaderStage::Vertex)?;
        self.compile_graphics(vertex, pixel, topology, attributes, None)
    }

    pub(crate) fn named_graphics_pipeline(
        &self,
        vertex: &[u8],
        pixel: &[u8],
        topology: Assembly,
        elements: &[Element],
        output: OutputState,
    ) -> Result<GraphicsPipeline> {
        self.check_live()?;
        let vertex = dxbc::Shader::parse(vertex, ShaderStage::Vertex)?;
        let mut attributes = Vec::with_capacity(elements.len());
        for element in elements {
            let input = vertex
                .inputs()
                .iter()
                .find(|input| {
                    input.system_value == SystemValue::Arbitrary
                        && input.semantic.eq_ignore_ascii_case(&element.semantic)
                        && input.semantic_index == element.index
                })
                .ok_or(Error::INVALID_ARGUMENT)?;
            attributes.push(VertexAttribute {
                location: input.location,
                offset: element.offset,
                format: element.format,
            });
        }
        self.compile_graphics(vertex, pixel, topology, &attributes, Some(output))
    }

    fn compile_graphics(
        &self,
        vertex: dxbc::Shader,
        pixel: &[u8],
        topology: Assembly,
        attributes: &[VertexAttribute],
        output: Option<OutputState>,
    ) -> Result<GraphicsPipeline> {
        let pixel = (!pixel.is_empty())
            .then(|| dxbc::Shader::parse(pixel, ShaderStage::Pixel))
            .transpose()?;
        let mut inputs = vertex
            .inputs()
            .iter()
            .filter(|i| i.system_value == SystemValue::Arbitrary);
        if inputs.clone().count() != attributes.len() || attributes.len() > 32 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut locations = 0u32;
        for a in attributes {
            let input = inputs
                .clone()
                .find(|i| i.location == a.location)
                .ok_or(Error::INVALID_ARGUMENT)?;
            if a.location >= 32
                || locations & (1 << a.location) != 0
                || !a.offset.is_multiple_of(a.format.bytes().min(4))
                || a.offset
                    .checked_add(a.format.bytes())
                    .is_none_or(|end| end > 2048)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            locations |= 1 << a.location;
            if input.component_type != modern::vertex_component_type(a.format) {
                return Err(Error::UNSUPPORTED);
            }
        }
        let inputs = if inputs.next().is_none() {
            Vec::new()
        } else {
            vec![VertexInput {
                slot: 0,
                attributes: attributes.to_vec(),
                per_instance: false,
            }]
        };
        let program = match &pixel {
            Some(p) => dxbc::Pipeline::link(&vertex, p)?,
            None => dxbc::Pipeline::link_without_pixel(&vertex)?,
        };
        let pipeline = modern::Pipeline::from_dxbc(&program, inputs, topology);
        let capabilities = self.raster_capabilities();
        if vertex.has_unordered_access()
            || pixel.as_ref().is_some_and(|p| {
                p.rasterizer_ordered_uavs() != 0 && !capabilities.rasterizer_ordered_views
                    || p.writes_stencil_ref() && !capabilities.ps_specified_stencil_ref
                    || p.reads_inner_coverage() && capabilities.conservative_rasterization_tier < 3
                    || !p.unordered_access_counters().is_empty()
            })
        {
            return Err(Error::UNSUPPORTED);
        }
        if let Some(output) = &output {
            output.validate(self, &pipeline)?;
        }
        #[cfg(target_arch = "wasm32")]
        let pipeline = modern::Pipeline {
            software: Some(modern::SoftwareStages::new(
                modern::SoftwareVertex::Guest(Rc::new(vertex)),
                pixel.map(Rc::new),
            )),
            ..pipeline
        };
        Ok(GraphicsPipeline {
            device: self.owner(),
            pipeline: Rc::new(pipeline),
            output: output.map(Rc::new),
        })
    }
}

#[derive(Clone)]
pub struct GraphicsTable {
    pipeline: GraphicsPipeline,
    vertex: ShaderTable,
    pixel: ShaderTable,
}

impl GraphicsPipeline {
    pub fn create_table(&self) -> Result<GraphicsTable> {
        self.device.check_live()?;
        let stage =
            |stage| ShaderTable::graphics(self.device.clone(), self.pipeline.clone(), stage);
        Ok(GraphicsTable {
            pipeline: self.clone(),
            vertex: stage(ShaderStage::Vertex),
            pixel: stage(ShaderStage::Pixel),
        })
    }
}

pub(super) type TableSnapshot = [Rc<Bindings>; 2];

impl GraphicsTable {
    pub fn vertex(&self) -> &ShaderTable {
        &self.vertex
    }
    pub fn pixel(&self) -> &ShaderTable {
        &self.pixel
    }
    pub(super) fn snapshot(&self) -> Result<TableSnapshot> {
        Ok([self.vertex.snapshot()?, self.pixel.snapshot()?])
    }
}

pub(super) enum Binding {
    Pipeline(GraphicsPipeline),
    Table(GraphicsTable),
    Attachments(Vec<Rc<Color>>, Option<Rc<Color>>),
    Blend([f32; 4]),
    Stencil(u8),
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
    viewport: Option<Viewport>,
    scissor: Option<SignedRect>,
    views: Option<&'a TableSnapshot>,
    targets: &'a [Rc<Color>],
    depth: Option<&'a Color>,
    blend: Option<[f32; 4]>,
    stencil: u8,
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
            Binding::Viewport(v) => self.viewport = *v,
            Binding::Scissor(s) => self.scissor = *s,
            Binding::Attachments(colors, depth) => {
                self.targets = colors;
                self.depth = depth.as_deref();
            }
            Binding::Blend(factor) => self.blend = Some(*factor),
            Binding::Stencil(reference) => self.stencil = *reference,
            Binding::UnbindVertex => self.vertex = None,
            Binding::UnbindIndex => self.index = None,
            Binding::Vertex(buffer, stream) => self.vertex = Some((buffer, stream)),
            Binding::Index(buffer, indices) => self.index = Some((buffer, indices)),
        }
    }

    pub fn validate(&self, states: &mut GroupStates<'a>, indexed: bool) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        if self.targets.is_empty() && self.depth.is_none()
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
        if let Some([vertex, pixel]) = self.views {
            vertex.validate(states, S::NON_PIXEL_SHADER_RESOURCE)?;
            pixel.validate(states, S::PIXEL_SHADER_RESOURCE)?;
        }
        if !pipeline.pipeline.inputs().is_empty() {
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
    ) -> Result<()> {
        if indirect.is_none() && (args.range.is_empty() || args.instances.is_empty()) {
            return Ok(());
        }
        let image = &self
            .targets
            .first()
            .map(Rc::as_ref)
            .or(self.depth)
            .ok_or(Error::INVALID_ARGUMENT)?
            .image;
        let state = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        // Native command lists start without viewports or scissors. The typed
        // helper defaults to the full target when no output state is supplied.
        if state.output.is_some() && (self.viewport.is_none() || self.scissor.is_none()) {
            return Ok(());
        }
        let viewport = self.viewport.unwrap_or(Viewport {
            x: 0.,
            y: 0.,
            width: image.width() as f32,
            height: image.height() as f32,
            near: 0.,
            far: 1.,
        });
        if viewport.width == 0. || viewport.height == 0. {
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
        let stages = self.views.map_or([None; 2], |views| {
            views.each_ref().map(|v| Some(v.as_ref()))
        });
        let packet = modern::Draw {
            predicate: None,
            targets,
            buffer_targets: [None; modern::COLOR_TARGET_SLOTS],
            depth: self.depth.map(|v| &v.image),
            render_layers: Default::default(),
            depth_read_only: Default::default(),
            sample_pattern: Default::default(),
            pipeline: &state.pipeline,
            geometry: None,
            occlusion_counts: &[],
            pipeline_statistics: &[],
            raster_enabled: true,
            tessellation: None,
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
                renderer.draw_modern_indirect(&packet, buffer, offset, &[])?
            }
            Some(IndirectDraw::Stream(span)) => renderer.draw_modern_counted(&packet, span)?,
            None => renderer.draw_modern(&packet)?,
        }
        Ok(())
    }

    pub fn indirect(
        &self,
        renderer: &mut impl Renderer,
        indexed: bool,
        source: IndirectDraw<'_>,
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
        )
    }
}
