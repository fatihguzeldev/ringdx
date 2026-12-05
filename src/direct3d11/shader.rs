use super::{
    ClassLinkage, Device, Error, FeatureLevel, Result, class_linkage::ShaderProgram,
    context::VERTEX_SLOTS,
};
use crate::{
    graphics::modern::{VertexAttribute, VertexFormat, VertexInput},
    shaders::{ShaderError, ShaderFault, ShaderStage, dxbc},
};
use std::rc::Rc;

#[derive(Clone)]
pub struct VertexShader(
    pub(super) Device,
    pub(super) Rc<ShaderProgram<dxbc::Shader>>,
);

#[derive(Clone)]
pub struct PixelShader(
    pub(super) Device,
    pub(super) Rc<ShaderProgram<dxbc::Shader>>,
);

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
    pub(super) instance_steps: [u32; VERTEX_SLOTS],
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
        self.create_vertex_shader_with_linkage(bytecode, None)
    }

    pub fn create_vertex_shader_with_linkage(
        &self,
        bytecode: &[u8],
        linkage: Option<&ClassLinkage>,
    ) -> Result<VertexShader> {
        Ok(VertexShader(
            self.clone(),
            ShaderProgram::create(self, bytecode, linkage, |device, bytes| {
                device.create_shader(bytes, ShaderStage::Vertex)
            })?,
        ))
    }

    pub fn create_pixel_shader(&self, bytecode: &[u8]) -> Result<PixelShader> {
        self.create_pixel_shader_with_linkage(bytecode, None)
    }

    pub fn create_pixel_shader_with_linkage(
        &self,
        bytecode: &[u8],
        linkage: Option<&ClassLinkage>,
    ) -> Result<PixelShader> {
        Ok(PixelShader(
            self.clone(),
            ShaderProgram::create(self, bytecode, linkage, |device, bytes| {
                device.create_shader(bytes, ShaderStage::Pixel)
            })?,
        ))
    }

    fn create_shader(&self, bytecode: &[u8], stage: ShaderStage) -> Result<Rc<dxbc::Shader>> {
        self.dxgi_device().check_live()?;
        let shader = dxbc::Shader::parse(bytecode, stage).map_err(shader_error)?;
        self.check_tiled_feedback(shader.uses_tiled_feedback())?;
        if self
            .feature_level()
            .is_some_and(|level| !match shader.downlevel_profile() {
                Some(profile) => level.accepts_downlevel_profile(profile),
                None => level.accepts_standard_shader_model(shader.version()),
            })
        {
            return Err(Error::UNSUPPORTED);
        }
        if self
            .feature_level()
            .is_some_and(|level| level < super::FeatureLevel::Level11_1)
            && (shader.uses_extended_uav_slots()
                || stage == ShaderStage::Vertex && shader.requires_unordered_access())
        {
            return Err(Error::UNSUPPORTED);
        }
        if stage == ShaderStage::Vertex
            && shader
                .outputs()
                .iter()
                .any(|output| output.system_value.routes_rasterizer())
            && !self
                .raster_capabilities()
                .vp_and_rt_array_index_from_any_shader
        {
            return Err(Error::UNSUPPORTED);
        }
        if shader.reads_inner_coverage()
            && self.raster_capabilities().conservative_rasterization_tier < 3
        {
            return Err(Error::UNSUPPORTED);
        }
        if shader.writes_stencil_ref() && !self.raster_capabilities().ps_specified_stencil_ref {
            return Err(Error::UNSUPPORTED);
        }
        if shader.rasterizer_ordered_uavs() != 0
            && !self.raster_capabilities().rasterizer_ordered_views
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
        self.input_layout(elements, None, vertex)
    }

    pub fn create_input_layout_with_step_rates(
        &self,
        elements: &[InputElement<'_>],
        steps: &[u32],
        vertex: &VertexShader,
    ) -> Result<InputLayout> {
        if steps.len() != elements.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.input_layout(elements, Some(steps), vertex)
    }

    fn input_layout(
        &self,
        elements: &[InputElement<'_>],
        steps: Option<&[u32]>,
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
        let mut instance_steps = [1; VERTEX_SLOTS];
        let mut supplied = 0usize;
        let signature = vertex.1.program.inputs();
        for (i, element) in elements.iter().enumerate() {
            let slot = element.slot as usize;
            let step = steps.map_or(u32::from(element.per_instance), |steps| steps[i]);
            if slot >= max_slots
                || element.semantic.is_empty()
                || elements[..i].iter().any(|other| {
                    other.semantic.eq_ignore_ascii_case(element.semantic)
                        && other.semantic_index == element.semantic_index
                })
                || !element.per_instance && step != 0
                || classification[slot].is_some_and(|per_instance| {
                    per_instance != element.per_instance
                        || (per_instance && instance_steps[slot] != step)
                })
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if element.per_instance && level.is_some_and(|level| level < FeatureLevel::Level9_3) {
                return Err(Error::UNSUPPORTED);
            }
            classification[slot] = Some(element.per_instance);
            if element.per_instance {
                instance_steps[slot] = step;
            }
            let offset = if element.offset == u32::MAX {
                let alignment = element.format.bytes().min(4);
                relative_end[slot]
                    .checked_next_multiple_of(alignment)
                    .ok_or(Error::INVALID_ARGUMENT)?
            } else {
                element.offset
            };
            relative_end[slot] = offset
                .checked_add(element.format.bytes())
                .ok_or(Error::INVALID_ARGUMENT)?;
            if !offset.is_multiple_of(element.format.bytes().min(4)) {
                return Err(Error::UNSUPPORTED);
            }

            let Some(input) = signature.iter().find(|input| {
                input.system_value == dxbc::SystemValue::Arbitrary
                    && input.semantic.eq_ignore_ascii_case(element.semantic)
                    && input.semantic_index == element.semantic_index
            }) else {
                continue;
            };
            if !vertex_format_supported(level, element.format)
                || input.component_type != component_type(element.format)
            {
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
        if supplied != arbitrary_input_count(&vertex.1.program) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let inputs: Vec<_> = slots.into_iter().flatten().collect();
        if inputs.len() > self.context_state().limits.streams as usize {
            return Err(Error::UNSUPPORTED);
        }
        Ok(InputLayout(
            self.clone(),
            Rc::new(LayoutState {
                shader: vertex.1.program.clone(),
                inputs,
                instance_steps,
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

pub(super) fn vertex_format_for_dxgi(format: u32) -> Option<VertexFormat> {
    use VertexFormat::*;
    Some(match format {
        2 => Float4,
        3 => Uint4,
        4 => Sint4,
        6 => Float3,
        7 => Uint3,
        8 => Sint3,
        13 => Snorm16x4,
        14 => Sint16x4,
        16 => Float2,
        17 => Uint2,
        18 => Sint2,
        28 => Unorm8x4,
        30 => Uint8x4,
        37 => Snorm16x2,
        38 => Sint16x2,
        41 => Float1,
        42 => Uint1,
        43 => Sint1,
        _ => return crate::graphics::modern::PackedVertexFormat::from_dxgi(format).map(Packed),
    })
}

pub(super) fn vertex_format_supported(level: Option<FeatureLevel>, format: VertexFormat) -> bool {
    if matches!(format, VertexFormat::Packed(_)) {
        return level.is_none_or(|level| level >= FeatureLevel::Level10_0);
    }

    use VertexFormat::*;
    level != Some(FeatureLevel::Level9_1)
        || !matches!(
            format,
            Uint1 | Uint2 | Uint3 | Uint4 | Sint1 | Sint2 | Sint3 | Sint4
        )
}

pub(super) fn component_type(format: VertexFormat) -> dxbc::ComponentType {
    match format {
        VertexFormat::Packed(format) => format.component_type(),
        VertexFormat::Float1
        | VertexFormat::Float2
        | VertexFormat::Float3
        | VertexFormat::Float4
        | VertexFormat::Unorm8x4
        | VertexFormat::Snorm16x2
        | VertexFormat::Snorm16x4 => dxbc::ComponentType::Float,
        VertexFormat::Uint1
        | VertexFormat::Uint2
        | VertexFormat::Uint3
        | VertexFormat::Uint4
        | VertexFormat::Uint8x4 => dxbc::ComponentType::Uint,
        VertexFormat::Sint1
        | VertexFormat::Sint2
        | VertexFormat::Sint3
        | VertexFormat::Sint4
        | VertexFormat::Sint16x2
        | VertexFormat::Sint16x4 => dxbc::ComponentType::Sint,
    }
}

#[cfg(test)]
#[test]
fn vertex_atomic_shader_reflects_a_stage_shared_buffer_uav() {
    let bytes = super::test_dxbc::atomic_vertex_shader();
    let vertex = dxbc::Shader::parse(&bytes, ShaderStage::Vertex).unwrap();
    let pixel =
        dxbc::Shader::parse(&super::test_dxbc::flat_pixel_shader(), ShaderStage::Pixel).unwrap();
    let pipeline = dxbc::Pipeline::link(&vertex, &pixel).unwrap();
    let [binding] = pipeline.pixel_unordered_access() else {
        panic!("missing graphics UAV reflection");
    };
    assert_eq!(binding.slot, 1);
    assert_eq!(binding.access, dxbc::StorageAccess::ReadWrite);
    assert_eq!(binding.kind, dxbc::StorageKind::Raw);
}
