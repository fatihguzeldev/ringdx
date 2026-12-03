use super::{
    demand_stage_is_resource_free, demand_vertex_has_only_ids, emit_constants,
    emit_demand_vertex_body, link_with_numeric_stages, tessellation,
};
use crate::shaders::dxbc::{
    Input, Shader, ShaderError, Stage, SystemValue, TessellationDomain, TessellationOutput,
    TessellationPartitioning,
    tessellation::{HullLayout, HullPhase, HullPhaseKind},
    tokens::{Modifier, Op, Register, Step, register_count},
};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn unit_triangle(
    layout: HullLayout,
    phases: &[HullPhase],
    patch: &[Input],
) -> bool {
    if layout.domain != TessellationDomain::Triangle
        || !matches!(
            layout.partitioning,
            TessellationPartitioning::Integer | TessellationPartitioning::Pow2
        )
        || !matches!(
            layout.output,
            TessellationOutput::TrianglesClockwise | TessellationOutput::TrianglesCounterClockwise
        )
        || phases
            .iter()
            .any(|phase| !demand_stage_is_resource_free(&phase.shader))
    {
        return false;
    }
    let mut required = [0u8; 32];
    for input in patch {
        if matches!(
            input.system_value,
            SystemValue::TessFactor | SystemValue::InsideTessFactor
        ) {
            required[input.location as usize] |= input.mask;
        }
    }
    let mut written = [0u8; 32];
    for phase in phases {
        if phase.shader.stage == Stage::Hull(HullPhaseKind::ControlPoint) {
            continue;
        }
        let instructions = &phase.shader.program.instructions;
        for (index, step) in instructions.iter().enumerate() {
            let write = match step {
                Step::Write(write) => write,
                Step::Return(None) if index + 1 == instructions.len() => continue,
                _ => return false,
            };
            let slot = match write.destination {
                Register::Output(slot) => slot as usize,
                Register::RelativeOutput(_) => return false,
                _ => continue,
            };
            let factors = required[slot] & write.mask;
            if factors == 0 {
                continue;
            }
            let direct = write.sources[0];
            let Register::Immediate(values) = direct.register else {
                return false;
            };
            if !matches!(write.operation, Op::Mov)
                || !matches!(direct.modifier, Modifier::Identity)
                || super::lanes(factors).any(|lane| {
                    values[direct.swizzle[usize::from(lane)] as usize] != 1.0f32.to_bits()
                })
            {
                return false;
            }
            written[slot] |= factors;
        }
    }
    written == required
}

pub(in crate::shaders::dxbc) fn link(
    vertex: &Shader,
    domain: &Shader,
    pixel: Option<&Shader>,
    layout: HullLayout,
    sizes: [u32; 3],
    phases: &[HullPhase],
    passthrough: bool,
) -> Result<Option<String>, ShaderError> {
    if !demand_vertex_has_only_ids(vertex)
        || !demand_stage_is_resource_free(vertex)
        || !demand_stage_is_resource_free(domain)
        || domain.output.iter().any(|output| {
            !matches!(
                output.system_value,
                SystemValue::Arbitrary | SystemValue::Position
            )
        })
    {
        return Ok(None);
    }
    let empty_pixel = Shader::empty_pixel();
    let pixel = pixel.unwrap_or(&empty_pixel);
    let captured = Shader::from_captured_outputs(&domain.output)?;
    let numeric: Vec<_> = [&captured, pixel, vertex, domain]
        .into_iter()
        .chain(phases.iter().map(|phase| &phase.shader))
        .collect();
    let (mut result, _) =
        link_with_numeric_stages(&captured, pixel, false, pixel.uses_texture_load(), &numeric)?;
    let capture_stride = register_count(&vertex.program.declared_outputs);
    result.push_str(&tessellation::emit_hull_program(
        layout,
        phases,
        Vec::new(),
        &[],
        sizes,
        passthrough,
        Some(capture_stride),
    ));
    let [_, control_registers, patch_registers] = sizes;
    result.push_str(&tessellation::emit_domain_program(
        domain,
        Some([
            (control_registers * layout.output_control_points).max(1),
            patch_registers.max(1),
        ]),
    ));
    emit_constants(&mut result, vertex);
    result.push_str(include_str!(
        "../../../graphics/tessellation_unit_triangle.wgsl"
    ));
    let corners = layout.input_control_points;
    let reverse = layout.output == TessellationOutput::TrianglesCounterClockwise;
    writeln!(
        result,
        "fn dx_demand_vertex(vertex_id: u32, instance_id: u32, point: u32) {{"
    )
    .unwrap();
    emit_demand_vertex_body(&mut result, vertex);
    for (slot, mask) in vertex.program.declared_outputs.iter().enumerate() {
        if *mask != 0 {
            writeln!(
                result,
                "hull_input[point * {capture_stride}u + {slot}u] = o{slot};"
            )
            .unwrap();
        }
    }
    writeln!(
        result,
        "}}
@group(1) @binding(0) var<uniform> dx_tess_params: vec4u;
@vertex fn vertex_demand(
    @builtin(vertex_index) candidate: u32, @builtin(instance_index) source: u32,
) -> LinkedVaryings {{
    let next_item = u32(candidate >= dx_tess_params.y);
    let linear = source * dx_tess_params.w + next_item;
    let patches = max(dx_tess_params.x / {corners}u, 1u);
    let patch_id = linear % patches;
    let instance_id = linear / patches;
    for (var point = 0u; point < {corners}u; point++) {{
        dx_demand_vertex(patch_id * {corners}u + point, instance_id, point);
    }}
    dx_demand_hull(patch_id);
    let local = candidate - next_item * dx_tess_params.y;
    let fixed = unit_triangle_point(unit_triangle_corner(local, {reverse}));
    let uv = vec2f(fixed) * (1.0 / 65536.0);
    dx_demand_domain(vec3f(uv, 1.0 - uv.x - uv.y), patch_id);
    return dx_run_vertex("
    )
    .unwrap();
    for input in &captured.input {
        write!(result, "domain_output[{}u],", input.location).unwrap();
    }
    result.push_str(");\n}\n");
    Ok(Some(result))
}
