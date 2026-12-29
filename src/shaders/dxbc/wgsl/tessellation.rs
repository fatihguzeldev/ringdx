use super::{
    BITS, emit_constants, emit_indexed_input, emit_indexed_ranges, emit_numeric_helpers,
    emit_program,
};
use crate::shaders::dxbc::{DOMAIN_WORKGROUP_SIZE, Shader, Stage, tokens::register_count};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn emit_domain(shader: &Shader) -> String {
    emit_domain_program(shader, None)
}

pub(super) fn emit_domain_program(shader: &Shader, demand: Option<[u32; 2]>) -> String {
    let program = &shader.program;
    let control_points = program.domain.control_points.unwrap();
    let control_registers = register_count(&program.input_masks);
    let patch_registers = register_count(&program.domain.patch_masks);
    let outputs = register_count(&program.declared_outputs);
    let has_primitive = program.geometry.read_ids[0];
    let config_decl = if has_primitive {
        "struct DomainParameters { strides: vec4<u32>, ids: vec4<u32> }\n@group(0) @binding(4) var<uniform> domain_parameters: DomainParameters;"
    } else {
        "@group(0) @binding(4) var<uniform> domain_parameters: vec4<u32>;"
    };
    let strides = if has_primitive {
        "domain_parameters.strides"
    } else {
        "domain_parameters"
    };
    let primitive = if has_primitive {
        "\n    let domain_primitive = domain_parameters.ids.x + work.w;"
    } else {
        ""
    };
    let mut result = if let Some([control_words, patch_words]) = demand {
        let outputs = outputs.max(1);
        format!(
            "var<private> domain_input: array<{BITS}, {control_words}>;
var<private> domain_patch: array<{BITS}, {patch_words}>;
var<private> domain_output: array<{BITS}, {outputs}>;\n"
        )
    } else {
        format!(
            "@group(0) @binding(0) var<storage, read> domain_input: array<{BITS}>;
@group(0) @binding(1) var<storage, read> domain_patch: array<{BITS}>;
@group(0) @binding(2) var<storage, read> domain_work: array<{BITS}>;
@group(0) @binding(3) var<storage, read_write> domain_output: array<{BITS}>;
{config_decl}\n"
        )
    };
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
    if let Some([control_words, patch_words]) = demand {
        let control_stride = control_words.checked_div(control_points).unwrap_or(0);
        writeln!(
            result,
            "fn dx_demand_domain(coordinate: vec3f, domain_primitive: u32) {{
    domain_input = hull_cp_input;
    domain_patch = hull_patch;
    let invocation = 0u;
    let domain_position = {BITS}(bitcast<vec3u>(coordinate), 0u);
    let domain_input_stride = {control_stride}u;
    let domain_patch_stride = {patch_words}u;
    let domain_input_base = 0u;
    let domain_patch_base = 0u;"
        )
        .unwrap();
    } else {
        super::textures::emit(&mut result, &[shader], shader.uses_texture_load());
        let end = program
            .storage
            .partition_point(|buffer| buffer.access == super::super::StorageAccess::ReadOnly);
        super::compute::emit_buffer_srvs(&mut result, shader.stage, &program.storage[..end]);
        emit_numeric_helpers(&mut result, &[shader]);
        let (wave_inputs, wave_init) = super::pixel_wave::compute_inputs(&mut result, &[shader]);
        writeln!(
            result,
            "@compute @workgroup_size({DOMAIN_WORKGROUP_SIZE})
fn domain_main(@builtin(global_invocation_id) id: vec3<u32>{wave_inputs}) {{ {wave_init}
    let domain_config = {strides};
    if id.x >= domain_config.x {{ return; }}
    let invocation = domain_config.y + id.x;
    let work = domain_work[invocation];{primitive}
    let domain_position = {BITS}(work.xyz, 0u);
    let domain_input_stride = select({control_registers}u, domain_config.z, domain_config.z != 0u);
    let domain_patch_stride = select({patch_registers}u, domain_config.w, domain_config.w != 0u);
    let domain_input_base = work.w * {control_points}u * domain_input_stride;
    let domain_patch_base = work.w * domain_patch_stride;"
        )
        .unwrap();
    }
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

pub(in crate::shaders::dxbc) fn emit_hull(
    layout: crate::shaders::dxbc::tessellation::HullLayout,
    phases: &[crate::shaders::dxbc::tessellation::HullPhase],
    constants: Vec<crate::shaders::dxbc::ComputeConstantBuffer>,
    storage: &[crate::shaders::dxbc::StorageUse],
    [inputs, outputs, patch_registers]: [u32; 3],
    passthrough: bool,
) -> String {
    emit_hull_program(
        layout,
        phases,
        constants,
        storage,
        [inputs, outputs, patch_registers],
        passthrough,
        None,
    )
}

pub(super) fn emit_hull_program(
    layout: crate::shaders::dxbc::tessellation::HullLayout,
    phases: &[crate::shaders::dxbc::tessellation::HullPhase],
    constants: Vec<crate::shaders::dxbc::ComputeConstantBuffer>,
    storage: &[crate::shaders::dxbc::StorageUse],
    [inputs, outputs, patch_registers]: [u32; 3],
    passthrough: bool,
    demand_input_stride: Option<u32>,
) -> String {
    use super::emit_indexed_read;
    use crate::shaders::dxbc::{
        tessellation::{HULL_WORKGROUP_SIZE, HullPhaseKind},
        tokens::Program,
    };

    let inputs_per_patch = layout.input_control_points;
    let output_points = layout.output_control_points;
    let output_words = output_points * outputs;
    let mut result = if let Some(stride) = demand_input_stride {
        let input_words = (inputs_per_patch * stride).max(1);
        let output_words = output_words.max(1);
        let patch_words = patch_registers.max(1);
        format!(
            "var<private> hull_input: array<{BITS}, {input_words}>;
var<private> hull_cp_input: array<{BITS}, {output_words}>;
var<private> hull_patch: array<{BITS}, {patch_words}>;\n"
        )
    } else {
        format!(
            "@group(0) @binding(0) var<storage, read> hull_input: array<{BITS}>;
@group(0) @binding(1) var<storage, read_write> hull_cp_input: array<{BITS}>;
@group(0) @binding(2) var<storage, read_write> hull_patch: array<{BITS}>;
@group(0) @binding(3) var<uniform> hull_config: {BITS};\n"
        )
    };
    let refs: Vec<_> = phases.iter().map(|phase| &phase.shader).collect();
    let scope = Shader {
        stage: Stage::Hull(HullPhaseKind::ControlPoint),
        downlevel: None,
        program: Program {
            constants,
            literal_buffers: std::array::from_fn(|index| {
                refs.iter()
                    .map(|phase| &phase.program.literal_buffers[index])
                    .find(|table| !table.is_empty())
                    .cloned()
                    .unwrap_or_default()
            }),
            uniform_constant_slots: refs
                .iter()
                .any(|phase| phase.program.uniform_constant_slots),
            dynamic_constants: std::array::from_fn(|slot| {
                refs.iter()
                    .any(|phase| phase.program.dynamic_constants[slot])
            }),
            ..Default::default()
        },
        input: Vec::new(),
        output: Vec::new(),
    };
    emit_constants(&mut result, &scope);
    if demand_input_stride.is_none() {
        super::textures::emit(
            &mut result,
            &refs,
            refs.iter().any(|phase| phase.uses_texture_load()),
        );
        super::compute::emit_buffer_srvs(&mut result, scope.stage, storage);
        emit_numeric_helpers(&mut result, &refs);
    }
    if refs
        .iter()
        .any(|phase| phase.program.indexed_input.relative_input)
    {
        emit_indexed_read(&mut result, "hull", inputs_per_patch, true);
    }
    if refs
        .iter()
        .any(|phase| phase.program.control_output.relative_input)
    {
        emit_indexed_read(&mut result, "hull_cp", output_points, true);
    }
    if refs.iter().any(|phase| phase.program.domain.relative_patch) {
        writeln!(
            result,
            "fn hull_read_patch(base: u32, stride: u32, slot: u32, range: vec2<u32>) -> {BITS} {{
    if slot < range.x || slot >= range.y || slot >= stride {{ return {BITS}(0u); }}
    return hull_patch[base + slot];
}}"
        )
        .unwrap();
    }
    let (wave_inputs, wave_init) = super::pixel_wave::compute_inputs(&mut result, &refs);
    for (index, shader) in refs.into_iter().enumerate() {
        let program = &shader.program;
        writeln!(result, "fn hull_phase_{index}(record: u32, hull_primitive: u32, hull_input_stride: u32, hull_phase_instance: u32) {{
    let hull_input_base = record * {inputs_per_patch}u * hull_input_stride;
    let hull_cp_input_base = record * {output_words}u;
    let hull_cp_input_stride = {outputs}u;
    let hull_patch_stride = {patch_registers}u;
    let hull_patch_base = record * hull_patch_stride;").unwrap();
        for (prefix, indexed) in [
            ("hull", &program.indexed_input),
            ("hull_cp", &program.control_output),
        ] {
            if indexed.relative_input {
                let rows = indexed
                    .rows
                    .iter()
                    .map(|rows| format!("{rows}u"))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    result,
                    "const {prefix}_phase_rows = array<u32, 32>({rows});"
                )
                .unwrap();
            }
        }
        if program.indexed_input.relative_attribute {
            emit_indexed_ranges(&mut result, "hull", &program.indexed_input.attribute_ranges);
        }
        if program.control_output.relative_attribute {
            emit_indexed_ranges(
                &mut result,
                "hull_cp",
                &program.control_output.attribute_ranges,
            );
        }
        if program.domain.relative_patch {
            emit_indexed_ranges(&mut result, "hull_patch", &program.domain.patch_ranges);
        }
        if program.hull.relative_output {
            emit_indexed_ranges(&mut result, "hull_out", &program.hull.output_ranges);
        }
        if shader.stage == Stage::Hull(HullPhaseKind::ControlPoint) {
            for (slot, mask) in program.declared_outputs.iter().enumerate() {
                if *mask != 0 {
                    writeln!(result, "var o{slot}: {BITS};").unwrap();
                }
            }
        }
        emit_program(&mut result, shader);
        if shader.stage == Stage::Hull(HullPhaseKind::ControlPoint) {
            for (slot, mask) in program.declared_outputs.iter().enumerate() {
                if *mask != 0 {
                    writeln!(result, "hull_cp_input[hull_cp_input_base + hull_phase_instance * {outputs}u + {slot}u] = o{slot};").unwrap();
                }
            }
        }
        result.push_str("}\n");
    }
    if let Some(stride) = demand_input_stride {
        writeln!(
            result,
            "fn dx_demand_hull(primitive: u32) {{
    let record = 0u;
    let input_stride = {stride}u;"
        )
        .unwrap();
    } else {
        writeln!(
            result,
            "@compute @workgroup_size({HULL_WORKGROUP_SIZE})
fn hull_main(@builtin(global_invocation_id) id: vec3<u32>{wave_inputs}) {{ {wave_init}
    if id.x >= hull_config.x {{ return; }}
    let record = hull_config.y + id.x;
    let primitive = hull_config.w + id.x;
    let input_stride = select({inputs}u, hull_config.z, hull_config.z != 0u);"
        )
        .unwrap();
    }
    writeln!(
        result,
        "    for (var slot = 0u; slot < {patch_registers}u; slot++) {{
        hull_patch[record * {patch_registers}u + slot] = {BITS}(0u);
    }}"
    )
    .unwrap();
    if passthrough {
        writeln!(
            result,
            "    for (var point = 0u; point < {output_points}u; point++) {{
        for (var slot = 0u; slot < {outputs}u; slot++) {{
            hull_cp_input[(record * {output_points}u + point) * {outputs}u + slot] =
                hull_input[(record * {inputs_per_patch}u + point) * input_stride + slot];
        }}
    }}"
        )
        .unwrap();
    }
    for (index, phase) in phases.iter().enumerate() {
        let instances = phase.instances;
        if instances == 1 {
            writeln!(
                result,
                "    hull_phase_{index}(record, primitive, input_stride, 0u);"
            )
            .unwrap();
        } else {
            writeln!(
                result,
                "    for (var item = 0u; item < {instances}u; item++) {{
        hull_phase_{index}(record, primitive, input_stride, item);
    }}"
            )
            .unwrap();
        }
    }
    result.push_str("}\n");
    result
}
