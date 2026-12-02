use super::{
    Buffer, BufferBind, Device, Error, ImmediateContext, Result, resources::BufferStorage,
    shader::shader_error, stream_output,
};
use crate::{
    graphics::{
        modern::{self, InputTopology},
        programmable::Assembly,
    },
    shaders::dxbc::{self, GeometryInput, GeometryOutput, SystemValue},
};
use std::rc::Rc;

#[derive(Clone)]
pub struct GeometryShader(pub(super) Device, pub(super) Rc<Program>);

pub(super) struct Program {
    pub(super) shader: Rc<dxbc::GeometryShader>,
    pub(super) stream_output: Option<Rc<modern::StreamOutputLayout>>,
}

impl GeometryShader {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone, Default)]
pub(super) struct GeometryBindings {
    pub(super) shader: Option<Rc<Program>>,
    pub(super) constants: [Option<Rc<BufferStorage>>; super::context::CONSTANT_SLOTS],
}

impl Device {
    pub fn create_geometry_shader(&self, bytecode: &[u8]) -> Result<GeometryShader> {
        let shader = self.parse_geometry_shader(bytecode)?;
        Ok(GeometryShader(
            self.clone(),
            Rc::new(Program {
                shader: Rc::new(shader),
                stream_output: None,
            }),
        ))
    }

    pub fn create_geometry_shader_with_stream_output(
        &self,
        bytecode: &[u8],
        elements: &[super::StreamOutputElement<'_>],
        strides: &[u32],
        rasterized: bool,
    ) -> Result<GeometryShader> {
        let shader = self.parse_geometry_shader(bytecode)?;
        let stream_output = stream_output::layout(&shader, elements, strides, rasterized)?;
        Ok(GeometryShader(
            self.clone(),
            Rc::new(Program {
                shader: Rc::new(shader),
                stream_output: Some(Rc::new(stream_output)),
            }),
        ))
    }

    fn parse_geometry_shader(&self, bytecode: &[u8]) -> Result<dxbc::GeometryShader> {
        self.dxgi_device().check_live()?;
        let geometry = dxbc::GeometryShader::parse(bytecode).map_err(shader_error)?;
        if self
            .feature_level()
            .is_some_and(|level| !level.accepts_standard_shader_model(geometry.version()))
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(geometry)
    }
}

impl ImmediateContext {
    pub fn set_geometry_shader(&self, shader: Option<&GeometryShader>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if shader.is_some_and(|shader| !self.0.same_object(&shader.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            super::context::replace(
                &mut bindings.geometry.shader,
                shader.map(|shader| shader.1.clone()),
                Rc::ptr_eq,
            )
        });
        Ok(())
    }

    pub fn set_geometry_constant_buffer(&self, slot: u32, buffer: Option<&Buffer>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if slot as usize >= super::context::CONSTANT_SLOTS
            || buffer.is_some_and(|buffer| {
                !self.0.same_object(&buffer.0) || !buffer.desc().bind.contains(BufferBind::CONSTANT)
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            super::context::replace(
                &mut bindings.geometry.constants[slot as usize],
                buffer.map(|buffer| buffer.1.clone()),
                Rc::ptr_eq,
            )
        });
        Ok(())
    }

    pub fn geometry_constant_buffer(&self, slot: u32) -> Option<Buffer> {
        let bindings = self.context_state().bindings.borrow();
        Some(Buffer(
            self.0.clone(),
            bindings.geometry.constants.get(slot as usize)?.clone()?,
        ))
    }

    pub fn geometry_shader(&self) -> Option<GeometryShader> {
        let bindings = self.context_state().bindings.borrow();
        Some(GeometryShader(
            self.0.clone(),
            bindings.geometry.shader.clone()?,
        ))
    }
}

pub(super) fn link(
    vertex: &dxbc::Shader,
    program: &Program,
    pixel: Option<&dxbc::Shader>,
    inputs: Vec<modern::VertexInput>,
    topology: InputTopology,
) -> Result<(modern::Pipeline, modern::GeometryPipeline)> {
    let capture = vertex.vertex_capture().map_err(shader_error)?;
    let raster = link_raster(vertex, vertex.outputs(), program, pixel, topology)?;
    Ok((
        raster,
        modern::GeometryPipeline {
            shader: program.shader.clone(),
            capture: Rc::new(capture.program),
            input_registers: capture.input_registers,
            capture_registers: capture.output_registers,
            inputs,
            topology,
            stream_output: program.stream_output.clone(),
        },
    ))
}

pub(super) fn link_raster(
    vertex: &dxbc::Shader,
    producer: &[dxbc::Input],
    program: &Program,
    pixel: Option<&dxbc::Shader>,
    topology: InputTopology,
) -> Result<modern::Pipeline> {
    let geometry = &program.shader;
    let compatible = match (topology, geometry.input_primitive()) {
        (InputTopology::Regular(Assembly::Points), GeometryInput::Point)
        | (InputTopology::Regular(Assembly::Lines), GeometryInput::Line)
        | (InputTopology::Regular(Assembly::Triangles), GeometryInput::Triangle) => true,
        (InputTopology::Patch(expected), GeometryInput::Patch(declared)) => expected == declared,
        _ => false,
    };
    if !compatible {
        return Err(Error::UNSUPPORTED);
    }
    for input in geometry.inputs() {
        if matches!(
            input.system_value,
            SystemValue::PrimitiveId | SystemValue::GeometryInstanceId
        ) {
            continue;
        }
        let used = geometry
            .input_read_masks()
            .get(input.location as usize)
            .copied()
            .unwrap_or(0)
            & input.mask;
        if used == 0 {
            continue;
        }
        if !producer.iter().any(|output| {
            output.semantic.eq_ignore_ascii_case(&input.semantic)
                && output.semantic_index == input.semantic_index
                && output.component_type == input.component_type
                && output.system_value == input.system_value
                && output.location == input.location
                && used & !output.mask == 0
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
    }

    let rasterized = program
        .stream_output
        .as_ref()
        .is_none_or(|stream| stream.rasterized);
    let linked = if rasterized {
        dxbc::Pipeline::link_captured_outputs(geometry.outputs(), pixel)
    } else {
        dxbc::Pipeline::link_without_pixel(vertex)
    }
    .map_err(shader_error)?;
    let mut registers = 0u32;
    for output in geometry.outputs() {
        registers |= 1u32 << output.location;
    }
    let attributes = (0..32)
        .filter(|location| registers & (1 << location) != 0)
        .map(|location| modern::VertexAttribute {
            location,
            offset: location * 16,
            format: modern::VertexFormat::Uint4,
        })
        .collect();
    let raster_topology = match geometry.output_topology() {
        GeometryOutput::PointList => Assembly::Points,
        GeometryOutput::LineStrip => Assembly::Lines,
        GeometryOutput::TriangleStrip => Assembly::Triangles,
    };
    Ok(modern::Pipeline::from_dxbc(
        &linked,
        vec![modern::VertexInput {
            slot: 0,
            attributes,
            per_instance: false,
        }],
        raster_topology,
    ))
}
