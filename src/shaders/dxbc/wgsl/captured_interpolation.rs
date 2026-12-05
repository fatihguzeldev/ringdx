use super::{
    BITS, FLOAT, emit_constants, emit_numeric_helpers, emit_pixel, lane, lanes, link_varyings,
    raster_module_source, textures, ty,
};
use crate::shaders::dxbc::{Shader, ShaderError, SystemValue};
use std::fmt::Write;

pub(in crate::shaders::dxbc) fn emit_captured_interpolation(
    vertex: &Shader,
    pixel: &Shader,
    vertices: u32,
    stride: u32,
    uses_texture_load: bool,
) -> Result<String, ShaderError> {
    if !(1..=3).contains(&vertices) || !stride.is_multiple_of(4) {
        return Err(ShaderError::invalid(0, "captured raster layout"));
    }
    let position = vertex
        .outputs()
        .iter()
        .find(|output| output.system_value == SystemValue::Position)
        .ok_or_else(|| ShaderError::invalid(0, "captured raster position"))?
        .location;
    let varyings = link_varyings(vertex, pixel)?;
    // The hardware interpolates one basis per mode. The fragment shader
    // reconstructs guest registers from that basis and the original vertices.
    let mut interpolation = Vec::new();
    const FLAT: &str = " @interpolate(flat)";
    for varying in &varyings {
        if varying.interpolation != FLAT && !interpolation.contains(&varying.interpolation) {
            interpolation.push(varying.interpolation);
        }
    }
    let mut result = raster_module_source(pixel);
    emit_constants(&mut result, pixel);
    textures::emit(&mut result, &[pixel], uses_texture_load);
    emit_numeric_helpers(&mut result, &[pixel]);
    super::compute::emit_raster_buffer_srvs(
        &mut result,
        pixel,
        crate::shaders::dxbc::SAMPLED_RESOURCE_GROUP,
    );
    super::compute::emit_storage_bindings(
        &mut result,
        pixel,
        crate::shaders::dxbc::SAMPLED_RESOURCE_GROUP,
    );
    let words = stride / 4;
    writeln!(result, "@group(3) @binding(2) var<storage, read> dx_capture_input: array<u32>;
fn dx_capture_register(row: u32, slot: u32) -> {BITS} {{
    let at = row * {words}u + slot * 4u;
    return {BITS}(dx_capture_input[at], dx_capture_input[at+1u], dx_capture_input[at+2u], dx_capture_input[at+3u]);
}}
struct LinkedVaryings {{
    @builtin(position) position: {FLOAT},
    @location(0) @interpolate(flat) row: u32,").unwrap();
    for (index, mode) in interpolation.iter().enumerate() {
        writeln!(
            result,
            "    @location({}){mode} weight{index}: vec3<f32>,",
            index + 1
        )
        .unwrap();
    }
    writeln!(
        result,
        "}}
@vertex fn vertex_pulled(@builtin(vertex_index) vertex: u32) -> LinkedVaryings {{
    let corner = vertex % {vertices}u;
    let basis = select(vec3<f32>(0.0), vec3<f32>(1.0), vec3<u32>(0u, 1u, 2u) == vec3<u32>(corner));
    var output: LinkedVaryings;
    output.position = bitcast<{FLOAT}>(dx_capture_register(vertex, {position}u));
    output.row = vertex - corner;"
    )
    .unwrap();
    for index in 0..interpolation.len() {
        writeln!(result, "    output.weight{index} = basis;").unwrap();
    }
    result.push_str("    return output;\n}\n");
    if !interpolation.is_empty() && vertices != 1 {
        writeln!(
            result,
            "fn dx_interpolate_register(row: u32, slot: u32, weights: vec3<f32>) -> {BITS} {{
    let first = dx_capture_register(row, slot);
    let second = dx_capture_register(row+1u, slot);
    let first_value = bitcast<{FLOAT}>(first);
    let second_value = bitcast<{FLOAT}>(second);
    var equal = first == second;
    var value = first_value * weights.x + second_value * weights.y;"
        )
        .unwrap();
        if vertices == 3 {
            writeln!(
                result,
                "    let third = dx_capture_register(row+2u, slot);
    equal &= first == third;
    value += bitcast<{FLOAT}>(third) * weights.z;"
            )
            .unwrap();
        }
        writeln!(
            result,
            "    return select(bitcast<{BITS}>(value), first, equal);\n}}"
        )
        .unwrap();
    }
    for (index, varying) in varyings.iter().enumerate() {
        let slot = varying.input.location;
        let packed: String = lanes(varying.mask).map(lane).collect();
        let kind = ty(varying.input, varying.mask);
        let expression = match interpolation
            .iter()
            .position(|mode| *mode == varying.interpolation)
        {
            Some(mode) if vertices != 1 => {
                format!("dx_interpolate_register(input.row, {slot}u, input.weight{mode})")
            }
            _ => format!("dx_capture_register(input.row, {slot}u)"),
        };
        writeln!(
            result,
            "fn dx_load_varying{index}(input: LinkedVaryings) -> {kind} {{
    return bitcast<{kind}>({expression}.{packed});
}}"
        )
        .unwrap();
    }
    emit_pixel(&mut result, pixel, &varyings, true);
    crate::shaders::dxbc::emit_pixel_storage_fallback(&mut result, pixel);
    Ok(result)
}
