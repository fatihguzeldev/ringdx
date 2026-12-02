use super::{
    Bindings, CONSTANT_SLOTS, ContextState, Error, FeatureLevel, ImmediateContext, LayoutState,
    RenderTargetState, Result, stage_index,
};
use crate::{
    direct3d11::shader::{arbitrary_input_count, shader_error},
    graphics::{
        Cull, Renderer, modern,
        programmable::{Assembly, Elements, Stream},
    },
    shaders::dxbc,
};
use std::{ops::Range, rc::Rc};

pub(super) struct PreparedDraw {
    target: Rc<RenderTargetState>,
    pipeline: Rc<modern::Pipeline>,
    streams: Vec<Option<Stream>>,
    indices: Option<Elements>,
    constants: [[Option<Rc<[u8]>>; CONSTANT_SLOTS]; 2],
    viewport: modern::Viewport,
    cull: Cull,
}

pub(super) struct ProgramVariant {
    vertex: Rc<dxbc::Shader>,
    pixel: Rc<dxbc::Shader>,
    layout: Option<Rc<LayoutState>>,
    pipeline: Rc<modern::Pipeline>,
}

impl ContextState {
    fn program(&self, bindings: &Bindings, topology: Assembly) -> Result<Rc<modern::Pipeline>> {
        let vertex = bindings
            .vertex_shader
            .as_ref()
            .ok_or(Error::INVALID_ARGUMENT)?;
        let pixel = bindings
            .pixel_shader
            .as_ref()
            .ok_or(Error::INVALID_ARGUMENT)?;
        let layout = bindings.layout.as_ref();
        let mut programs = self.programs.borrow_mut();
        if let Some(variant) = programs.iter().find(|variant| {
            variant.pipeline.topology == topology
                && Rc::ptr_eq(&variant.vertex, vertex)
                && Rc::ptr_eq(&variant.pixel, pixel)
                && match (variant.layout.as_ref(), layout) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                }
        }) {
            return Ok(variant.pipeline.clone());
        }

        if !layout.map_or_else(
            || arbitrary_input_count(vertex) == 0,
            |layout| layout.accepts(vertex),
        ) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let program = dxbc::Pipeline::link(vertex, pixel).map_err(shader_error)?;
        let pipeline = Rc::new(modern::Pipeline {
            source: Rc::from(program.source()),
            inputs: layout.map_or_else(Vec::new, |layout| layout.inputs.clone()),
            topology,
            varying_count: program.varying_count(),
            draw_ids: [program.uses_vertex_id(), program.uses_instance_id()],
            textures: program.textures().to_vec(),
            samplers: program.samplers().to_vec(),
            constants: program
                .constant_buffers()
                .iter()
                .map(|buffer| modern::ConstantBuffer {
                    stage: buffer.stage,
                    slot: buffer.slot,
                    registers: buffer.registers,
                })
                .collect(),
        });
        if programs.len() == 16 {
            programs.remove(0);
        }
        programs.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        programs.push(ProgramVariant {
            vertex: vertex.clone(),
            pixel: pixel.clone(),
            layout: layout.cloned(),
            pipeline: pipeline.clone(),
        });
        Ok(pipeline)
    }

    fn prepared(&self) -> Result<Option<Rc<PreparedDraw>>> {
        let mut bindings = self.bindings.borrow_mut();
        if let Some(prepared) = &bindings.prepared {
            return Ok(Some(prepared.clone()));
        }
        let (Some(target), Some(viewport), Some(topology)) =
            (&bindings.target, bindings.viewport, bindings.topology)
        else {
            return Ok(None);
        };
        if viewport.width == 0.0 || viewport.height == 0.0 {
            return Ok(None);
        }
        let pipeline = self.program(&bindings, topology)?;
        let len = pipeline
            .inputs
            .last()
            .map_or(0, |input| input.slot as usize + 1);
        let mut streams = vec![None; len];
        for input in &pipeline.inputs {
            let binding = bindings.vertex[input.slot as usize]
                .as_ref()
                .ok_or(Error::INVALID_ARGUMENT)?;
            streams[input.slot as usize] = Some(Stream {
                slot: input.slot,
                data: binding.resource.bytes.borrow().clone(),
                byte_offset: binding.offset,
                stride: binding.stride,
                per_instance: input.per_instance,
            });
        }
        let mut constants = Default::default();
        let slots: &mut [[Option<Rc<[u8]>>; CONSTANT_SLOTS]; 2] = &mut constants;
        for buffer in &pipeline.constants {
            let stage = stage_index(buffer.stage);
            let slot = buffer.slot as usize;
            slots[stage][slot] = bindings.constants[stage][slot]
                .as_ref()
                .map(|resource| resource.bytes.borrow().clone());
        }
        let prepared = Rc::new(PreparedDraw {
            target: target.clone(),
            pipeline,
            streams,
            indices: bindings.index.as_ref().map(|bound| Elements {
                data: bound.resource.bytes.borrow().clone(),
                byte_offset: bound.offset,
                format: bound.format,
            }),
            constants,
            viewport,
            cull: bindings.cull.unwrap_or(Cull::CounterClockwise),
        });
        bindings.prepared = Some(prepared.clone());
        Ok(Some(prepared))
    }
}

impl ImmediateContext {
    pub fn draw(
        &self,
        renderer: &mut impl Renderer,
        vertex_count: u32,
        start_vertex: u32,
    ) -> Result<()> {
        self.submit_draw(renderer, range(start_vertex, vertex_count)?, None, 0..1)
    }

    pub fn draw_indexed(
        &self,
        renderer: &mut impl Renderer,
        index_count: u32,
        start_index: u32,
        base_vertex: i32,
    ) -> Result<()> {
        self.submit_draw(
            renderer,
            range(start_index, index_count)?,
            Some(base_vertex),
            0..1,
        )
    }

    pub fn draw_instanced(
        &self,
        renderer: &mut impl Renderer,
        vertex_count: u32,
        instance_count: u32,
        start_vertex: u32,
        start_instance: u32,
    ) -> Result<()> {
        if self
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
        {
            self.0.dxgi_device().check_renderer(renderer)?;
            return Err(Error::UNSUPPORTED);
        }
        self.submit_draw(
            renderer,
            range(start_vertex, vertex_count)?,
            None,
            range(start_instance, instance_count)?,
        )
    }

    pub fn draw_indexed_instanced(
        &self,
        renderer: &mut impl Renderer,
        index_count: u32,
        instance_count: u32,
        start_index: u32,
        base_vertex: i32,
        start_instance: u32,
    ) -> Result<()> {
        if self
            .0
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level9_3)
        {
            self.0.dxgi_device().check_renderer(renderer)?;
            return Err(Error::UNSUPPORTED);
        }
        self.submit_draw(
            renderer,
            range(start_index, index_count)?,
            Some(base_vertex),
            range(start_instance, instance_count)?,
        )
    }

    fn submit_draw(
        &self,
        renderer: &mut impl Renderer,
        range: Range<u32>,
        base_vertex: Option<i32>,
        instances: Range<u32>,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if range.is_empty() || instances.is_empty() {
            return Ok(());
        }
        let Some(prepared) = self.0.context_state().prepared()? else {
            return Ok(());
        };
        let indices = if base_vertex.is_some() {
            Some(prepared.indices.as_ref().ok_or(Error::INVALID_ARGUMENT)?)
        } else {
            None
        };
        renderer
            .draw_modern(&modern::Draw {
                target: prepared.target.image(),
                pipeline: &prepared.pipeline,
                streams: &prepared.streams,
                indices,
                constants: [&prepared.constants[0], &prepared.constants[1]],
                textures: [&[], &[]],
                samplers: [&[], &[]],
                range,
                base_vertex: base_vertex.unwrap_or(0),
                instances,
                viewport: prepared.viewport,
                cull: prepared.cull,
            })
            .map_err(|error| self.0.render_error(error))
    }
}

fn range(first: u32, count: u32) -> Result<Range<u32>> {
    Ok(first..first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?)
}
