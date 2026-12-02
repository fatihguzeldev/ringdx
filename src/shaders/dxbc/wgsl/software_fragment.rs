use super::{
    BITS, emit_constants, emit_numeric_helpers, emit_program_with_discard, emit_registers,
};
use crate::shaders::dxbc::Shader;
use std::fmt::Write;

mod quad;

pub(in crate::shaders::dxbc) fn emit_software_fragment(
    shader: &Shader,
    buffer_arena: bool,
) -> String {
    let mut source = String::new();
    emit_constants(&mut source, shader);
    emit_numeric_helpers(&mut source, &[shader]);
    if buffer_arena {
        super::compute::emit_pixel_buffer_arena(&mut source, shader, 1);
    } else {
        super::compute::emit_storage_bindings(&mut source, shader, 1);
        super::compute::emit_raster_buffer_srvs(&mut source, shader, 1);
    }
    super::textures::emit_group(&mut source, &[shader], shader.uses_texture_load(), 1);
    writeln!(
        source,
        "struct DxSoftwareFragment {{
    survives: bool,
    colors: array<{BITS}, 8>,
    depth: f32,
    coverage: u32,
}}"
    )
    .unwrap();
    let (lane, survives) = if shader.software_fragment_needs_quad() {
        quad::emit(&mut source, shader);
        ("[dx_active]", "(dx_survives & (1u << dx_active)) != 0u")
    } else {
        writeln!(source, "fn dx_software_fragment(inputs: array<{BITS}, 32>, interpolated_depth: f32, input_coverage: u32) -> DxSoftwareFragment {{").unwrap();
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
    source.push_str("return out;\n}\n");
    crate::shaders::dxbc::emit_pixel_storage_fallback(&mut source, shader);
    source
}
