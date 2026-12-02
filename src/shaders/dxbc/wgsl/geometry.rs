use super::{BITS, emit_constants, emit_numeric_helpers, emit_program};
use crate::shaders::dxbc::{
    GEOMETRY_WORKGROUP_SIZE, Shader,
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
    let primitive_id = if program.geometry.read_ids[0] {
        "\n    let geom_row = geom_primitive_row + geom_parameters.first_primitive;\n    let geom_primitive = select(geom_row, geom_row % max(geom_config.z, 1u), geom_config.z != 0u);"
    } else {
        ""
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
}}
@group(0) @binding(3) var<uniform> geom_parameters: GeometryParameters;
const geom_input_registers = {inputs}u;
const geom_max_vertices = {vertices_out}u;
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
    if program.geometry.relative_attribute {
        for (slot, range) in program.geometry.attribute_ranges.iter().enumerate() {
            if let Some(range) = range {
                writeln!(
                    result,
                    "const geom_range_{slot} = vec2<u32>({}u, {}u);",
                    range.start, range.end
                )
                .unwrap();
            }
        }
    }
    if program.geometry.relative_input {
        writeln!(
            result,
            "fn geom_read(base: u32, stride: u32, vertex: u32, slot: u32, range: vec2<u32>) -> {BITS} {{
    if vertex >= {vertices_in}u {{ return {BITS}(0u); }}
    if slot < range.x || slot >= range.y || slot >= stride {{ return {BITS}(0u); }}
    return geom_input[base + vertex * stride + slot];
}}"
        )
        .unwrap();
    }
    emit_constants(&mut result, shader);
    emit_numeric_helpers(&mut result, &[shader]);
    writeln!(
        result,
        "@compute @workgroup_size({GEOMETRY_WORKGROUP_SIZE})
fn geometry_main(@builtin(global_invocation_id) id: vec3<u32>) {{
    let geom_config = geom_parameters.dispatch;
    if id.x >= geom_config.x {{ return; }}
    let geom_invocation = geom_config.y + id.x;
    let geom_primitive_row = geom_invocation / {instances}u;{primitive_id}
    let geom_instance = geom_invocation % {instances}u;
    let geom_input_stride = select(geom_input_registers, geom_config.w, geom_config.w != 0u);
    let geom_input_base = geom_primitive_row * {vertices_in}u * geom_input_stride;
    var geom_registers: {output_array};
    var geom_restart = array<bool, 4>(true, true, true, true);
    var geom_count = 0u;"
    )
    .unwrap();
    emit_program(&mut result, shader);
    result.push_str("    geom_counts[geom_invocation] = geom_count;\n}\n");
    result
}
