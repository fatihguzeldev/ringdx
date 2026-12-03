use super::{
    BITS, constant_binding_base, demand_stage_is_resource_free,
    demand_stage_uses_read_only_resources, demand_vertex_has_only_ids, emit_constants,
    emit_demand_vertex_body, emit_indexed_input, emit_numeric_helpers, emit_program,
    scoped_constant,
};
use crate::{
    graphics::{
        modern::{Adjacency, InputTopology},
        programmable::Assembly,
    },
    shaders::dxbc::{
        GeometryInput, GeometryOutput, Input, PixelBufferArena, RESIDENT_STAGE_SRV_BASES, Shader,
        ShaderError, Stage, StorageUse, SystemValue, tessellation::HullPhaseKind, tokens::Step,
    },
};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn link(
    vertex: &Shader,
    geometry: &Shader,
    outputs: &[Input],
    pixel: Option<&Shader>,
    input: InputTopology,
) -> Result<Option<(String, u32, u32)>, ShaderError> {
    let gs = &geometry.program;
    let Some(topology) = gs.geometry.outputs[0] else {
        return Ok(None);
    };
    if !eligible(geometry, input)
        || !demand_vertex_has_only_ids(vertex)
        || !demand_stage_is_resource_free(vertex)
        || !demand_stage_is_resource_free(geometry)
        || outputs.iter().any(|output| {
            !matches!(
                output.system_value,
                SystemValue::Arbitrary | SystemValue::Position
            )
        })
    {
        return Ok(None);
    }
    let arity = topology_arity(topology);
    let max_vertices = gs.geometry.max_vertices.unwrap();
    let per_invocation = emit_bound(gs, max_vertices).saturating_sub(arity - 1) * arity;
    if per_invocation == 0 {
        return Ok(None);
    }
    let vertices_per_primitive = per_invocation * gs.geometry.instances.unwrap_or(1);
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
    writeln!(result, "const dx_geom_candidates = {per_invocation}u;").unwrap();
    let input_overlap = emit_stages(&mut result, vertex, geometry, input, arity, false);
    result.push_str(include_str!("geometry_demand.wgsl"));
    result.push_str(
        "@vertex fn vertex_demand(
    @builtin(vertex_index) candidate: u32, @builtin(instance_index) source: u32,
) -> LinkedVaryings {
    let next_item = u32(candidate >= dx_geom_params.y);
    let linear = source * dx_geom_params.w + next_item;
    let local = candidate - next_item * dx_geom_params.y;
    let count = dx_geom_count(dx_geom_params.x);
    let primitive = linear % count;
    let instance = linear / count;
    dx_geom_assemble(primitive, instance, count);
    dx_geom_target = local % dx_geom_candidates;
    dx_demand_geometry(primitive, local / dx_geom_candidates);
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
    Ok(Some((result, vertices_per_primitive, input_overlap)))
}

pub(in crate::shaders::dxbc) fn stream_output(
    vertex: &Shader,
    geometry: &Shader,
    input: InputTopology,
    fetch: bool,
) -> Option<String> {
    let topology = geometry
        .program
        .geometry
        .outputs
        .into_iter()
        .flatten()
        .next()?;
    if !accepts_patch_input(geometry, input)
        || (!fetch && !demand_vertex_has_only_ids(vertex))
        || !demand_stage_uses_read_only_resources(vertex)
        || !demand_stage_uses_read_only_resources(geometry)
    {
        return None;
    }
    let mut result = String::new();
    emit_numeric_helpers(&mut result, &[vertex, geometry]);
    super::textures::emit_group(
        &mut result,
        &[vertex, geometry],
        vertex.uses_texture_load() || geometry.uses_texture_load(),
        1,
    );
    emit_stages(
        &mut result,
        vertex,
        geometry,
        input,
        topology_arity(topology),
        fetch,
    );
    pack_constants(&mut result, &[vertex, geometry], 7);
    result.push_str("const dx_capture_has_geometry = true;\n");
    finish_stream_output(&mut result, fetch);
    Some(result)
}

pub(in crate::shaders::dxbc) fn passthrough_stream_output(
    vertex: &Shader,
    input: InputTopology,
    fetch: bool,
) -> Option<String> {
    if (!fetch && !demand_vertex_has_only_ids(vertex))
        || !demand_stage_uses_read_only_resources(vertex)
    {
        return None;
    }
    let (arity, corner) = match input {
        InputTopology::Adjacency(Adjacency::LineList | Adjacency::LineStrip) => (2, "i + 1u"),
        InputTopology::Adjacency(Adjacency::TriangleList | Adjacency::TriangleStrip) => {
            (3, "i * 2u")
        }
        _ => (input.input_corners(), "i"),
    };
    let registers =
        crate::shaders::dxbc::tokens::register_count(&vertex.program.declared_outputs).max(1);
    let mut source = String::new();
    emit_numeric_helpers(&mut source, &[vertex]);
    super::textures::emit_group(&mut source, &[vertex], vertex.uses_texture_load(), 1);
    emit_constants(&mut source, vertex);
    emit_ia_shape(&mut source, input);
    emit_ia_walk(&mut source);
    let input_array = (input.input_corners() * registers).max(1);
    writeln!(
        source,
        "
const dx_capture_has_geometry = false;
const dx_geom_arity = {arity}u;
const dx_geom_instances = 1u;
alias DemandOutputs = array<vec4u, {registers}>;
var<private> geom_input: array<vec4u, {input_array}>;

fn dx_demand_geometry(primitive: u32, instance: u32) {{
    let bytes = dx_capture_reserve_primitive(0u, dx_geom_arity);
    if all(bytes == vec4u()) {{ return; }}
    for (var i = 0u; i < dx_geom_arity; i++) {{
        var outputs: DemandOutputs;
        for (var slot = 0u; slot < {registers}u; slot++) {{
            outputs[slot] = geom_input[({corner}) * {registers}u + slot];
        }}
        dx_capture_vertex(outputs, i, 0u);
    }}
    dx_capture_commit_primitive(0u, bytes);
}}"
    )
    .unwrap();
    emit_vertex(&mut source, vertex, registers, fetch);
    pack_constants(&mut source, &[vertex], 7);
    finish_stream_output(&mut source, fetch);
    Some(source)
}

fn finish_stream_output(result: &mut String, fetch: bool) {
    if !fetch {
        result.push_str(include_str!("../../../graphics/ia_index.wgsl"));
        result.push_str(include_str!("geometry_stream_index.wgsl"));
    }
    result.push_str(include_str!("../../../graphics/stream_output_demand.wgsl"));
    result.push_str(include_str!("geometry_stream_output_io.wgsl"));
    result.push_str(include_str!("geometry_stream_output.wgsl"));
    result.push_str(include_str!("geometry_stream_demand.wgsl"));
}

fn accepts_patch_input(geometry: &Shader, input: InputTopology) -> bool {
    match input {
        InputTopology::Patch(points) => {
            geometry.program.geometry.input == Some(GeometryInput::Patch(points))
        }
        _ => true,
    }
}

fn eligible(geometry: &Shader, input: InputTopology) -> bool {
    accepts_patch_input(geometry, input)
        && geometry.program.geometry.outputs[1..]
            .iter()
            .all(Option::is_none)
}

pub(in crate::shaders::dxbc) fn supports_resident_raster(
    vertex: &Shader,
    geometry: &Shader,
    topology: InputTopology,
    stream: u8,
) -> bool {
    supports_resident_geometry(geometry, topology, stream)
        && vertex.supports_software_inline_vertex()
}

pub(in crate::shaders::dxbc) fn supports_resident_geometry(
    geometry: &Shader,
    topology: InputTopology,
    stream: u8,
) -> bool {
    accepts_patch_input(geometry, topology)
        && geometry.program.geometry.outputs[usize::from(stream)].is_some()
        && geometry.program.storage_textures.is_empty()
}

pub(crate) fn emit_capture_buffer_srvs(
    source: &mut String,
    [vertex, hull, domain, geometry]: [&[StorageUse]; 4],
    [vertex_mode, hull_mode, domain_mode, geometry_mode]: [PixelBufferArena; 4],
) {
    use super::compute;
    super::software_fragment::emit_inline_vertex_buffers(source, vertex, vertex_mode);
    let stages = [
        (Stage::Hull(HullPhaseKind::ControlPoint), hull, hull_mode),
        (Stage::Domain, domain, domain_mode),
        (Stage::Geometry, geometry, geometry_mode),
    ];
    for ((stage, uses, mode), base) in stages.into_iter().zip(RESIDENT_STAGE_SRV_BASES) {
        compute::emit_resident_stage_srvs(source, stage, uses, base, mode);
    }
}

fn resident_vertex_count(geometry: &Shader, extra_tail: bool) -> u32 {
    geometry.program.geometry.max_vertices.unwrap()
        * geometry.program.geometry.instances.unwrap_or(1)
        * (1 + u32::from(extra_tail))
}

fn resident_components(geometry: &Shader) -> u32 {
    geometry
        .program
        .declared_outputs
        .iter()
        .map(|mask| mask.count_ones())
        .sum()
}

pub(in crate::shaders::dxbc) fn resident_raster_words(geometry: &Shader, extra_tail: bool) -> u32 {
    resident_vertex_count(geometry, extra_tail) * (resident_components(geometry) + 1)
}

pub(in crate::shaders::dxbc) fn resident_raster(
    vertex: &Shader,
    geometry: &Shader,
    pixel: Option<&Shader>,
    (topology, indexed, stream): (InputTopology, bool, u8),
    ([vertex_buffers, arena, geometry_buffers], packed_constants): ([PixelBufferArena; 3], u32),
) -> (String, String) {
    let empty = Shader::empty_pixel();
    let pixel = pixel.unwrap_or(&empty);
    let fragment = super::software_fragment::emit_software_fragment_with_stages(
        pixel,
        arena,
        packed_constants,
        None,
        &[pixel, vertex, geometry],
    );
    let mut producer = String::new();
    emit_stages(
        &mut producer,
        vertex,
        geometry,
        topology,
        topology_arity(geometry.program.geometry.outputs[usize::from(stream)].unwrap()),
        true,
    );
    pack_constants(&mut producer, &[vertex, geometry], 66);
    super::software_fragment::emit_inline_vertex_buffers(
        &mut producer,
        vertex.resident_buffer_srvs(),
        vertex_buffers,
    );
    emit_geometry_srvs(&mut producer, geometry, geometry_buffers);
    append_resident_vertex(&mut producer, vertex, geometry);
    let extra_tail = (indexed || vertex.has_unordered_access())
        && topology == InputTopology::Adjacency(Adjacency::TriangleStrip);
    emit_resident_output(&mut producer, geometry, extra_tail, stream, "resident_base");
    producer.push_str(include_str!("geometry_resident.wgsl"));
    (fragment, producer)
}

fn append_resident_vertex(producer: &mut String, vertex: &Shader, geometry: &Shader) {
    let effectful = vertex.has_unordered_access();
    writeln!(producer, "const RESIDENT_EFFECTFUL_VERTEX = {effectful};").unwrap();
    if !effectful {
        producer.push_str(
            "
fn resident_shade_vertex(row: u32, raw: u32, instance: u32) {}
fn resident_bind_vertex(row: u32, instance: u32, corner: u32) {
    var raw = row;
    if SOFTWARE_INLINE_INDEXED { raw = inline_index(row); }
    dx_demand_vertex(raw, instance, corner);
}
",
        );
        return;
    }
    let stride = crate::shaders::dxbc::geometry::input_register_count(&geometry.program);
    writeln!(
        producer,
        "
// Triangle adjacency strips can retain eight preceding vertices plus the current row.
var<private> resident_vertices: array<array<vec4u, {stride}>, 9>;
fn resident_shade_vertex(row: u32, raw: u32, instance: u32) {{
    let output = software_inline_vertex(raw, instance);
    for (var slot = 0u; slot < {stride}u; slot++) {{
        resident_vertices[row % 9u][slot] = output[slot];
    }}
}}
fn resident_bind_vertex(row: u32, instance: u32, corner: u32) {{
    for (var slot = 0u; slot < {stride}u; slot++) {{
        geom_input[corner * {stride}u + slot] = resident_vertices[row % 9u][slot];
    }}
}}
",
        stride = stride.max(1)
    )
    .unwrap();
}

pub(super) fn emit_composed_resident(
    producer: &mut String,
    geometry: &Shader,
    topology: InputTopology,
    domain: &Shader,
    stream: u8,
    geometry_buffers: PixelBufferArena,
) {
    let output = geometry.program.geometry.outputs[usize::from(stream)].unwrap();
    emit_domain_geometry(producer, geometry, topology, domain, output);
    pack_constants(producer, &[geometry], 66);
    emit_geometry_srvs(producer, geometry, geometry_buffers);
    emit_resident_output(
        producer,
        geometry,
        false,
        stream,
        "resident_base + POOL_MESH_WORDS",
    );
    producer.push_str(include_str!("geometry_resident_tessellated.wgsl"));
}

pub(super) fn emit_domain_geometry(
    producer: &mut String,
    geometry: &Shader,
    topology: InputTopology,
    domain: &Shader,
    output: GeometryOutput,
) {
    emit_constants(producer, geometry);
    let (input_stride, _) =
        emit_geometry_program(producer, geometry, topology, topology_arity(output));
    producer.push_str("fn geometry_capture_domain(corner: u32) {\n");
    for (slot, &mask) in domain
        .program
        .declared_outputs
        .iter()
        .enumerate()
        .take(input_stride as usize)
    {
        if mask != 0 {
            writeln!(
                producer,
                "geom_input[corner * {input_stride}u + {slot}u] = domain_output[{slot}u];"
            )
            .unwrap();
        }
    }
    producer.push_str("}\n");
}

fn emit_geometry_srvs(producer: &mut String, geometry: &Shader, mode: PixelBufferArena) {
    let storage = &geometry.program.storage;
    let count = storage.partition_point(|usage| usage.access == super::StorageAccess::ReadOnly);
    super::compute::emit_resident_stage_srvs(
        producer,
        Stage::Geometry,
        &storage[..count],
        RESIDENT_STAGE_SRV_BASES[2],
        mode,
    );
}

fn emit_resident_output(
    producer: &mut String,
    geometry: &Shader,
    extra_tail: bool,
    stream: u8,
    base: &str,
) {
    let vertices = resident_vertex_count(geometry, extra_tail);
    let words = resident_raster_words(geometry, extra_tail);
    let components = resident_components(geometry);
    writeln!(
        producer,
        "const GEOMETRY_RASTER_STREAM = {stream}u;\n\
        const RESIDENT_WORDS = {words}u;\n\
        const RESIDENT_COMPONENTS = {components}u;\nconst RESIDENT_PRIMITIVES = {}u;",
        vertices * components
    )
    .unwrap();
    writeln!(
        producer,
        "fn geometry_storage_base() -> u32 {{ return {base}; }}\n\
        fn geometry_put(word: u32, value: u32) {{ primitive_page.workspace[word] = value; }}\n\
        fn geometry_get(word: u32) -> u32 {{ return primitive_page.workspace[word]; }}"
    )
    .unwrap();
    producer.push_str("fn resident_store_vertex(base: u32, values: DemandOutputs) {\n");
    let mut component = 0;
    for (slot, &mask) in geometry.program.declared_outputs.iter().enumerate() {
        for lane in super::lanes(mask) {
            writeln!(
                producer,
                "geometry_put(base + {component}u, values[{slot}u][{lane}u]);"
            )
            .unwrap();
            component += 1;
        }
    }
    producer
        .push_str("}\nfn resident_load_vertex(base: u32, slot: u32) -> vec4u {\nswitch slot {\n");
    let mut component = 0;
    for (slot, &mask) in geometry
        .program
        .declared_outputs
        .iter()
        .enumerate()
        .filter(|(_, mask)| **mask != 0)
    {
        let mut lanes = [
            "0u".to_owned(),
            "0u".to_owned(),
            "0u".to_owned(),
            "0u".to_owned(),
        ];
        for lane in super::lanes(mask) {
            lanes[lane as usize] = format!("geometry_get(base + {component}u)");
            component += 1;
        }
        writeln!(
            producer,
            "case {slot}u: {{ return vec4u({}); }}",
            lanes.join(", ")
        )
        .unwrap();
    }
    producer.push_str("default: { return vec4u(0u); }\n}\n}\n");
    producer.push_str(include_str!("geometry_resident_output.wgsl"));
}

fn pack_constants(result: &mut String, stages: &[&Shader], arena_binding: u32) {
    if stages
        .iter()
        .all(|shader| shader.program.constants.is_empty())
    {
        return;
    }
    let mut fields = String::new();
    for shader in stages {
        for constant in &shader.program.constants {
            let field = scoped_constant(shader.stage, constant.slot);
            let binding = constant_binding_base(shader.stage) + constant.slot;
            let table = format!("array<{BITS}, {}>", constant.registers);
            writeln!(fields, "    {field}: {table},").unwrap();
            *result = result.replace(
                &format!("@group(0) @binding({binding}) var<uniform> {field}: {table};\n"),
                "",
            );
            *result = result.replace(
                &format!("{field}["),
                &format!("dx_capture_constants.{field}["),
            );
        }
    }
    writeln!(result, "struct CaptureConstants {{\n{fields}}}\n@group(0) @binding({arena_binding}) var<storage, read> dx_capture_constants: CaptureConstants;").unwrap();
}

fn topology_arity(topology: GeometryOutput) -> u32 {
    match topology {
        GeometryOutput::PointList => 1,
        GeometryOutput::LineStrip => 2,
        GeometryOutput::TriangleStrip => 3,
    }
}

fn emit_stages(
    result: &mut String,
    vertex: &Shader,
    geometry: &Shader,
    input: InputTopology,
    arity: u32,
    fetch: bool,
) -> u32 {
    emit_constants(result, vertex);
    emit_constants(result, geometry);
    let (input_stride, input_overlap) = emit_geometry_program(result, geometry, input, arity);
    emit_ia_walk(result);
    emit_vertex(result, vertex, input_stride, fetch);
    input_overlap
}

fn emit_geometry_program(
    result: &mut String,
    geometry: &Shader,
    input: InputTopology,
    arity: u32,
) -> (u32, u32) {
    let gs = &geometry.program;
    let max_vertices = gs.geometry.max_vertices.unwrap();
    let instances = gs.geometry.instances.unwrap_or(1);
    let input_stride = crate::shaders::dxbc::geometry::input_register_count(gs);
    let input_corners = input.input_corners();
    let input_overlap = emit_ia_shape(result, input);
    let input_array = (input_stride * input_corners).max(1);
    let output_registers = crate::shaders::dxbc::geometry::output_register_count(gs).max(1);
    writeln!(
        result,
        "const geom_max_vertices = {max_vertices}u;
const dx_geom_arity = {arity}u;
const dx_geom_instances = {instances}u;
alias DemandOutputs = array<vec4u, {output_registers}>;
var<private> geom_input: array<vec4u, {input_array}>;"
    )
    .unwrap();
    emit_indexed_input(result, Stage::Geometry, input_corners, &gs.indexed_input);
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
    emit_program(result, geometry);
    result.push_str("}\n");
    (input_stride, input_overlap)
}

fn emit_ia_shape(result: &mut String, input: InputTopology) -> u32 {
    let input_corners = input.input_corners();
    let [input_overlap, input_flags] = match input {
        InputTopology::Regular(Assembly::LineStrip) => [1, 1],
        InputTopology::Regular(Assembly::TriangleStrip) => [2, 1],
        InputTopology::Adjacency(Adjacency::LineStrip) => [3, 5],
        InputTopology::Adjacency(Adjacency::TriangleStrip) => [4, 9],
        _ => [0, 0],
    };
    let input_step = input_corners - input_overlap;
    writeln!(
        result,
        "const dx_geom_corners = {input_corners}u;
const dx_geom_overlap = {input_overlap}u;
const dx_geom_step = {input_step}u;
const dx_geom_flags = {input_flags}u;"
    )
    .unwrap();
    input_overlap
}

fn emit_ia_walk(result: &mut String) {
    result.push_str(include_str!("../../../graphics/ia_primitive.wgsl"));
    result.push_str(
        "
fn dx_geom_count(vertices: u32) -> u32 {
    return (vertices - min(vertices, dx_geom_overlap)) / dx_geom_step;
}
fn dx_geom_assemble(primitive: u32, instance: u32, count: u32) {
    for (var corner = 0u; corner < dx_geom_corners; corner++) {
        let vertex = dx_ia_corner(0u, primitive, corner,
            dx_geom_corners, dx_geom_corners, dx_geom_flags, primitive + 1u == count);
        dx_demand_vertex(vertex, instance, corner);
    }
}
",
    );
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

fn emit_vertex(result: &mut String, vertex: &Shader, input_stride: u32, fetch: bool) {
    if fetch {
        super::software_fragment::emit_vertex_function(result, vertex);
    }
    result.push_str("fn dx_demand_vertex(vertex_id: u32, instance_id: u32, corner: u32) {\n");
    if fetch {
        result.push_str("let outputs = software_inline_vertex(vertex_id, instance_id);\n");
    } else {
        emit_demand_vertex_body(result, vertex);
    }
    for (register, mask) in vertex
        .program
        .declared_outputs
        .iter()
        .enumerate()
        .take(input_stride as usize)
    {
        if *mask != 0 {
            let value = if fetch {
                format!("outputs[{register}]")
            } else {
                format!("o{register}")
            };
            writeln!(
                result,
                "geom_input[corner * {input_stride}u + {register}u] = {value};"
            )
            .unwrap();
        }
    }
    result.push_str("}\n");
}
