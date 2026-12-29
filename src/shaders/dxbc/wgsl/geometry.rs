use super::{BITS, emit_constants, emit_indexed_input, emit_numeric_helpers, emit_program};
use crate::shaders::dxbc::{
    GEOMETRY_WORKGROUP_SIZE, Shader, Stage,
    geometry::{input_register_count, output_register_count},
};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn emit_geometry(shader: &Shader) -> String {
    let program = &shader.program;
    let vertices_in = program.geometry.input.unwrap().vertices();
    let vertices_out = program.geometry.max_vertices.unwrap();
    let instances = program.geometry.instances.unwrap_or(1);
    let inputs = input_register_count(program);
    let outputs = output_register_count(program);
    let (primitive_id, patch_lookup) = if program.geometry.read_ids[0] {
        (
            "\n    let geom_primitive = geom_id(geom_primitive_row + geom_parameters.first_primitive);",
            format!(
                "@group(0) @binding(19) var<storage, read> geom_patch_counts: array<{BITS}>;
fn geom_id(row: u32) -> u32 {{
    if geom_parameters.patch_count == 0u {{
        if (geom_parameters.draw_gate & 3u) == 3u {{ return row + geom_draw_arguments[3]; }}
        let instances = geom_parameters.dispatch.z;
        return select(row, row % max(instances, 1u), instances != 0u);
    }}
    var lo = 0u;
    var hi = geom_parameters.patch_count;
    let vertex = row * {vertices_in}u;
    while lo < hi {{
        let middle = lo + (hi - lo) / 2u;
        let patch_info = geom_patch_counts[middle];
        if patch_info.w + patch_info.y <= vertex {{ lo = middle + 1u; }}
        else {{ hi = middle; }}
    }}
    return geom_draw_arguments[4] + lo;
}}"
            ),
        )
    } else {
        ("", String::new())
    };
    let output_array = format!("array<{BITS}, {}>", outputs.max(1));
    let output_stride = 1 + outputs;

    let mut result = format!(
        "@group(0) @binding(0) var<storage, read> geom_input: array<{BITS}>;
@group(0) @binding(1) var<storage, read_write> geom_output: array<{BITS}>;
@group(0) @binding(2) var<storage, read_write> geom_counts: array<u32>;
struct GeometryParameters {{
    dispatch: {BITS},
    first_primitive: u32,
    draw_gate: u32,
    patch_count: u32,
    padding: u32,
}}
@group(0) @binding(3) var<uniform> geom_parameters: GeometryParameters;
@group(0) @binding(4) var<storage, read> geom_draw_arguments: array<u32>;
{patch_lookup}
const geom_input_registers = {inputs}u;
const geom_max_vertices = {vertices_out}u;
fn geom_finish(invocation: u32, count: u32) {{
    let measured = (geom_parameters.draw_gate & 4u) != 0u;
    geom_counts[invocation] = count | select(0u, 0x80000000u, measured);
}}
fn geom_emit(invocation: u32, count: u32, stream: u32, restart: bool, values: ptr<function, {output_array}>) -> u32 {{
    let first = (invocation * geom_max_vertices + count) * {output_stride}u;
    geom_output[first] = {BITS}(select(0u, 1u, restart), stream, 0u, 0u);
    for (var reg = 0u; reg < {outputs}u; reg++) {{
        geom_output[first + 1u + reg] = (*values)[reg];
    }}
    return count + 1u;
}}
"
    );
    emit_indexed_input(
        &mut result,
        Stage::Geometry,
        vertices_in,
        &program.indexed_input,
    );
    emit_constants(&mut result, shader);
    super::textures::emit(&mut result, &[shader], shader.uses_texture_load());
    let reads = program
        .storage
        .partition_point(|buffer| buffer.access == super::super::StorageAccess::ReadOnly);
    super::compute::emit_buffer_srvs(&mut result, shader.stage, &program.storage[..reads]);
    emit_numeric_helpers(&mut result, &[shader]);
    let (wave_inputs, wave_init) = super::pixel_wave::compute_inputs(&mut result, &[shader]);
    writeln!(
        result,
        "@compute @workgroup_size({GEOMETRY_WORKGROUP_SIZE})
fn geometry_main(@builtin(global_invocation_id) id: vec3<u32>{wave_inputs}) {{ {wave_init}
    let geom_config = geom_parameters.dispatch;
    if id.x >= geom_config.x {{ return; }}
    let geom_invocation = geom_config.y + id.x;
    let geom_primitive_row = geom_invocation / {instances}u;
    let beyond_draw = (geom_parameters.draw_gate & 1u) != 0u
        && geom_primitive_row + geom_parameters.first_primitive >= geom_draw_arguments[0] / {vertices_in}u;
    let rejected_draw = (geom_parameters.draw_gate & 3u) == 2u && geom_draw_arguments[0] == 0u;
    if beyond_draw || rejected_draw {{
        geom_counts[geom_invocation] = 0u;
        return;
    }}{primitive_id}
    let geom_instance = geom_invocation % {instances}u;
    let geom_input_stride = select(geom_input_registers, geom_config.w, geom_config.w != 0u);
    let geom_capture_row = geom_primitive_row + select(0u, geom_parameters.first_primitive, geom_parameters.patch_count != 0u);
    let geom_input_base = geom_capture_row * {vertices_in}u * geom_input_stride;
    var geom_registers: {output_array};
    var geom_restart = array<bool, 4>(true, true, true, true);
    var geom_count = 0u;"
    )
    .unwrap();
    emit_program(&mut result, shader);
    result.push_str("    geom_finish(geom_invocation, geom_count);\n}\n");
    result
}
