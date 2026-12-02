use super::{Device, Error, Result, context::VERTEX_SLOTS};
use crate::{
    graphics::modern::{VertexAttribute, VertexFormat, VertexInput},
    shaders::{ShaderError, ShaderFault, ShaderStage, dxbc},
};
use std::rc::Rc;

#[derive(Clone)]
pub struct VertexShader(pub(super) Device, pub(super) Rc<dxbc::Shader>);

#[derive(Clone)]
pub struct PixelShader(pub(super) Device, pub(super) Rc<dxbc::Shader>);

impl VertexShader {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl PixelShader {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputElement<'a> {
    pub semantic: &'a str,
    pub semantic_index: u32,
    pub format: VertexFormat,
    pub slot: u32,
    pub offset: u32,
    pub per_instance: bool,
}

#[derive(Clone)]
pub struct InputLayout(pub(super) Device, pub(super) Rc<LayoutState>);

pub(super) struct LayoutState {
    shader: Rc<dxbc::Shader>,
    pub(super) inputs: Vec<VertexInput>,
}

impl InputLayout {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_vertex_shader(&self, bytecode: &[u8]) -> Result<VertexShader> {
        Ok(VertexShader(
            self.clone(),
            self.create_shader(bytecode, ShaderStage::Vertex)?,
        ))
    }

    pub fn create_pixel_shader(&self, bytecode: &[u8]) -> Result<PixelShader> {
        Ok(PixelShader(
            self.clone(),
            self.create_shader(bytecode, ShaderStage::Pixel)?,
        ))
    }

    fn create_shader(&self, bytecode: &[u8], stage: ShaderStage) -> Result<Rc<dxbc::Shader>> {
        self.dxgi_device().check_live()?;
        let shader = dxbc::Shader::parse(bytecode, stage).map_err(shader_error)?;
        if self
            .feature_level()
            .is_some_and(|level| !match shader.downlevel_profile() {
                Some(profile) => level.accepts_downlevel_profile(profile),
                None => level.accepts_standard_shader_model(shader.version()),
            })
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(Rc::new(shader))
    }

    pub fn create_input_layout(
        &self,
        elements: &[InputElement<'_>],
        vertex: &VertexShader,
    ) -> Result<InputLayout> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&vertex.0) || elements.len() > VERTEX_SLOTS {
            return Err(Error::INVALID_ARGUMENT);
        }

        let level = self.feature_level();
        let max_slots = level.map_or(VERTEX_SLOTS, |level| {
            level.minimum_limits().streams as usize
        });
        let mut slots: [Option<VertexInput>; VERTEX_SLOTS] = Default::default();
        let mut relative_end = [0u32; VERTEX_SLOTS];
        let mut classification = [None; VERTEX_SLOTS];
        let mut supplied = 0usize;
        let signature = vertex.1.inputs();
        for (i, element) in elements.iter().enumerate() {
            let slot = element.slot as usize;
            if slot >= max_slots
                || element.semantic.is_empty()
                || elements[..i].iter().any(|other| {
                    other.semantic.eq_ignore_ascii_case(element.semantic)
                        && other.semantic_index == element.semantic_index
                })
                || classification[slot]
                    .is_some_and(|per_instance| per_instance != element.per_instance)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if element.per_instance
                && level.is_some_and(|level| level < super::FeatureLevel::Level9_3)
            {
                return Err(Error::UNSUPPORTED);
            }
            classification[slot] = Some(element.per_instance);
            let offset = if element.offset == u32::MAX {
                relative_end[slot]
            } else {
                element.offset
            };
            relative_end[slot] = offset
                .checked_add(element.format.bytes())
                .ok_or(Error::INVALID_ARGUMENT)?;
            if !offset.is_multiple_of(4) {
                return Err(Error::UNSUPPORTED);
            }

            let Some(input) = signature.iter().find(|input| {
                input.system_value == dxbc::SystemValue::Arbitrary
                    && input.semantic.eq_ignore_ascii_case(element.semantic)
                    && input.semantic_index == element.semantic_index
            }) else {
                continue;
            };
            if input.component_type != component_type(element.format) {
                return Err(Error::UNSUPPORTED);
            }
            let stream = slots[slot].get_or_insert_with(|| VertexInput {
                slot: element.slot,
                attributes: Vec::new(),
                per_instance: element.per_instance,
            });
            stream.attributes.push(VertexAttribute {
                location: input.location,
                offset,
                format: element.format,
            });
            supplied += 1;
        }
        if supplied != arbitrary_input_count(&vertex.1) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let inputs: Vec<_> = slots.into_iter().flatten().collect();
        if inputs.len() > self.context_state().limits.streams as usize {
            return Err(Error::UNSUPPORTED);
        }
        Ok(InputLayout(
            self.clone(),
            Rc::new(LayoutState {
                shader: vertex.1.clone(),
                inputs,
            }),
        ))
    }
}

impl LayoutState {
    pub(super) fn accepts(&self, shader: &Rc<dxbc::Shader>) -> bool {
        Rc::ptr_eq(shader, &self.shader)
            || (arbitrary_input_count(shader) == arbitrary_input_count(&self.shader)
                && shader
                    .inputs()
                    .iter()
                    .filter(|input| input.system_value == dxbc::SystemValue::Arbitrary)
                    .all(|input| {
                        self.shader.inputs().iter().any(|other| {
                            other.system_value == input.system_value
                                && other.semantic.eq_ignore_ascii_case(&input.semantic)
                                && other.semantic_index == input.semantic_index
                                && other.component_type == input.component_type
                                && other.mask == input.mask
                                && other.location == input.location
                        })
                    }))
    }
}

pub(super) fn arbitrary_input_count(shader: &dxbc::Shader) -> usize {
    shader
        .inputs()
        .iter()
        .filter(|input| input.system_value == dxbc::SystemValue::Arbitrary)
        .count()
}

pub(super) fn shader_error(error: ShaderError) -> Error {
    match error.fault {
        ShaderFault::Invalid => Error::INVALID_ARGUMENT,
        ShaderFault::Unsupported => Error::UNSUPPORTED,
    }
}

fn component_type(format: VertexFormat) -> dxbc::ComponentType {
    match format {
        VertexFormat::Float1
        | VertexFormat::Float2
        | VertexFormat::Float3
        | VertexFormat::Float4
        | VertexFormat::Unorm8x4 => dxbc::ComponentType::Float,
        VertexFormat::Uint1 | VertexFormat::Uint2 | VertexFormat::Uint3 | VertexFormat::Uint4 => {
            dxbc::ComponentType::Uint
        }
        VertexFormat::Sint1 | VertexFormat::Sint2 | VertexFormat::Sint3 | VertexFormat::Sint4 => {
            dxbc::ComponentType::Sint
        }
    }
}
