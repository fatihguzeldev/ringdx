use std::fmt::Write;

pub(super) fn emit(source: &mut String, lanes: [[Option<(u32, bool)>; 4]; 32]) {
    source.push_str("
struct SoftwareInterpolation {
    row: u32,
    triangle: RasterTriangle,
    reciprocal: vec3f,
    pixel: vec2i,
    centroid: vec2i,
}

fn software_evaluate_input(context: SoftwareInterpolation, slot: u32, at: vec2i, current: vec4u) -> vec4u {
    let weights = software_interpolate(context.triangle, at, context.reciprocal);
    var values = current;
    switch slot {
");
    for (slot, lanes) in lanes.into_iter().enumerate() {
        if lanes.iter().all(Option::is_none) {
            continue;
        }
        writeln!(source, "case {slot}u: {{").unwrap();
        for (lane, input) in lanes.into_iter().enumerate() {
            if let Some((register, perspective)) = input {
                let weights = if perspective { "perspective" } else { "linear" };
                writeln!(
                    source,
                    "values[{lane}] = bitcast<u32>(dot(weights.{weights}, vec3f(
    bitcast<f32>(software_vertex(context.row, 0u, {register}u)[{lane}]),
    bitcast<f32>(software_vertex(context.row, 1u, {register}u)[{lane}]),
    bitcast<f32>(software_vertex(context.row, 2u, {register}u)[{lane}]))));"
                )
                .unwrap();
            }
        }
        source.push_str("}\n");
    }
    source.push_str("default: {}\n    }\n    return values;\n}\n");
}

pub(super) fn emit_quad(result: &mut String, source: &str) {
    result.push_str(&source
        .replace("/* INTERPOLATION_LOCALS */", "var interpolation: array<SoftwareInterpolation,4>;")
        .replace("/* INTERPOLATION_CURRENT */", "interpolation[lane] = SoftwareInterpolation(row, triangle, reciprocal, pixel, centroid);")
        .replace("/* INTERPOLATION_NEIGHBOR */", "interpolation[lane] = SoftwareInterpolation(row, triangle, reciprocal, center, centroid_at);")
        .replace("/* INTERPOLATION_ARGUMENT */", ", interpolation"));
}
