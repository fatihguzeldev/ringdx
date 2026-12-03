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

pub(in crate::shaders::dxbc) fn resource_free_hull(phases: &[HullPhase]) -> bool {
    phases
        .iter()
        .all(|phase| demand_stage_is_resource_free(&phase.shader))
}

pub(in crate::shaders::dxbc) fn invariant_factors(
    phases: &[HullPhase],
    patch: &[Input],
) -> Option<[u32; 6]> {
    let mut required = [0u8; 32];
    for input in patch {
        if matches!(
            input.system_value,
            SystemValue::TessFactor | SystemValue::InsideTessFactor
        ) {
            required[input.location as usize] |= input.mask;
        }
    }
    let mut values = [[None; 4]; 32];
    for phase in phases {
        if phase.shader.stage == Stage::Hull(HullPhaseKind::ControlPoint) {
            continue;
        }
        let instructions = &phase.shader.program.instructions;
        for (index, step) in instructions.iter().enumerate() {
            let write = match step {
                Step::Write(write) => write,
                Step::Return(None) if index + 1 == instructions.len() => continue,
                _ => return None,
            };
            let slot = match write.destination {
                Register::Output(slot) => slot as usize,
                Register::RelativeOutput(_) => return None,
                _ => continue,
            };
            let factors = required[slot] & write.mask;
            if factors == 0 {
                continue;
            }
            let source = write.sources[0];
            for lane in super::lanes(factors).map(usize::from) {
                values[slot][lane] = match source.register {
                    Register::Immediate(literal)
                        if matches!(write.operation, Op::Mov)
                            && matches!(source.modifier, Modifier::Identity)
                            && !write.saturate =>
                    {
                        Some(literal[source.swizzle[lane] as usize])
                    }
                    _ => None,
                };
            }
        }
    }
    let mut factors = [0; 6];
    for input in patch {
        let first = match input.system_value {
            SystemValue::TessFactor => 0,
            SystemValue::InsideTessFactor => 4,
            _ => continue,
        };
        let lane = input.mask.trailing_zeros() as usize;
        factors[first + input.semantic_index as usize] = values[input.location as usize][lane]?;
    }
    Some(factors)
}

fn unit_triangle(layout: HullLayout, factors: [u32; 6]) -> bool {
    layout.domain == TessellationDomain::Triangle
        && matches!(
            layout.partitioning,
            TessellationPartitioning::Integer | TessellationPartitioning::Pow2
        )
        && matches!(
            layout.output,
            TessellationOutput::TrianglesClockwise | TessellationOutput::TrianglesCounterClockwise
        )
        && [factors[0], factors[1], factors[2], factors[4]] == [1.0f32.to_bits(); 4]
}

fn mesh_source(layout: HullLayout, [a, b, c, d, e, f]: [u32; 6]) -> String {
    let domain = match layout.domain {
        TessellationDomain::Isoline => "mesh_isoline",
        TessellationDomain::Triangle => "mesh_triangle",
        TessellationDomain::Quad => "mesh_quad",
    };
    let partitioning = layout.partitioning.shader_word();
    let output = layout.output.shader_word();
    format!(
        "{}\n{}\n{}\n{}\n
const patch_factors = array<u32, 6>(0x{a:08x}u, 0x{b:08x}u, 0x{c:08x}u, 0x{d:08x}u, 0x{e:08x}u, 0x{f:08x}u);
const params = MeshParams(vec4u(0u), vec4u(0u, 1u, 2u, 3u), vec4u(4u, 5u, {partitioning}u, {output}u));
fn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {domain}(mesh, base); }}\n",
        include_str!("../../../webgpu/tessellation/mesh.wgsl"),
        include_str!("../../../webgpu/tessellation/mesh_template.wgsl"),
        include_str!("../../../graphics/tessellation_unit_triangle.wgsl"),
        include_str!("../../../webgpu/tessellation/surfaces.wgsl"),
    )
}

pub(crate) struct DemandTessellation {
    pub(crate) vertex_source: String,
    pub(crate) mesh_source: Option<String>,
    pub(crate) vertices_per_patch: u32,
}

pub(in crate::shaders::dxbc) fn link(
    vertex: &Shader,
    domain: &Shader,
    pixel: Option<&Shader>,
    layout: HullLayout,
    sizes: [u32; 3],
    (phases, passthrough, factors): (&[HullPhase], bool, [u32; 6]),
) -> Result<Option<DemandTessellation>, ShaderError> {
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
    let unit = unit_triangle(layout, factors);
    if unit {
        result.push_str(include_str!(
            "../../../graphics/tessellation_unit_triangle.wgsl"
        ));
    } else {
        result.push_str("\n@group(1) @binding(1) var<storage, read> dx_tess_mesh: array<vec4u>;\n");
    }
    let corners = layout.input_control_points;
    let reverse = layout.output == TessellationOutput::TrianglesCounterClockwise;
    let coordinates = if unit {
        format!(
            "let fixed = unit_triangle_point(unit_triangle_corner(local, {reverse}));
    let uv = vec2f(fixed) * (1.0 / 65536.0);
    let coordinates = vec3f(uv, 1.0 - uv.x - uv.y);"
        )
    } else {
        "let coordinates = bitcast<vec3f>(dx_tess_mesh[1u + local].xyz);".into()
    };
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
    {coordinates}
    dx_demand_domain(coordinates, patch_id);
    return dx_run_vertex("
    )
    .unwrap();
    for input in &captured.input {
        write!(result, "domain_output[{}u],", input.location).unwrap();
    }
    result.push_str(");\n}\n");
    Ok(Some(DemandTessellation {
        vertex_source: result,
        mesh_source: (!unit).then(|| mesh_source(layout, factors)),
        vertices_per_patch: if unit { 3 } else { 0 },
    }))
}
