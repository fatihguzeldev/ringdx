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

pub(super) fn link(
    vertex: &Rc<dxbc::Shader>,
    hull: &Rc<dxbc::HullShader>,
    domain: &Rc<dxbc::DomainShader>,
    geometry: Option<&Rc<super::geometry::Program>>,
    pixel: Option<&dxbc::Shader>,
    inputs: Vec<crate::graphics::modern::VertexInput>,
    points: u8,
) -> Result<(
    crate::graphics::modern::Pipeline,
    crate::graphics::modern::TessellationPipeline,
    Option<crate::graphics::modern::GeometryPipeline>,
)> {
    use crate::graphics::{modern, programmable::Assembly};
    use dxbc::TessellationOutput;

    let layout = hull.layout();
    if layout.input_control_points != u32::from(points) {
        return Err(Error::INVALID_CALL);
    }
    hull.link_vertex(vertex).map_err(shader_error)?;
    hull.link_domain(domain).map_err(shader_error)?;
    let capture = vertex.vertex_capture().map_err(shader_error)?;
    #[allow(unused_mut)]
    let mut plan = modern::TessellationPipeline {
        hull: hull.clone(),
        domain: domain.clone(),
        capture: Rc::new(capture.program),
        input_registers: capture.input_registers,
        capture_registers: capture.output_registers,
        inputs,
        #[cfg(target_arch = "wasm32")]
        demand: None,
        #[cfg(target_arch = "wasm32")]
        resident: None,
    };
    let topology = match layout.output {
        TessellationOutput::Points => Assembly::Points,
        TessellationOutput::Lines => Assembly::Lines,
        TessellationOutput::TrianglesClockwise | TessellationOutput::TrianglesCounterClockwise => {
            Assembly::Triangles
        }
    };
    #[cfg(target_arch = "wasm32")]
    if hull.supports_resident(vertex, domain) {
        let samples = [hull.sampled_resources(), domain.sampled_resources()]
            .into_iter()
            .chain(
                geometry
                    .and_then(|geometry| geometry.stage.shader())
                    .map(|shader| shader.sampled_resources()),
            );
        plan.resident = Some(modern::ResidentRasterStages::new(vertex, samples, pixel));
    }
    if let Some(geometry) = geometry {
        let topology = InputTopology::Regular(topology);
        let (raster, stage) =
            super::geometry::link_raster(domain.outputs(), geometry, pixel, topology)?;
        #[cfg(target_arch = "wasm32")]
        let capture_demand = if geometry.stream_output.is_some() {
            hull.link_resident_capture(
                vertex,
                domain,
                stage.shader().map(Rc::as_ref),
                topology,
                !plan.inputs.is_empty(),
            )
            .map(Rc::from)
        } else {
            None
        };
        #[cfg(target_arch = "wasm32")]
        let capture_vertex_buffers = capture_demand
            .as_ref()
            .map_or_else(Vec::new, |_| vertex.resident_buffer_srvs().to_vec());
        #[cfg(target_arch = "wasm32")]
        let capture_vertex =
            (capture_demand.is_some() && !plan.inputs.is_empty()).then(|| vertex.clone());
        #[cfg(target_arch = "wasm32")]
        let capture_samples = plan
            .resident
            .as_ref()
            .filter(|_| capture_demand.is_some())
            .map_or_else(modern::RasterSampledResources::default, |resident| {
                resident.producer_samples.clone()
            });
        let geometry = modern::GeometryPipeline {
            stage,
            capture: plan.capture.clone(),
            input_registers: plan.input_register_count(),
            capture_registers: domain.output_register_count(),
            inputs: Vec::new(),
            topology,
            stream_output: geometry.stream_output.clone(),
            #[cfg(target_arch = "wasm32")]
            demand: None,
            #[cfg(target_arch = "wasm32")]
            capture_demand,
            #[cfg(target_arch = "wasm32")]
            capture_samples,
            #[cfg(target_arch = "wasm32")]
            capture_vertex_buffers,
            #[cfg(target_arch = "wasm32")]
            capture_vertex,
            #[cfg(target_arch = "wasm32")]
            passthrough_raster: None,
            #[cfg(target_arch = "wasm32")]
            resident: None,
        };
        return Ok((raster, plan, Some(geometry)));
    }

    let linked =
        dxbc::Pipeline::link_captured_outputs(domain.outputs(), pixel).map_err(shader_error)?;
    let registers = domain
        .outputs()
        .iter()
        .fold(0u32, |mask, output| mask | 1 << output.location);
    let attributes = (0..32)
        .filter(|location| registers & (1 << location) != 0)
        .map(|location| modern::VertexAttribute {
            location,
            offset: location * 16,
            format: modern::VertexFormat::Uint4,
        })
        .collect();
    let raster = modern::Pipeline::from_dxbc(
        &linked,
        vec![modern::VertexInput {
            slot: 0,
            attributes,
            per_instance: false,
        }],
        topology,
    );
    #[cfg(target_arch = "wasm32")]
    if plan.inputs.is_empty()
        && let Some(demand) = hull
            .link_demand(vertex, domain, pixel)
            .map_err(shader_error)?
    {
        let mut expansion = modern::DemandExpansion::new(
            &raster,
            demand.vertex_source,
            demand.vertices_per_patch,
            layout.input_control_points,
        );
        expansion.mesh_source = demand.mesh_source.map(Rc::from);
        plan.demand = Some(expansion);
    }
    Ok((raster, plan, None))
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
