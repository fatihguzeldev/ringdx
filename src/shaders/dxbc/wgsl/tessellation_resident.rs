use super::{
    BITS, constant_binding_base, demand_stage_uses_read_only_resources, demand_vertex_has_only_ids,
    emit_demand_vertex_body, emit_numeric_helpers, scoped_constant, software_fragment,
    tessellation,
};
use crate::graphics::modern::InputTopology;
use crate::shaders::dxbc::{
    ComputeConstantBuffer, Input, PixelBufferArena, RESIDENT_TESSELLATION_CONSTANTS_BINDING,
    Shader, Stage, StorageAccess, StorageUse, SystemValue, TessellationDomain, TessellationOutput,
    tessellation::{HullLayout, HullPhase, HullPhaseKind},
    tokens::register_count,
};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn supports(
    layout: HullLayout,
    vertex: &Shader,
    domain: &Shader,
) -> bool {
    (1.0..=64.0).contains(&layout.maximum_tessellation_factor)
        && supports_read_only_stage(vertex)
        && domain.program.storage_textures.is_empty()
        && domain.output.iter().all(|output| {
            matches!(
                output.system_value,
                SystemValue::Arbitrary
                    | SystemValue::Position
                    | SystemValue::ClipDistance
                    | SystemValue::CullDistance
            )
        })
}

fn supports_read_only_stage(shader: &Shader) -> bool {
    shader.program.storage_textures.is_empty()
        && shader
            .program
            .storage
            .iter()
            .all(|buffer| buffer.access == StorageAccess::ReadOnly)
}

pub(in crate::shaders::dxbc) fn supports_hull(phases: &[HullPhase]) -> bool {
    phases
        .iter()
        .all(|phase| phase.shader.program.storage_textures.is_empty())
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
    pub constants: &'a [ComputeConstantBuffer],
    pub buffers: &'a [StorageUse],
}

pub(in crate::shaders::dxbc) enum Execution {
    Raster,
    StreamOutput { fetch_vertex: bool },
}

pub(in crate::shaders::dxbc) fn link(
    vertex: &Shader,
    domain: &Shader,
    pixel: Option<&Shader>,
    Patch {
        layout,
        sizes,
        phases,
        passthrough,
        factors,
        constants,
        buffers,
    }: Patch<'_>,
    (buffer_arena, stage_buffers, coalesced_constants): (
        PixelBufferArena,
        [PixelBufferArena; 3],
        u32,
    ),
    geometry: Option<(&Shader, InputTopology, u8, PixelBufferArena)>,
    execution: Execution,
) -> (String, String) {
    let capture = matches!(execution, Execution::StreamOutput { .. });
    let retain_domain = domain.has_unordered_access();
    let fetch_vertex = !matches!(
        execution,
        Execution::StreamOutput {
            fetch_vertex: false
        }
    );
    let empty = Shader::empty_pixel();
    let pixel = pixel.unwrap_or(&empty);
    let numeric: Vec<_> = [pixel, vertex, domain]
        .into_iter()
        .chain(phases.iter().map(|phase| &phase.shader))
        .chain(geometry.map(|(shader, _, _, _)| shader))
        .collect();
    let mut source = String::new();
    let fragment = if capture {
        emit_numeric_helpers(&mut source, &numeric);
        super::textures::emit_group(
            &mut source,
            &numeric,
            numeric.iter().any(|shader| shader.uses_texture_load()),
            1,
        );
        if fetch_vertex {
            software_fragment::emit_vertex_function(&mut source, vertex);
        }
        String::new()
    } else {
        software_fragment::emit_software_fragment_with_stages(
            pixel,
            buffer_arena,
            coalesced_constants,
            Some((vertex, stage_buffers[0])),
            &numeric,
        )
    };
    let capture_stride = register_count(&vertex.program.declared_outputs);
    source.push_str(&tessellation::emit_hull_program(
        layout,
        phases,
        constants.to_vec(),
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
    if !capture {
        source = pack_stage_constants(
            source,
            &[
                (Stage::Hull(HullPhaseKind::ControlPoint), constants),
                (Stage::Domain, &domain.program.constants),
            ],
            RESIDENT_TESSELLATION_CONSTANTS_BINDING,
        );
    }
    if !capture {
        for ((stage, buffers), (base, mode)) in [
            (Stage::Hull(HullPhaseKind::ControlPoint), buffers),
            (
                Stage::Domain,
                &domain.program.storage[..domain
                    .program
                    .storage
                    .partition_point(|buffer| buffer.access == StorageAccess::ReadOnly)],
            ),
        ]
        .into_iter()
        .zip(
            crate::shaders::dxbc::RESIDENT_STAGE_SRV_BASES
                .into_iter()
                .zip(stage_buffers.into_iter().skip(1)),
        ) {
            super::compute::emit_resident_stage_srvs(&mut source, stage, buffers, base, mode);
        }
    }
    if !fetch_vertex {
        source.push_str("fn dx_demand_vertex(vertex_id: u32, instance_id: u32, point: u32) {\n");
        emit_demand_vertex_body(&mut source, vertex);
    } else {
        source.push_str("fn dx_demand_vertex(raw: u32, instance: u32, point: u32) {\n    let outputs = software_inline_vertex(raw, instance);\n");
    }
    for (slot, mask) in vertex.program.declared_outputs.iter().enumerate() {
        if *mask != 0 {
            let value = if !fetch_vertex {
                format!("o{slot}")
            } else {
                format!("outputs[{slot}]")
            };
            writeln!(
                source,
                "    hull_input[point * {capture_stride}u + {slot}u] = {value};"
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
    if uses_pool(layout) || (!capture && geometry.is_some()) || retain_domain {
        let storage = if capture {
            source.push_str(
                "@group(0) @binding(10) var<storage, read_write> resident_mesh_pool: array<u32>;\n",
            );
            "resident_mesh_pool"
        } else {
            "primitive_page.workspace"
        };
        source.push_str(
            &include_str!("../../../webgpu/tessellation/mesh_resident_pool.wgsl")
                .replace("RESIDENT_MESH_STORAGE", storage),
        );
        let additional = if !capture && geometry.is_some() {
            " + RESIDENT_WORDS"
        } else {
            ""
        };
        let retained = if retain_domain {
            " + RESIDENT_DOMAIN_REGISTERS * MAX_POINTS * 4u"
        } else {
            ""
        };
        writeln!(
            source,
            "const RESIDENT_WORKSPACE_WORDS = POOL_MESH_WORDS{additional}{retained};"
        )
        .unwrap();
        if retain_domain {
            writeln!(source, "fn resident_domain_base() -> u32 {{ return resident_base + POOL_MESH_WORDS{additional}; }}").unwrap();
            source.push_str(include_str!(
                "../../../webgpu/tessellation/domain_resident_packet.wgsl"
            ));
        }
    } else {
        source.push_str(include_str!(
            "../../../webgpu/tessellation/mesh_resident_local.wgsl"
        ));
    }
    if !retain_domain {
        source.push_str(
            "
fn resident_capture_domain(count: u32) {}
fn resident_eval_domain(point: u32) {
    dx_demand_domain(bitcast<vec3f>(point_coords(resident_load_point(point))), resident_patch_id);
}
",
        );
    }
    if capture {
        let geometry_constants = if let Some((geometry, topology, stream, _)) = geometry {
            let output = geometry.program.geometry.outputs[usize::from(stream)].unwrap();
            super::geometry_demand::emit_domain_geometry(
                &mut source,
                geometry,
                topology,
                domain,
                output,
            );
            source.push_str("const dx_capture_has_geometry = true;\n");
            geometry.program.constants.as_slice()
        } else {
            source.push_str(include_str!("geometry_stream_tessellated_passthrough.wgsl"));
            &[]
        };
        source = pack_stage_constants(
            source,
            &[
                (Stage::Vertex, &vertex.program.constants),
                (Stage::Hull(HullPhaseKind::ControlPoint), constants),
                (Stage::Domain, &domain.program.constants),
                (Stage::Geometry, geometry_constants),
            ],
            7,
        );
        source.push_str(include_str!("../../../graphics/stream_output_demand.wgsl"));
        source.push_str(include_str!("geometry_stream_output.wgsl"));
        if !fetch_vertex {
            source.push_str(include_str!("../../../graphics/ia_index.wgsl"));
            source.push_str(include_str!("geometry_stream_index.wgsl"));
            source.push_str(
                "const SOFTWARE_INLINE_INDEXED = false;
fn inline_index(row: u32) -> u32 { return dx_capture_index(row); }
fn inline_cut() -> u32 { return select(65535u, 0xffffffffu, dx_capture_layout.index.y == 4u); }",
            );
        }
        source.push_str(include_str!("geometry_stream_tessellated.wgsl"));
    } else if let Some((geometry, topology, stream, mode)) = geometry {
        super::geometry_demand::emit_composed_resident(
            &mut source,
            geometry,
            topology,
            domain,
            stream,
            mode,
        );
    } else {
        source.push_str(include_str!(
            "../../../webgpu/tessellation/mesh_resident_draw.wgsl"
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
    let domain_corners = match layout.output {
        TessellationOutput::Points => 1,
        TessellationOutput::Lines => 2,
        TessellationOutput::TrianglesClockwise | TessellationOutput::TrianglesCounterClockwise => 3,
    };
    let index_capacity = point_capacity
        * if domain_corners == 3 {
            6
        } else {
            domain_corners
        };
    writeln!(source,
        "
const params = MeshParams(vec4u(0u), vec4u({a}u, {b}u, {c}u, {d}u), vec4u({e}u, {f}u, {partitioning}u, {output}u));
const PATCH_CORNERS = {corners}u;
const RESIDENT_DOMAIN_CORNERS = {domain_corners}u;
const RESIDENT_DOMAIN_REGISTERS = {registers}u;
const RESIDENT_POINT_CAPACITY = {point_capacity};
const RESIDENT_INDEX_CAPACITY = {index_capacity};
fn fixed_domain(mesh: ptr<function, Mesh>, base: u32) {{ {mesh}(mesh, base); }}"
    ).unwrap();
    (fragment, source)
}

pub(in crate::shaders::dxbc) fn link_capture(
    vertex: &Shader,
    domain: &Shader,
    patch: Patch<'_>,
    geometry: Option<(&Shader, InputTopology)>,
    fetch_vertex: bool,
) -> Option<String> {
    let geometry = if let Some((shader, topology)) = geometry {
        let stream = shader
            .program
            .geometry
            .outputs
            .iter()
            .position(Option::is_some)? as u8;
        if !demand_stage_uses_read_only_resources(shader)
            || !super::geometry_demand::supports_resident_geometry(shader, topology, stream)
        {
            return None;
        }
        Some((shader, topology, stream, PixelBufferArena::Direct))
    } else {
        None
    };
    if !supports(patch.layout, vertex, domain)
        || (!fetch_vertex && !demand_vertex_has_only_ids(vertex))
        || !demand_stage_uses_read_only_resources(vertex)
        || !demand_stage_uses_read_only_resources(domain)
        || !patch
            .phases
            .iter()
            .all(|phase| demand_stage_uses_read_only_resources(&phase.shader))
    {
        return None;
    }
    Some(
        link(
            vertex,
            domain,
            None,
            patch,
            (PixelBufferArena::Direct, [PixelBufferArena::Direct; 3], 0),
            geometry,
            Execution::StreamOutput { fetch_vertex },
        )
        .1,
    )
}

fn pack_stage_constants(
    mut source: String,
    stages: &[(Stage, &[ComputeConstantBuffer])],
    binding: u32,
) -> String {
    if stages.iter().all(|(_, constants)| constants.is_empty()) {
        return source;
    }
    let mut fields = String::new();
    // Reflection order matches the renderer's copies into the shared constant arena.
    for &(stage, constants) in stages {
        for constant in constants {
            let binding = constant_binding_base(stage) + constant.slot;
            let name = scoped_constant(stage, constant.slot);
            let table = format!("array<{BITS}, {}>", constant.registers);
            writeln!(fields, "    {name}: {table},").unwrap();
            source = source.replace(
                &format!("@group(0) @binding({binding}) var<uniform> {name}: {table};\n"),
                "",
            );
            source = source.replace(&format!("{name}["), &format!("resident_constants.{name}["));
        }
    }
    format!(
        "struct ResidentConstants {{\n{fields}}}\n@group(0) @binding({binding}) var<storage, read> resident_constants: ResidentConstants;\n{source}"
    )
}
