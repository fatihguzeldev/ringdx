use super::{
    Buffer, ClassInstance, ClassLinkage, Device, Error, FeatureLevel, ImmediateContext, Result,
    class_linkage::{BoundShader, ShaderProgram},
    context::replace,
    shader::shader_error,
};
use crate::{graphics::modern::InputTopology, shaders::dxbc};
use std::rc::Rc;

#[derive(Clone)]
pub struct HullShader(pub(super) Device, Rc<ShaderProgram<dxbc::HullShader>>);

#[derive(Clone)]
pub struct DomainShader(pub(super) Device, Rc<ShaderProgram<dxbc::DomainShader>>);

macro_rules! shader_handles {
    ($(($handle:ident, $create:ident, $create_linked:ident, $set:ident, $set_linked:ident, $get:ident, $field:ident, $routes:expr)),+ $(,)?) => {
        $(impl $handle {
            pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
                crate::direct3d11::weak_native(&self.1)
            }

            pub fn device(&self) -> Device {
                self.0.clone()
            }

            pub fn same_object(&self, other: &Self) -> bool {
                Rc::ptr_eq(&self.1, &other.1)
            }
        }

        impl Device {
            pub fn $create(&self, bytecode: &[u8]) -> Result<$handle> {
                self.$create_linked(bytecode, None)
            }

            pub fn $create_linked(&self, bytecode: &[u8], linkage: Option<&ClassLinkage>) -> Result<$handle> {
                self.check_tessellation()?;
                let program = ShaderProgram::create(self, bytecode, linkage, |device, bytes| {
                    let shader = dxbc::$handle::parse(bytes).map_err(shader_error)?;
                    device.check_tiled_feedback(shader.uses_tiled_feedback())?;
                    if shader.requires_unordered_access() && device.feature_level().is_some_and(|level| level < FeatureLevel::Level11_1) {
                        return Err(Error::UNSUPPORTED);
                    }
                    if ($routes)(&shader) && !device.raster_capabilities().vp_and_rt_array_index_from_any_shader {
                        return Err(Error::UNSUPPORTED);
                    }
                    Ok(Rc::new(shader))
                })?;
                Ok($handle(self.clone(), program))
            }
        }

        impl ImmediateContext {
            pub fn $set(&self, shader: Option<&$handle>) -> Result<()> {
                self.$set_linked(shader, &[])
            }

            pub fn $set_linked(&self, shader: Option<&$handle>, instances: &[ClassInstance]) -> Result<()> {
                self.set_shader(
                    shader.map(|shader| (&shader.0, &shader.1)),
                    instances,
                    |bindings| &mut bindings.tessellation.$field,
                )
            }

            pub fn $get(&self) -> Option<$handle> {
                let bindings = self.context_state().bindings.borrow();
                Some($handle(self.0.clone(), bindings.tessellation.$field.as_ref()?.original.clone()))
            }
        })+
    };
}

shader_handles! {
    (HullShader, create_hull_shader, create_hull_shader_with_linkage, set_hull_shader, set_hull_shader_classes, hull_shader, hull, |_: &dxbc::HullShader| false),
    (DomainShader, create_domain_shader, create_domain_shader_with_linkage, set_domain_shader, set_domain_shader_classes, domain_shader, domain,
        |shader: &dxbc::DomainShader| shader.outputs().iter().any(|output| output.system_value.routes_rasterizer())),

}

#[derive(Clone, Default)]
pub(super) struct TessellationBindings {
    pub(super) hull: Option<BoundShader<dxbc::HullShader>>,
    pub(super) domain: Option<BoundShader<dxbc::DomainShader>>,
}

impl Device {
    fn check_tessellation(&self) -> Result<()> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level11_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }
}

impl ImmediateContext {
    pub fn set_patch_topology(&self, control_points: Option<u8>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if let Some(points) = control_points {
            if !(1..=32).contains(&points) {
                return Err(Error::INVALID_ARGUMENT);
            }
            self.0.check_tessellation()?;
        }
        self.context_state().update(|bindings| {
            replace(
                &mut bindings.topology,
                control_points.map(InputTopology::Patch),
                PartialEq::eq,
            )
        });
        Ok(())
    }

    pub fn patch_topology(&self) -> Option<u8> {
        match self.input_topology() {
            Some(InputTopology::Patch(points)) => Some(points),
            _ => None,
        }
    }

    pub fn set_hull_constant_buffer(&self, slot: u32, buffer: Option<&Buffer>) -> Result<()> {
        self.set_constant_buffer_range(super::ConstantStage::Hull, slot, buffer, None)
    }

    pub fn set_domain_constant_buffer(&self, slot: u32, buffer: Option<&Buffer>) -> Result<()> {
        self.set_constant_buffer_range(super::ConstantStage::Domain, slot, buffer, None)
    }

    pub fn hull_constant_buffer(&self, slot: u32) -> Option<Buffer> {
        self.constant_buffer_range(super::ConstantStage::Hull, slot)
            .map(|(buffer, _)| buffer)
    }

    pub fn domain_constant_buffer(&self, slot: u32) -> Option<Buffer> {
        self.constant_buffer_range(super::ConstantStage::Domain, slot)
            .map(|(buffer, _)| buffer)
    }
}

#[cfg(test)]
#[test]
fn tessellation_atomic_shaders_reflect_the_shared_output_merger_slot() {
    let (hull, domain) = super::test_dxbc::atomic_tessellation_shaders();
    let hull = dxbc::HullShader::parse(&hull).unwrap();
    let domain = dxbc::DomainShader::parse(&domain).unwrap();
    hull.link_domain(&domain).unwrap();
    assert!(hull.storage_buffers().is_empty());
    assert!(domain.storage_buffers().is_empty());
    assert_eq!(hull.buffer_uavs()[0].slot, 1);
    assert!(
        domain
            .uav_shader()
            .unwrap()
            .buffer_uavs()
            .eq(hull.buffer_uavs().iter().copied())
    );
}

#[cfg(test)]
#[test]
fn typed_hull_and_domain_atomics_reflect_the_shared_output_merger_slot() {
    let (hull, domain) = super::test_dxbc::typed_uav_tessellation_shaders();
    let hull = dxbc::HullShader::parse(&hull).unwrap();
    let domain = dxbc::DomainShader::parse(&domain).unwrap();
    hull.link_domain(&domain).unwrap();

    let [binding] = hull.texture_uavs() else {
        panic!("expected one globally declared typed UAV");
    };
    assert_eq!(binding.slot, 1);
    assert!(binding.atomic());
    assert_eq!(domain.uav_shader().unwrap().texture_uavs(), &[*binding]);
}
