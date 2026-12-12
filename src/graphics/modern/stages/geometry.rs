use super::{GeometryProgram as Program, InputTopology, LinkError, Result, dxbc, modern};
use crate::graphics::{modern::GeometryStage, programmable::Assembly};
use dxbc::{GeometryInput, GeometryOutput, SystemValue};
use std::rc::Rc;
pub(super) fn link(
    vertex: &Rc<dxbc::Shader>,
    program: &Program,
    pixel: Option<&dxbc::Shader>,
    inputs: Vec<modern::VertexInput>,
    topology: InputTopology,
    _instance_steps: [u32; 32],
    _index_cut: bool,
) -> Result<(modern::Pipeline, modern::GeometryPipeline)> {
    let capture = vertex.vertex_capture()?;
    let (raster, stage) = link_raster(vertex.outputs(), program, pixel, topology)?;
    #[cfg(target_arch = "wasm32")]
    let demand = if inputs.is_empty()
        && program.stream_output.is_none()
        && let Some(shader) = stage.shader()
        && let Some((source, vertices_per_primitive, input_overlap)) =
            shader.link_demand(vertex, pixel, topology)?
    {
        Some(
            modern::DemandExpansion::new(
                &raster,
                source,
                vertices_per_primitive,
                topology.input_corners(),
            )
            .with_input_overlap(input_overlap),
        )
    } else {
        None
    };
    #[cfg(target_arch = "wasm32")]
    let capture_demand = if program.stream_output.is_some() {
        let fetch = !inputs.is_empty();
        match &stage {
            GeometryStage::Shader(shader) => shader.capture_demand(vertex, topology, fetch),
            GeometryStage::Passthrough(_) => {
                dxbc::GeometryShader::passthrough_capture_demand(vertex, topology, fetch)
            }
        }
        .map(Rc::from)
    } else {
        None
    };
    #[cfg(target_arch = "wasm32")]
    let capture_samples =
        capture_demand
            .as_ref()
            .map_or_else(modern::RasterSampledResources::default, |_| {
                std::iter::once(vertex.sampled_resources())
                    .chain(stage.shader().map(|shader| shader.sampled_resources()))
                    .collect()
            });
    #[cfg(target_arch = "wasm32")]
    let capture_vertex_buffers = capture_demand
        .as_ref()
        .map_or_else(Vec::new, |_| vertex.resident_buffer_srvs().to_vec());
    #[cfg(target_arch = "wasm32")]
    let capture_vertex = (capture_demand.is_some() && !inputs.is_empty()).then(|| vertex.clone());
    #[cfg(target_arch = "wasm32")]
    let passthrough_raster = if let InputTopology::Regular(topology) = topology
        && matches!(&stage, GeometryStage::Passthrough(_))
        && capture_demand.is_some()
        && program
            .stream_output
            .as_ref()
            .and_then(|layout| layout.rasterized_stream)
            == Some(0)
    {
        let linked = match pixel {
            Some(pixel) => dxbc::Pipeline::link(vertex, pixel),
            None => dxbc::Pipeline::link_without_pixel(vertex),
        };
        linked.ok().map(|linked| {
            let raster = modern::Pipeline::from_dxbc(&linked, inputs.clone(), topology);
            Rc::new(modern::Pipeline {
                instance_steps: _instance_steps,
                index_cut: _index_cut,
                software: Some(modern::SoftwareStages::new(
                    modern::SoftwareVertex::Guest(vertex.clone()),
                    pixel.cloned().map(Rc::new),
                )),
                ..raster
            })
        })
    } else {
        None
    };
    #[cfg(target_arch = "wasm32")]
    let stream = program
        .stream_output
        .as_ref()
        .map_or(Some(0), |layout| layout.rasterized_stream);
    #[cfg(target_arch = "wasm32")]
    let stream = stream.or_else(|| match stage.shader() {
        Some(shader) if shader.uav_shader().is_some() || vertex.has_unordered_access() => {
            (0..4).find(|&stream| shader.stream_topology(stream).is_some())
        }
        None if vertex.has_unordered_access() => Some(0),
        _ => None,
    });
    #[cfg(target_arch = "wasm32")]
    let resident = stream.and_then(|stream| match stage.shader() {
        Some(shader) if shader.supports_resident_raster(vertex, topology, stream) => Some(
            modern::ResidentRasterStages::new(vertex, [shader.sampled_resources()], pixel),
        ),
        None if (matches!(topology, InputTopology::Adjacency(_))
            || vertex.has_unordered_access())
            && vertex.supports_software_inline_vertex() =>
        {
            Some(modern::ResidentRasterStages::new(vertex, [], pixel))
        }
        _ => None,
    });
    Ok((
        raster,
        modern::GeometryPipeline {
            stage,
            capture: Rc::new(capture.program),
            input_registers: capture.input_registers,
            capture_registers: capture.output_registers,
            inputs,
            topology,
            stream_output: program.stream_output.clone(),
            #[cfg(target_arch = "wasm32")]
            demand,
            #[cfg(target_arch = "wasm32")]
            capture_demand,
            #[cfg(target_arch = "wasm32")]
            capture_samples,
            #[cfg(target_arch = "wasm32")]
            capture_vertex_buffers,
            #[cfg(target_arch = "wasm32")]
            capture_vertex,
            #[cfg(target_arch = "wasm32")]
            passthrough_raster,
            #[cfg(target_arch = "wasm32")]
            resident,
        },
    ))
}

pub(super) fn link_raster(
    producer: &[dxbc::Input],
    program: &Program,
    pixel: Option<&dxbc::Shader>,
    topology: InputTopology,
) -> Result<(modern::Pipeline, GeometryStage)> {
    let output = program.stream_output.as_deref();
    let raster_stream = output.map_or(Some(0), |stream| stream.rasterized_stream);
    let (stage, raster_topology) = match &program.stage {
        GeometryStage::Shader(geometry) => {
            let compatible = match (topology, geometry.input_primitive()) {
                (InputTopology::Regular(Assembly::Points), GeometryInput::Point)
                | (
                    InputTopology::Regular(Assembly::Lines | Assembly::LineStrip),
                    GeometryInput::Line,
                )
                | (
                    InputTopology::Regular(Assembly::Triangles | Assembly::TriangleStrip),
                    GeometryInput::Triangle,
                ) => true,
                (InputTopology::Adjacency(adjacency), GeometryInput::LineAdjacency) => {
                    adjacency.raster() == Assembly::Lines
                }
                (InputTopology::Adjacency(adjacency), GeometryInput::TriangleAdjacency) => {
                    adjacency.raster() == Assembly::Triangles
                }
                (InputTopology::Patch(expected), GeometryInput::Patch(declared)) => {
                    expected == declared
                }
                _ => false,
            };
            if !compatible {
                return Err(LinkError::Unsupported);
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
                if used != 0 && !compatible_output(producer, input, used) {
                    return Err(LinkError::Signature);
                }
            }
            let topology = match raster_stream
                .and_then(|stream| geometry.stream_topology(stream))
                .unwrap_or_else(|| geometry.output_topology())
            {
                GeometryOutput::PointList => Assembly::Points,
                GeometryOutput::LineStrip => Assembly::Lines,
                GeometryOutput::TriangleStrip => Assembly::Triangles,
            };
            (program.stage.clone(), topology)
        }
        GeometryStage::Passthrough(signature) => {
            for slot in output
                .into_iter()
                .flat_map(|output| output.slots.iter().flatten())
            {
                for &[source, _] in &slot.components {
                    let register = source / 4;
                    let mask = 1 << (source % 4);
                    let input = signature
                        .iter()
                        .find(|input| input.location == register && input.mask & mask != 0)
                        .unwrap();
                    if !compatible_output(producer, input, mask) {
                        return Err(LinkError::Signature);
                    }
                }
            }
            let topology = match topology {
                InputTopology::Regular(
                    topology @ (Assembly::Points | Assembly::Lines | Assembly::Triangles),
                ) => topology,
                InputTopology::Regular(Assembly::LineStrip) => Assembly::Lines,
                InputTopology::Regular(Assembly::TriangleStrip) => Assembly::Triangles,
                InputTopology::Adjacency(adjacency) => adjacency.raster(),
                InputTopology::Patch(_) if raster_stream.is_none() => Assembly::Points,
                _ => return Err(LinkError::Unsupported),
            };
            (GeometryStage::Passthrough(Rc::from(producer)), topology)
        }
    };
    let Some(raster_stream) = raster_stream else {
        return Ok((modern::Pipeline::stream_output_only(), stage));
    };
    let raster_outputs = stage
        .stream_outputs(raster_stream)
        .ok_or(LinkError::Signature)?;
    let linked = dxbc::Pipeline::link_captured_outputs(raster_outputs, pixel)?;
    let mut registers = 0u32;
    for output in raster_outputs {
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
    let pipeline = modern::Pipeline::from_dxbc(
        &linked,
        vec![modern::VertexInput {
            slot: 0,
            attributes,
            per_instance: false,
        }],
        raster_topology,
    );
    Ok((pipeline, stage))
}

fn compatible_output(producer: &[dxbc::Input], input: &dxbc::Input, needed: u8) -> bool {
    producer.iter().any(|output| {
        output.semantic.eq_ignore_ascii_case(&input.semantic)
            && output.semantic_index == input.semantic_index
            && output.component_type == input.component_type
            && output.system_value == input.system_value
            && output.location == input.location
            && needed & !output.mask == 0
    })
}
