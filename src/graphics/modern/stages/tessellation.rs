use super::{InputTopology, LinkError, Result, dxbc};
use std::rc::Rc;
pub(super) fn link(
    vertex: &Rc<dxbc::Shader>,
    hull: &Rc<dxbc::HullShader>,
    domain: &Rc<dxbc::DomainShader>,
    geometry: Option<&Rc<super::GeometryProgram>>,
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
        return Err(LinkError::Topology);
    }
    hull.link_vertex(vertex)?;
    hull.link_domain(domain)?;
    let capture = vertex.vertex_capture()?;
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

    let linked = dxbc::Pipeline::link_captured_outputs(domain.outputs(), pixel)?;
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
        && let Some(demand) = hull.link_demand(vertex, domain, pixel)?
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
