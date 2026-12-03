use super::{
    demand_stage_is_resource_free, demand_vertex_has_only_ids, emit_constants,
    emit_demand_vertex_body, emit_indexed_input, emit_program,
};
use crate::shaders::dxbc::{
    GeometryInput, GeometryOutput, Input, Shader, ShaderError, Stage, SystemValue, tokens::Step,
};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn link(
    vertex: &Shader,
    geometry: &Shader,
    outputs: &[Input],
    pixel: Option<&Shader>,
) -> Result<Option<(String, u32)>, ShaderError> {
    let gs = &geometry.program;
    let Some(topology) = gs.geometry.outputs[0] else {
        return Ok(None);
    };
    if gs.geometry.input != Some(GeometryInput::Point)
        || gs.geometry.outputs[1..].iter().any(Option::is_some)
        || outputs.iter().any(|output| {
            !matches!(
                output.system_value,
                SystemValue::Arbitrary | SystemValue::Position
            )
        })
        || !demand_vertex_has_only_ids(vertex)
        || !demand_stage_is_resource_free(vertex)
        || !demand_stage_is_resource_free(geometry)
    {
        return Ok(None);
    }
    let arity = match topology {
        GeometryOutput::PointList => 1,
        GeometryOutput::LineStrip => 2,
        GeometryOutput::TriangleStrip => 3,
    };
    let max_vertices = gs.geometry.max_vertices.unwrap();
    let per_invocation = emit_bound(gs, max_vertices).saturating_sub(arity - 1) * arity;
    if per_invocation == 0 {
        return Ok(None);
    }
    let vertices_per_point = per_invocation * gs.geometry.instances.unwrap_or(1);
    let captured = Shader::from_captured_outputs(outputs)?;
    let empty_pixel = Shader::empty_pixel();
    let pixel = pixel.unwrap_or(&empty_pixel);
    let (mut result, _) = super::link_with_numeric_stages(
        &captured,
        pixel,
        false,
        pixel.uses_texture_load(),
        &[&captured, pixel, vertex, geometry],
    )?;
    emit_constants(&mut result, vertex);
    emit_constants(&mut result, geometry);
    let input_stride = crate::shaders::dxbc::geometry::input_register_count(gs);
    let input_array = input_stride.max(1);
    let output_registers = crate::shaders::dxbc::geometry::output_register_count(gs).max(1);
    writeln!(
        result,
        "const geom_max_vertices = {max_vertices}u;
const dx_geom_arity = {arity}u;
const dx_geom_candidates = {per_invocation}u;
alias DemandOutputs = array<vec4u, {output_registers}>;
var<private> geom_input: array<vec4u, {input_array}>;"
    )
    .unwrap();
    result.push_str(include_str!("geometry_demand.wgsl"));
    emit_indexed_input(&mut result, Stage::Geometry, 1, &gs.indexed_input);
    emit_vertex(&mut result, vertex, input_stride);
    writeln!(
        result,
        "fn dx_demand_geometry(geom_primitive: u32, geom_instance: u32) {{
    let geom_invocation = 0u;
    let geom_input_base = 0u;
    let geom_input_stride = {input_stride}u;
    var geom_registers: DemandOutputs;
    var geom_restart = array<bool, 4>(true, true, true, true);
    var geom_count = 0u;"
    )
    .unwrap();
    emit_program(&mut result, geometry);
    result.push_str(
        "}
@vertex fn vertex_demand(
    @builtin(vertex_index) candidate: u32, @builtin(instance_index) source: u32,
) -> LinkedVaryings {
    let next_item = u32(candidate >= dx_geom_params.y);
    let linear = source * dx_geom_params.w + next_item;
    let local = candidate - next_item * dx_geom_params.y;
    let vertex_count = max(dx_geom_params.x, 1u);
    let vertex = linear % vertex_count;
    dx_demand_vertex(vertex, linear / vertex_count);
    dx_geom_target = local % dx_geom_candidates;
    dx_demand_geometry(vertex, local / dx_geom_candidates);
    if !dx_geom_valid {
        var inactive: LinkedVaryings;
        inactive.position = vec4f(2.0, 2.0, 0.0, 1.0);
        return inactive;
    }
    return dx_run_vertex(",
    );
    for input in &captured.input {
        write!(result, "dx_geom_selected[{}u],", input.location).unwrap();
    }
    result.push_str(");\n}\n");
    Ok(Some((result, vertices_per_point)))
}

fn emit_bound(program: &crate::shaders::dxbc::tokens::Program, declared: u32) -> u32 {
    if program
        .instructions
        .iter()
        .any(|step| matches!(step, Step::Loop | Step::Call { .. }))
    {
        return declared;
    }
    declared.min(
        program
            .instructions
            .iter()
            .filter(|step| matches!(step, Step::GeometryOutput { emit: true, .. }))
            .count() as u32,
    )
}

fn emit_vertex(result: &mut String, vertex: &Shader, input_stride: u32) {
    result.push_str("fn dx_demand_vertex(vertex_id: u32, instance_id: u32) {\n");
    emit_demand_vertex_body(result, vertex);
    for (register, mask) in vertex
        .program
        .declared_outputs
        .iter()
        .enumerate()
        .take(input_stride as usize)
    {
        if *mask != 0 {
            writeln!(result, "geom_input[{register}u] = o{register};").unwrap();
        }
    }
    result.push_str("}\n");
}
