use crate::shaders::dxbc::{Input, SystemValue};
use std::fmt::Write;

pub(super) fn source(outputs: &[Input]) -> (u32, String) {
    let mut shader = String::from(
        "\nfn software_primitive_distances(row: u32) -> SoftwareDistances {
    var distances: SoftwareDistances;
",
    );
    let mut clip_planes = 0;
    for output in outputs
        .iter()
        .filter(|output| output.system_value.is_clip_or_cull())
    {
        let register = output.location;
        for lane in 0..4 {
            if output.mask & (1 << lane) == 0 {
                continue;
            }
            writeln!(
                shader,
                "    {{
        let bits = vec3<u32>(software_vertex(row, 0u, {register}u)[{lane}u],
            software_vertex(row, 1u, {register}u)[{lane}u],
            software_vertex(row, 2u, {register}u)[{lane}u]);
        let magnitude = bits & vec3<u32>(0x7fffffffu);
        let unordered = magnitude > vec3<u32>(0x7f800000u);"
            )
            .unwrap();
            if output.system_value == SystemValue::ClipDistance {
                writeln!(
                    shader,
                    "        distances.rejected = distances.rejected || any(unordered);
        let finite_limit = (bits & vec3<u32>(0x80000000u)) | vec3<u32>(0x7f7fffffu);
        distances.clip[{clip_planes}u] = bitcast<vec3<f32>>(
            select(bits, finite_limit, magnitude == vec3<u32>(0x7f800000u)));
    }}"
                )
                .unwrap();
                clip_planes += 1;
            } else {
                shader.push_str("        let negative = bitcast<vec3<f32>>(bits) < vec3<f32>(0.0);
        distances.rejected = distances.rejected || all(select(negative, vec3<bool>(true), unordered));
    }\n");
            }
        }
    }
    shader.push_str("    return distances;\n}\n");
    (clip_planes, shader)
}
