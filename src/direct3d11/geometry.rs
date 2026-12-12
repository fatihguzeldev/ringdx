use super::{
    Buffer, ClassInstance, ClassLinkage, Device, Error, FeatureLevel, ImmediateContext, Result,
    class_linkage::{BoundShader, ShaderProgram},
    shader::shader_error,
    stream_output,
};
pub(super) use crate::graphics::modern::stages::GeometryProgram as Program;
use crate::{graphics::modern::GeometryStage, shaders::dxbc};
use std::rc::Rc;

#[derive(Clone)]
pub struct GeometryShader(pub(super) Device, pub(super) Rc<ShaderProgram<Program>>);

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
    pub(super) shader: Option<BoundShader<Program>>,
}

impl Device {
    pub fn create_geometry_shader(&self, bytecode: &[u8]) -> Result<GeometryShader> {
        self.create_geometry_shader_with_linkage(bytecode, None)
    }

    pub fn create_geometry_shader_with_linkage(
        &self,
        bytecode: &[u8],
        linkage: Option<&ClassLinkage>,
    ) -> Result<GeometryShader> {
        let program = ShaderProgram::create(self, bytecode, linkage, |device, bytes| {
            Ok(Rc::new(Program {
                stage: GeometryStage::Shader(Rc::new(device.parse_geometry_shader(bytes)?)),
                stream_output: None,
            }))
        })?;
        Ok(GeometryShader(self.clone(), program))
    }

    pub fn create_geometry_shader_with_stream_output(
        &self,
        bytecode: &[u8],
        elements: &[super::StreamOutputElement<'_>],
        strides: &[u32],
        rasterized: bool,
    ) -> Result<GeometryShader> {
        self.create_stream_geometry(
            bytecode,
            elements.iter().copied().map(|element| (0, element)),
            strides,
            rasterized.then_some(0),
        )
    }

    pub fn create_geometry_shader_with_streams(
        &self,
        bytecode: &[u8],
        elements: &[(u8, super::StreamOutputElement<'_>)],
        strides: &[u32],
        rasterized_stream: Option<u8>,
    ) -> Result<GeometryShader> {
        self.create_geometry_shader_with_streams_and_linkage(
            bytecode,
            elements,
            strides,
            rasterized_stream,
            None,
        )
    }

    pub fn create_geometry_shader_with_streams_and_linkage(
        &self,
        bytecode: &[u8],
        elements: &[(u8, super::StreamOutputElement<'_>)],
        strides: &[u32],
        rasterized_stream: Option<u8>,
        linkage: Option<&ClassLinkage>,
    ) -> Result<GeometryShader> {
        let Some(linkage) = linkage else {
            return self.create_stream_geometry(
                bytecode,
                elements.iter().copied(),
                strides,
                rasterized_stream,
            );
        };
        let elements: Vec<_> = elements
            .iter()
            .map(|(stream, element)| {
                (
                    *stream,
                    element.semantic.map(str::to_owned),
                    super::StreamOutputElement {
                        semantic: None,
                        ..*element
                    },
                )
            })
            .collect();
        let strides = strides.to_vec();
        let program =
            ShaderProgram::create(self, bytecode, Some(linkage), move |device, bytes| {
                let elements = elements.iter().map(|(stream, semantic, element)| {
                    (
                        *stream,
                        super::StreamOutputElement {
                            semantic: semantic.as_deref(),
                            ..*element
                        },
                    )
                });
                device.stream_geometry(bytes, elements, &strides, rasterized_stream)
            })?;
        Ok(GeometryShader(self.clone(), program))
    }

    fn create_stream_geometry<'a>(
        &self,
        bytecode: &[u8],
        elements: impl IntoIterator<Item = (u8, super::StreamOutputElement<'a>)>,
        strides: &[u32],
        rasterized_stream: Option<u8>,
    ) -> Result<GeometryShader> {
        let program = self.stream_geometry(bytecode, elements, strides, rasterized_stream)?;
        Ok(GeometryShader(
            self.clone(),
            ShaderProgram::unlinked(program),
        ))
    }

    fn stream_geometry<'a>(
        &self,
        bytecode: &[u8],
        elements: impl IntoIterator<Item = (u8, super::StreamOutputElement<'a>)>,
        strides: &[u32],
        rasterized_stream: Option<u8>,
    ) -> Result<Rc<Program>> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        let stage = match dxbc::StreamOutputSource::parse(bytecode).map_err(shader_error)? {
            dxbc::StreamOutputSource::Geometry => {
                GeometryStage::Shader(Rc::new(self.parse_geometry_shader(bytecode)?))
            }
            dxbc::StreamOutputSource::Producer { outputs, model } => {
                if self.feature_level().is_some_and(|level| {
                    model.is_some_and(|model| !level.accepts_standard_shader_model(model))
                }) {
                    return Err(Error::UNSUPPORTED);
                }
                GeometryStage::Passthrough(Rc::from(outputs))
            }
        };
        let stream_output = stream_output::layout(&stage, elements, strides, rasterized_stream)?;
        Ok(Rc::new(Program {
            stage,
            stream_output: Some(Rc::new(stream_output)),
        }))
    }

    fn parse_geometry_shader(&self, bytecode: &[u8]) -> Result<dxbc::GeometryShader> {
        self.dxgi_device().check_live()?;
        let geometry = dxbc::GeometryShader::parse(bytecode).map_err(shader_error)?;
        self.check_tiled_feedback(geometry.uses_tiled_feedback())?;
        if geometry.requires_unordered_access()
            && self
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level11_1)
        {
            return Err(Error::UNSUPPORTED);
        }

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
        self.set_geometry_shader_classes(shader, &[])
    }

    pub fn set_geometry_shader_classes(
        &self,
        shader: Option<&GeometryShader>,
        instances: &[ClassInstance],
    ) -> Result<()> {
        self.set_shader(
            shader.map(|shader| (&shader.0, &shader.1)),
            instances,
            |bindings| &mut bindings.geometry.shader,
        )
    }

    pub fn set_geometry_constant_buffer(&self, slot: u32, buffer: Option<&Buffer>) -> Result<()> {
        self.set_constant_buffer_range(super::ConstantStage::Geometry, slot, buffer, None)
    }

    pub fn geometry_constant_buffer(&self, slot: u32) -> Option<Buffer> {
        self.constant_buffer_range(super::ConstantStage::Geometry, slot)
            .map(|(buffer, _)| buffer)
    }

    pub fn geometry_shader(&self) -> Option<GeometryShader> {
        let bindings = self.context_state().bindings.borrow();
        Some(GeometryShader(
            self.0.clone(),
            bindings.geometry.shader.as_ref()?.original.clone(),
        ))
    }
}

#[cfg(test)]
#[test]
fn geometry_atomic_shader_reflects_an_output_merger_uav() {
    let shader = dxbc::GeometryShader::parse(&super::test_dxbc::atomic_geometry_shader()).unwrap();
    assert!(shader.storage_buffers().is_empty());
    let shader = shader.uav_shader().unwrap();
    let bindings: Vec<_> = shader.buffer_uavs().collect();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].slot, 1);
}
