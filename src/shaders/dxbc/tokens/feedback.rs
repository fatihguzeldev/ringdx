//! Feedback is a linked instruction. Its UAV is an opaque reduction target,
//! never a raw buffer, even though it shares the storage register file.
use super::{
    Cursor, Modifier, Register, ShaderError, Source, StorageAccess, StorageKind, StorageUse,
    TextureComponent, TextureDimension,
};

#[derive(Clone, Copy, Debug)]
pub(in crate::shaders::dxbc) enum Method {
    Implicit,
    Bias(Source),
    Level(Source),
    Grad(Source, Source),
}

#[derive(Clone, Copy, Debug)]
pub(in crate::shaders::dxbc) struct FeedbackWrite {
    pub storage: StorageUse,
    pub texture: u32,
    pub sampler: u32,
    pub uv: Source,
    pub method: Method,
    pub clamp: Option<Source>,
}

impl FeedbackWrite {
    pub(in crate::shaders::dxbc) fn implicit(&self) -> bool {
        matches!(self.method, Method::Implicit | Method::Bias(_))
    }
}

pub(super) struct Target {
    pub storage: StorageUse,
    pub texture: u32,
    pub sampler: u32,
    pub array: bool,
}

impl Target {
    pub(super) fn parse(
        operands: &mut Cursor<'_>,
        textures: &[Option<(TextureDimension, TextureComponent, u32)>],
        region_used: bool,
        at: usize,
    ) -> Result<Self, ShaderError> {
        let invalid = || ShaderError::invalid(at, "invalid sampler feedback descriptors");
        let map = operands.operand()?;
        let resource = operands.operand()?.source(at)?;
        let state = operands.operand()?.source(at)?;
        let (Register::Uav(slot), Register::Resource(texture), Register::Sampler(sampler)) =
            (map.register, resource.register, state.register)
        else {
            return Err(invalid());
        };
        let Some((
            dimension @ (TextureDimension::D2 | TextureDimension::D2Array),
            TextureComponent::Float,
            _,
        )) = textures.get(texture as usize).copied().flatten()
        else {
            return Err(invalid());
        };
        if map.write_mask(at)? != 15
            || resource.swizzle != [0, 1, 2, 3]
            || !matches!(
                (resource.modifier, state.modifier),
                (Modifier::Identity, Modifier::Identity)
            )
        {
            return Err(invalid());
        }
        let array = dimension == TextureDimension::D2Array;
        Ok(Self {
            storage: StorageUse {
                kind: StorageKind::Feedback {
                    min_mip: !region_used,
                    array,
                },
                access: StorageAccess::ReadWrite,
                slot,
            },
            texture,
            sampler,
            array,
        })
    }
    pub(super) fn read(
        self,
        code: u32,
        clamp: bool,
        mut source: impl FnMut(u8) -> Result<Source, ShaderError>,
    ) -> Result<FeedbackWrite, ShaderError> {
        let uv = source(if self.array { 7 } else { 3 })?;
        let method = match code {
            0x700 => Method::Implicit,
            0x701 => Method::Bias(source(1)?),
            0x702 => Method::Level(source(1)?),
            0x703 => Method::Grad(source(3)?, source(3)?),
            _ => unreachable!(),
        };
        Ok(FeedbackWrite {
            storage: self.storage,
            texture: self.texture,
            sampler: self.sampler,
            uv,
            method,
            clamp: clamp.then(|| source(1)).transpose()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::shaders::{
        ShaderStage,
        dxbc::{BindingModel, ComputeShader, Pipeline, Shader, registers},
    };

    fn validate(source: &str) {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn feedback_linked_compute_level_array_and_grad() {
        for bytes in [
            &include_bytes!("../../../../tests/support/dxil/write_feedback_level.cs.dxil")[..],
            include_bytes!("../../../../tests/support/dxil/write_feedback_grad.cs.dxil"),
            include_bytes!("../../../../tests/support/dxil/write_feedback_array.cs.dxil"),
            include_bytes!("../../../../tests/support/dxil/write_feedback_anisotropic.cs.dxil"),
        ] {
            let (bytes, _) = registers(bytes).unwrap();
            assert!(ComputeShader::parse(&bytes).is_err());
            let shader = ComputeShader::parse_with_bindings(&bytes, BindingModel::Linked).unwrap();
            validate(shader.source());
        }
    }

    #[test]
    fn feedback_linked_preraster_level_and_gradient() {
        use crate::shaders::dxbc::{DomainShader, GeometryShader, HullShader, StorageKind};
        macro_rules! linked {
            ($stage:literal) => {
                registers(include_bytes!(concat!(
                    "../../../../tests/support/dxil/write_feedback.",
                    $stage,
                    ".dxil"
                )))
                .unwrap()
                .0
            };
        }
        let model = BindingModel::Linked;
        let vertex =
            Shader::parse_with_bindings(&linked!("vs"), ShaderStage::Vertex, model).unwrap();
        let hull = HullShader::parse_with_bindings(&linked!("hs"), model).unwrap();
        let domain = DomainShader::parse_with_bindings(&linked!("ds"), model).unwrap();
        let geometry = GeometryShader::parse_with_bindings(&linked!("gs"), model).unwrap();
        hull.link_domain(&domain).unwrap();
        let resources = vertex.sampled_resources();
        assert_eq!(resources.textures.len(), 1);
        assert!(resources.textures[0].feedback_only);
        assert!(resources.uses_texture_load);
        for view in [
            vertex.buffer_uavs().next(),
            hull.buffer_uavs().first().copied(),
            domain.uav_shader().unwrap().buffer_uavs().next(),
            geometry.uav_shader().unwrap().buffer_uavs().next(),
        ] {
            assert_eq!(
                view.unwrap().kind,
                StorageKind::Feedback {
                    min_mip: true,
                    array: false
                }
            );
        }
    }

    #[test]
    fn feedback_hull_phases_share_the_image_and_sampler_in_both_orders() {
        use crate::shaders::dxbc::HullShader;

        for shader in [
            include_bytes!("../../../../tests/support/dxil/feedback_control.hs.dxil").as_slice(),
            include_bytes!("../../../../tests/support/dxil/feedback_patch.hs.dxil").as_slice(),
        ] {
            let (tokens, _) = registers(shader).unwrap();
            let hull = HullShader::parse_with_bindings(&tokens, BindingModel::Linked).unwrap();
            let resources = hull.sampled_resources();
            assert_eq!(resources.textures.len(), 1);
            assert!(!resources.textures[0].feedback_only);
            assert_eq!(resources.textures[0].feedback_uavs, 1);
            assert_eq!(resources.samplers.len(), 1);
            let sampler = resources.samplers[0];
            assert!(sampler.native && sampler.manual);
            assert_eq!(resources.pairs.len(), 1);
            assert!(resources.pairs[0].filters);
            let declaration = format!("var dx_samp{}: sampler;", sampler.binding());
            assert_eq!(hull.source().matches(&declaration).count(), 1);
        }
    }

    #[test]
    fn feedback_linked_pixel_implicit_bias_and_discard() {
        let (vs, _) = registers(include_bytes!(
            "../../../../tests/support/dxil/passthrough.vs.dxil"
        ))
        .unwrap();
        let vertex =
            Shader::parse_with_bindings(&vs, ShaderStage::Vertex, BindingModel::Linked).unwrap();
        for bytes in [
            &include_bytes!("../../../../tests/support/dxil/write_feedback.ps.dxil")[..],
            include_bytes!("../../../../tests/support/dxil/write_feedback_bias.ps.dxil"),
            include_bytes!("../../../../tests/support/dxil/write_feedback_discard.ps.dxil"),
        ] {
            let (ps, _) = registers(bytes).unwrap();
            let pixel =
                Shader::parse_with_bindings(&ps, ShaderStage::Pixel, BindingModel::Linked).unwrap();
            validate(Pipeline::link(&vertex, &pixel).unwrap().source());
        }
    }
}
