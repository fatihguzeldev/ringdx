use super::{
    demand_stage_is_resource_free, demand_vertex_has_only_ids, emit_constants,
    emit_demand_vertex_body, software_fragment, tessellation,
};
use crate::shaders::dxbc::{
    Input, PixelBufferArena, Shader, SystemValue, TessellationDomain, TessellationOutput,
    tessellation::{HullLayout, HullPhase},
    tokens::register_count,
};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn supports(
    layout: HullLayout,
    vertex: &Shader,
    domain: &Shader,
) -> bool {
    (1.0..=64.0).contains(&layout.maximum_tessellation_factor)
        && demand_vertex_has_only_ids(vertex)
        && demand_stage_is_resource_free(vertex)
        && demand_stage_is_resource_free(domain)
        && domain.output.iter().all(|output| {
            matches!(
                output.system_value,
                SystemValue::Arbitrary | SystemValue::Position
            )
        })
}

pub(in crate::shaders::dxbc) fn uses_pool(layout: HullLayout) -> bool {
    layout.maximum_tessellation_factor > 8.0
}

pub(in crate::shaders::dxbc) struct Patch<'a> {
    pub layout: HullLayout,
    pub sizes: [u32; 3],
    pub phases: &'a [HullPhase],
    pub passthrough: bool,
    pub factors: &'a [Input],
}

pub(in crate::shaders::dxbc) fn link(
    vertex: &Shader,
    domain: &Shader,
    pixel: &Shader,
    Patch {
        layout,
        sizes,
        phases,
        passthrough,
        factors,
    }: Patch<'_>,
    (buffer_arena, coalesced_constants): (PixelBufferArena, u32),
) -> (String, String) {
    let numeric: Vec<_> = [pixel, vertex, domain]
        .into_iter()
        .chain(phases.iter().map(|phase| &phase.shader))
        .collect();
    let fragment = software_fragment::emit_software_fragment_with_stages(
        pixel,
        buffer_arena,
        coalesced_constants,
        None,
        &numeric,
    );
    let mut source = String::new();
    let capture_stride = register_count(&vertex.program.declared_outputs);
    source.push_str(&tessellation::emit_hull_program(
        layout,
        phases,
        Vec::new(),
        &[],
        sizes,
        passthrough,
        Some(capture_stride),
    ));
    let [_, control_registers, patch_registers] = sizes;
    source.push_str(&tessellation::emit_domain_program(
        domain,
        Some([
            (control_registers * layout.output_control_points).max(1),
            patch_registers.max(1),
        ]),
    ));
    emit_constants(&mut source, vertex);
    source.push_str("fn dx_demand_vertex(vertex_id: u32, instance_id: u32, point: u32) {\n");
    emit_demand_vertex_body(&mut source, vertex);
    for (slot, mask) in vertex.program.declared_outputs.iter().enumerate() {
        if *mask != 0 {
            writeln!(
                source,
                "    hull_input[point * {capture_stride}u + {slot}u] = o{slot};"
            )
            .unwrap();
        }
    }
    source.push_str("}\n");
    source.push_str(include_str!("../../../webgpu/tessellation/mesh.wgsl"));
    source.push_str(include_str!(
        "../../../graphics/tessellation_unit_triangle.wgsl"
    ));
    source.push_str(include_str!("../../../webgpu/tessellation/surfaces.wgsl"));
    source.push_str(include_str!(
        "../../../webgpu/tessellation/mesh_resident.wgsl"
    ));
    if uses_pool(layout) {
        source.push_str(include_str!(
            "../../../webgpu/tessellation/mesh_resident_pool.wgsl"
        ));
    } else {
        source.push_str(include_str!(
            "../../../webgpu/tessellation/mesh_resident_local.wgsl"
        ));
    }

    let mut edges = [0; 4];
    let mut inside = [0; 2];
    for factor in factors {
        let word = factor.location * 4 + factor.mask.trailing_zeros();
        let index = factor.semantic_index as usize;
        match factor.system_value {
            SystemValue::TessFactor => edges[index] = word,
            SystemValue::InsideTessFactor => inside[index] = word,
            _ => (),
        }
    }
    let [a, b, c, d] = edges;
    let [e, f] = inside;
    let partitioning = layout.partitioning.shader_word();
    let output = layout.output.shader_word();
    let corners = layout.input_control_points;
    let registers = register_count(&domain.program.declared_outputs);
    let mesh = match layout.domain {
        TessellationDomain::Isoline => "mesh_isoline",
        TessellationDomain::Triangle => "mesh_triangle",
        TessellationDomain::Quad => "mesh_quad",
    };
    // Fractional parity rounding contributes at most one additional segment.
    // A quad grid bounds the ring meshes and isolines with these edge counts.
    let side = (layout.maximum_tessellation_factor.ceil() as u32 + 2).max(4);
    let point_capacity = side * side;
    // A triangulated disk has fewer than two triangles per generated point.
    let index_capacity = point_capacity
        * match layout.output {
            TessellationOutput::Points => 1,
            TessellationOutput::Lines => 2,
            TessellationOutput::TrianglesClockwise
            | TessellationOutput::TrianglesCounterClockwise => 6,
        };
    writeln!(source,
        "
const params = MeshParams(vec4u(0u), vec4u({a}u, {b}u, {c}u, {d}u), vec4u({e}u, {f}u, {partitioning}u, {output}u));
const PATCH_CORNERS = {corners}u;
const RESIDENT_DOMAIN_REGISTERS = {registers}u;
const RESIDENT_POINT_CAPACITY = {point_capacity};
const RESIDENT_INDEX_CAPACITY = {index_capacity};
fn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {mesh}(mesh, base); }}"
    ).unwrap();
    (fragment, source)
}
