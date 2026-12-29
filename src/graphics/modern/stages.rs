//! Shader linking and producer expansion shared by implicit and explicit draw state.
use super::{GeometryStage, InputTopology};
use crate::{
    graphics::modern,
    shaders::{ShaderError, ShaderFault, dxbc},
};
use std::rc::Rc;

mod geometry;
mod stream_output;
mod tessellation;
pub use stream_output::StreamOutputElement;
pub(crate) use stream_output::layout;

pub(crate) fn stream_output_format(dxgi: u32) -> bool {
    matches!(dxgi, 2..=4 | 6..=8 | 16..=18 | 41..=43)
}

pub(crate) enum LinkError {
    Signature,
    Topology,
    Unsupported,
}
impl From<ShaderError> for LinkError {
    fn from(error: ShaderError) -> Self {
        match error.fault {
            ShaderFault::Invalid => Self::Signature,
            ShaderFault::Unsupported => Self::Unsupported,
        }
    }
}
type Result<T> = std::result::Result<T, LinkError>;

pub(crate) struct GeometryProgram {
    pub(crate) stage: GeometryStage,
    pub(crate) stream_output: Option<Rc<modern::StreamOutputLayout>>,
}

#[derive(Clone)]
pub(crate) struct Program {
    pub(crate) raster: Rc<modern::Pipeline>,
    pub(crate) geometry: Option<Rc<modern::GeometryPipeline>>,
    pub(crate) tessellation: Option<Rc<modern::TessellationPipeline>>,
}

pub(crate) struct Stages<'a> {
    pub vertex: &'a Rc<dxbc::Shader>,
    pub pixel: Option<&'a Rc<dxbc::Shader>>,
    pub geometry: Option<&'a Rc<GeometryProgram>>,
    pub hull: Option<&'a Rc<dxbc::HullShader>>,
    pub domain: Option<&'a Rc<dxbc::DomainShader>>,
}
impl Stages<'_> {
    pub fn link(
        self,
        inputs: Vec<modern::VertexInput>,
        topology: InputTopology,
        instance_steps: [u32; 32],
        index_cut: bool,
    ) -> Result<Program> {
        let Self {
            vertex,
            pixel,
            geometry,
            hull,
            domain,
        } = self;
        let (raster, geometry_plan, tessellation) = match (topology, hull, domain, geometry) {
            (topology, None, None, Some(geometry)) => {
                let (raster, plan) = geometry::link(
                    vertex,
                    geometry,
                    pixel.map(Rc::as_ref),
                    inputs,
                    topology,
                    instance_steps,
                    index_cut,
                )?;
                (raster, Some(Rc::new(plan)), None)
            }
            // WGSL exposes subgroup builtins in compute and fragment
            // stages. Capture wave-dependent vertex outputs on the GPU,
            // preserving the native fragment stage and its UAV semantics.
            (InputTopology::Regular(_) | InputTopology::Adjacency(_), None, None, None)
                if vertex.uses_waves() || matches!(topology, InputTopology::Adjacency(_)) =>
            {
                let program = GeometryProgram {
                    stage: modern::GeometryStage::Passthrough(Rc::from(vertex.outputs())),
                    stream_output: None,
                };
                let (raster, plan) = geometry::link(
                    vertex,
                    &program,
                    pixel.map(Rc::as_ref),
                    inputs,
                    topology,
                    instance_steps,
                    index_cut,
                )?;
                (raster, Some(Rc::new(plan)), None)
            }
            (InputTopology::Regular(topology), None, None, None) => {
                let program = match pixel {
                    Some(pixel) => dxbc::Pipeline::link(vertex, pixel),
                    None => dxbc::Pipeline::link_without_pixel(vertex),
                }?;
                (
                    modern::Pipeline::from_dxbc(&program, inputs, topology),
                    None,
                    None,
                )
            }
            (InputTopology::Patch(points), Some(hull), Some(domain), geometry) => {
                let (raster, plan, geometry) = tessellation::link(
                    vertex,
                    hull,
                    domain,
                    geometry,
                    pixel.map(Rc::as_ref),
                    inputs,
                    points,
                )?;
                (raster, geometry.map(Rc::new), Some(Rc::new(plan)))
            }
            _ => return Err(LinkError::Topology),
        };
        let mut raster = modern::Pipeline {
            index_cut,
            instance_steps,
            ..raster
        };
        let gs = geometry_plan
            .as_ref()
            .and_then(|plan| plan.stage.shader())
            .and_then(|shader| shader.uav_shader());
        let hs = tessellation
            .as_ref()
            .map_or(&[][..], |plan| plan.hull.buffer_uavs());
        let ds = tessellation
            .as_ref()
            .and_then(|plan| plan.domain.uav_shader());
        if vertex.has_unordered_access() || gs.is_some() || !hs.is_empty() || ds.is_some() {
            raster.pixel_uavs = dxbc::merge_graphics_uavs(
                raster
                    .pixel_uavs
                    .iter()
                    .copied()
                    .chain(vertex.buffer_uavs())
                    .chain(gs.into_iter().flat_map(dxbc::Shader::buffer_uavs))
                    .chain(hs.iter().copied())
                    .chain(ds.into_iter().flat_map(dxbc::Shader::buffer_uavs)),
            )?;
        }
        if gs.is_some()
            || tessellation.is_some()
            || geometry_plan.is_some() && vertex.has_unordered_access()
        {
            let textures = [Some(vertex.as_ref()), pixel.map(Rc::as_ref), gs, ds]
                .into_iter()
                .flatten()
                .flat_map(dxbc::Shader::texture_uavs)
                .chain(
                    tessellation
                        .iter()
                        .flat_map(|plan| plan.hull.texture_uavs()),
                )
                .copied();
            raster.pixel_storage_textures =
                dxbc::merge_graphics_texture_uavs(textures, &raster.pixel_uavs)?;
        }
        if !raster.pixel_uavs.is_empty() {
            raster.buffer_uav_data_mask |= vertex.buffer_uav_data_mask()
                | gs.map_or(0, dxbc::Shader::buffer_uav_data_mask)
                | ds.map_or(0, dxbc::Shader::buffer_uav_data_mask)
                | tessellation
                    .as_ref()
                    .map_or(0, |plan| plan.hull.buffer_uav_data_mask);
            let counters = [Some(vertex.as_ref()), pixel.map(Rc::as_ref), gs, ds]
                .into_iter()
                .flatten()
                .flat_map(dxbc::Shader::unordered_access_counters)
                .chain(
                    tessellation
                        .iter()
                        .flat_map(|plan| plan.hull.uav_counters()),
                )
                .copied();
            raster.graphics_counters = dxbc::merge_graphics_uav_counters(counters)?;
            raster.pixel_counter_mask = raster.graphics_counters.iter().fold(0, |mask, counter| {
                mask | (u64::from(counter.increment.is_some()) << counter.slot)
            });
        }
        #[cfg(target_arch = "wasm32")]
        let raster = {
            let captured = if let Some(plan) = &geometry_plan {
                if plan.raster_outputs().is_empty() && plan.stage.shader().is_none() {
                    let outputs = tessellation
                        .as_ref()
                        .map_or_else(|| vertex.outputs(), |plan| plan.domain.outputs());
                    Some((
                        outputs,
                        outputs
                            .iter()
                            .map(|output| output.location + 1)
                            .max()
                            .unwrap_or(0),
                    ))
                } else {
                    Some((plan.raster_outputs(), plan.output_register_count()))
                }
            } else {
                tessellation
                    .as_ref()
                    .map(|plan| (plan.domain.outputs(), plan.domain.output_register_count()))
            };
            let vertex = match captured {
                Some((outputs, registers)) => modern::SoftwareVertex::Captured {
                    outputs: Rc::from(outputs),
                    registers,
                },
                None => modern::SoftwareVertex::Guest(vertex.clone()),
            };
            modern::Pipeline {
                software: Some(modern::SoftwareStages::new(vertex, pixel.cloned())),
                ..raster
            }
        };
        let program = Program {
            raster: Rc::new(raster),
            geometry: geometry_plan,
            tessellation,
        };

        Ok(program)
    }
}
