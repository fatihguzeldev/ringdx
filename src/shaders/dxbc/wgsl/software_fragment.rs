use super::{
    BITS, Registers, emit_constants, emit_numeric_helpers, emit_program, emit_program_with_discard,
    emit_registers, scoped_constant,
};
use crate::shaders::dxbc::{
    BUFFER_SRV_SLOTS, PixelBufferArena, SOFTWARE_CONSTANT_ARENA_BINDING,
    SOFTWARE_VERTEX_CONSTANTS_BINDING, STORAGE_BOUNDS_BINDING, Shader, Stage, StorageAccess,
    StorageUse,
};
use std::fmt::Write;

mod quad;
pub(super) mod wave;

pub(in crate::shaders::dxbc) fn emit_software_fragment(
    shader: &Shader,
    buffer_arena: PixelBufferArena,
    coalesced_constants: u32,
    inline_vertex: Option<(&Shader, PixelBufferArena)>,
) -> String {
    let numeric = [shader, inline_vertex.map_or(shader, |(vertex, _)| vertex)];
    let stage_count = 1 + usize::from(inline_vertex.is_some());
    emit_software_fragment_with_stages(
        shader,
        buffer_arena,
        coalesced_constants,
        inline_vertex,
        &numeric[..stage_count],
    )
}

pub(super) fn emit_software_fragment_with_stages(
    shader: &Shader,
    buffer_arena: PixelBufferArena,
    coalesced_constants: u32,
    inline_vertex: Option<(&Shader, PixelBufferArena)>,
    numeric: &[&Shader],
) -> String {
    let mut source = String::new();
    emit_constants(&mut source, shader);
    emit_numeric_helpers(&mut source, numeric);
    if let Some((vertex, vertex_buffers)) = inline_vertex {
        emit_inline_vertex(&mut source, vertex, vertex_buffers);
    }
    if buffer_arena == PixelBufferArena::Direct {
        super::compute::emit_storage_bindings(&mut source, shader, 1);
        super::compute::emit_raster_buffer_srvs(&mut source, shader, 1);
    } else {
        super::compute::emit_pixel_buffer_arena(
            &mut source,
            shader,
            1,
            buffer_arena == PixelBufferArena::Paged,
        );
    }
    super::textures::emit_group(
        &mut source,
        numeric,
        numeric.iter().any(|shader| shader.uses_texture_load()),
        1,
    );
    writeln!(
        source,
        "struct DxSoftwareFragment {{
    survives: bool,
    colors: array<{BITS}, 8>,
    depth: f32,
    coverage: u32,
    stencil_ref: u32,
}}"
    )
    .unwrap();
    let (lane, survives) = if shader.software_fragment_needs_quad() {
        quad::emit(&mut source, shader);
        ("[dx_active]", "(dx_survives & (1u << dx_active)) != 0u")
    } else {
        let interpolation = if shader.pulls_interpolation() {
            ", dx_interpolation: SoftwareInterpolation"
        } else {
            ""
        };
        writeln!(source, "fn dx_software_fragment(inputs: array<{BITS}, 32>, interpolated_depth: f32, input_coverage: u32{interpolation}) -> DxSoftwareFragment {{").unwrap();
        emit_registers(&mut source, shader);
        for (slot, &read) in shader.program.input_read.iter().enumerate() {
            if read != 0 {
                writeln!(source, "v{slot} = inputs[{slot}];").unwrap();
            }
        }
        emit_program_with_discard(
            &mut source,
            shader,
            "var discarded: DxSoftwareFragment; return discarded;",
            Registers {
                stage: shader.stage,
                lane: None,
                software_pixel: true,
            },
        );
        ("", "true")
    };
    writeln!(
        source,
        "var out: DxSoftwareFragment;\nout.survives = {survives};"
    )
    .unwrap();
    for (slot, &mask) in shader.program.declared_outputs.iter().enumerate() {
        if mask != 0 {
            writeln!(source, "out.colors[{slot}] = o{slot}{lane};").unwrap();
        }
    }
    if shader.program.depth_output.is_some() {
        writeln!(source, "out.depth = bitcast<f32>(o_depth{lane}.x);").unwrap();
    } else {
        source.push_str("out.depth = interpolated_depth;\n");
    }
    if shader.program.output_coverage {
        writeln!(source, "out.coverage = o_coverage{lane}.x;").unwrap();
    } else {
        source.push_str("out.coverage = 0xffffffffu;\n");
    }
    if shader.program.output_stencil_ref {
        writeln!(source, "out.stencil_ref = o_stencil_ref{lane}.x & 255u;").unwrap();
    }
    source.push_str("return out;\n}\n");
    crate::shaders::dxbc::emit_pixel_storage_fallback(&mut source, shader);
    if coalesced_constants != 0 {
        return pack_constants(source, shader, coalesced_constants);
    }
    source
}

#[cfg(target_arch = "wasm32")]
pub(in crate::shaders::dxbc) fn emit_software_vertex(
    vertex: &Shader,
    buffer_arena: PixelBufferArena,
) -> String {
    let mut source = String::new();
    emit_numeric_helpers(&mut source, &[vertex]);
    emit_inline_vertex(&mut source, vertex, buffer_arena);
    super::textures::emit_group(&mut source, &[vertex], vertex.uses_texture_load(), 1);
    source
}

pub(super) fn emit_inline_vertex_buffers(
    source: &mut String,
    storage: &[StorageUse],
    buffer_arena: PixelBufferArena,
) {
    if storage.is_empty() {
        return;
    }
    if buffer_arena == PixelBufferArena::Direct {
        super::compute::emit_raster_buffer_srvs_for_stage(source, Stage::Vertex, storage, 0);
    } else {
        writeln!(source, "@group(0) @binding({STORAGE_BOUNDS_BINDING}) var<uniform> dx_vertex_bounds: array<{BITS}, {BUFFER_SRV_SLOTS}>;").unwrap();
        super::compute::emit_capture_arena_srvs(
            source,
            Stage::Vertex,
            storage.iter().copied(),
            buffer_arena == PixelBufferArena::Paged,
            "dx_vertex_bounds",
        );
    }
}

fn emit_inline_vertex(source: &mut String, vertex: &Shader, buffer_arena: PixelBufferArena) {
    let storage = &vertex.program.storage;
    if vertex.has_unordered_access() {
        let inputs: Vec<_> = storage
            .iter()
            .copied()
            .filter(|use_| use_.access == StorageAccess::ReadOnly)
            .collect();
        emit_inline_vertex_buffers(source, &inputs, buffer_arena);
    } else {
        emit_inline_vertex_buffers(source, storage, buffer_arena);
    }
    let mut constants = String::new();
    emit_constants(&mut constants, vertex);
    emit_vertex_function(source, vertex);
    if vertex.program.constants.is_empty() {
        source.push_str(&constants);
        return;
    }
    // Structure fields follow the register-aligned slot order of the renderer's copies.
    let mut declarations = String::from("struct DxSoftwareVertexConstants {\n");
    for slot in 0..14 {
        let Some(buffer) = vertex
            .program
            .constants
            .iter()
            .find(|buffer| buffer.slot == slot)
        else {
            continue;
        };
        let field = scoped_constant(vertex.stage, slot);
        let table = format!("array<{BITS}, {}>", buffer.registers);
        writeln!(declarations, "    {field}: {table},").unwrap();
        constants = constants.replace(
            &format!("@group(0) @binding({slot}) var<uniform> {field}: {table};\n"),
            "",
        );
        let from = format!("{field}[");
        let to = format!("dx_software_vertex_constants.{field}[");
        constants = constants.replace(&from, &to);
        *source = source.replace(&from, &to);
    }
    writeln!(source, "{declarations}}}\n@group(0) @binding({SOFTWARE_VERTEX_CONSTANTS_BINDING}) var<storage, read> dx_software_vertex_constants: DxSoftwareVertexConstants;").unwrap();
    source.push_str(&constants);
}

pub(super) fn emit_vertex_function(source: &mut String, vertex: &Shader) {
    writeln!(
        source,
        "fn dx_software_vertex(inputs: array<{BITS}, 32>) -> array<{BITS}, 32> {{"
    )
    .unwrap();
    emit_registers(source, vertex);
    for (slot, &read) in vertex.program.input_read.iter().enumerate() {
        if read != 0 {
            writeln!(source, "v{slot} = inputs[{slot}];").unwrap();
        }
    }
    emit_program(source, vertex);
    writeln!(source, "var outputs: array<{BITS}, 32>;").unwrap();
    for (slot, &mask) in vertex.program.declared_outputs.iter().enumerate() {
        if mask != 0 {
            writeln!(source, "outputs[{slot}] = o{slot};").unwrap();
        }
    }
    source.push_str("return outputs;\n}\n");
}

fn pack_constants(mut source: String, shader: &Shader, mask: u32) -> String {
    let mut result = String::from("struct DxSoftwareConstants {\n");
    // Slot order matches the renderer's byte copies. Every field uses 16-byte-aligned registers.
    for slot in 0..14 {
        let binding = slot + 14;
        if mask & (1 << binding) == 0 {
            continue;
        }
        let constant = shader
            .program
            .constants
            .iter()
            .find(|constant| constant.slot == slot)
            .unwrap();
        let field = scoped_constant(shader.stage, slot);
        let table = format!("array<{BITS}, {}>", constant.registers);
        writeln!(result, "    {field}: {table},").unwrap();
        source = source.replace(
            &format!("@group(0) @binding({binding}) var<uniform> {field}: {table};\n"),
            "",
        );
        source = source.replace(
            &format!("{field}["),
            &format!("dx_software_constants.{field}["),
        );
    }
    writeln!(result, "}}\n@group(0) @binding({SOFTWARE_CONSTANT_ARENA_BINDING}) var<storage, read> dx_software_constants: DxSoftwareConstants;").unwrap();
    result.push_str(&source);
    result
}
