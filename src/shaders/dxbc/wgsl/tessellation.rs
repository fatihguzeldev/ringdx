use super::{
    BITS, emit_constants, emit_indexed_input, emit_indexed_ranges, emit_numeric_helpers,
    emit_program,
};
use crate::shaders::dxbc::{DOMAIN_WORKGROUP_SIZE, Shader, Stage, tokens::register_count};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn emit_domain(shader: &Shader) -> String {
    let program = &shader.program;
    let control_points = program.domain.control_points.unwrap();
    let control_registers = register_count(&program.input_masks);
    let patch_registers = register_count(&program.domain.patch_masks);
    let outputs = register_count(&program.declared_outputs);
    let mut result = format!(
        "@group(0) @binding(0) var<storage, read> domain_input: array<{BITS}>;
@group(0) @binding(1) var<storage, read> domain_patch: array<{BITS}>;
@group(0) @binding(2) var<storage, read> domain_work: array<{BITS}>;
@group(0) @binding(3) var<storage, read_write> domain_output: array<{BITS}>;
@group(0) @binding(4) var<uniform> domain_config: {BITS};\n"
    );
    emit_indexed_input(
        &mut result,
        Stage::Domain,
        control_points,
        &program.indexed_input,
    );
    if program.domain.relative_patch {
        emit_indexed_ranges(&mut result, "domain_patch", &program.domain.patch_ranges);
        writeln!(
            result,
            "fn domain_read_patch(base: u32, stride: u32, slot: u32, range: vec2<u32>) -> {BITS} {{
    if slot < range.x || slot >= range.y || slot >= stride {{ return {BITS}(0u); }}
    return domain_patch[base + slot];
}}"
        )
        .unwrap();
    }
    emit_constants(&mut result, shader);
    emit_numeric_helpers(&mut result, &[shader]);
    writeln!(
        result,
        "@compute @workgroup_size({DOMAIN_WORKGROUP_SIZE})
fn domain_main(@builtin(global_invocation_id) id: vec3<u32>) {{
    if id.x >= domain_config.x {{ return; }}
    let invocation = domain_config.y + id.x;
    let work = domain_work[invocation];
    let domain_position = {BITS}(work.xyz, 0u);
    let domain_input_stride = select({control_registers}u, domain_config.z, domain_config.z != 0u);
    let domain_patch_stride = select({patch_registers}u, domain_config.w, domain_config.w != 0u);
    let domain_input_base = work.w * {control_points}u * domain_input_stride;
    let domain_patch_base = work.w * domain_patch_stride;"
    )
    .unwrap();
    for (slot, mask) in program.declared_outputs.iter().enumerate() {
        if *mask != 0 {
            writeln!(result, "var o{slot}: {BITS};").unwrap();
        }
    }
    emit_program(&mut result, shader);
    for (slot, mask) in program.declared_outputs.iter().enumerate() {
        if *mask != 0 {
            writeln!(
                result,
                "domain_output[invocation * {outputs}u + {slot}u] = o{slot};"
            )
            .unwrap();
        }
    }
    result.push_str("}\n");
    result
}
