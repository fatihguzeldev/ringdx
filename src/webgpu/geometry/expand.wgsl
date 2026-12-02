struct Params {
    segments: vec4<u32>,
    raster: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> source: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read> counts: array<u32>;
@group(0) @binding(2) var<storage, read_write> vertices: array<vec4<u32>>;
@group(0) @binding(3) var<uniform> params: Params;

fn write_vertex(dst: u32, src: u32, valid: bool) {
    let stride = params.segments.z;
    let base = dst * stride;
    if !valid {
        vertices[base + params.raster.x] = bitcast<vec4<u32>>(vec4<f32>(2.0, 2.0, 0.0, 1.0));
        return;
    }
    let source_base = src * (stride + 1u) + 1u;
    for (var reg = 0u; reg < stride; reg += 1u) {
        vertices[base + reg] = source[source_base + reg];
    }
}

@compute @workgroup_size(64)
fn expand(@builtin(global_invocation_id) id: vec3<u32>) {
    let invocation = id.x + id.y * params.raster.y;
    if invocation >= params.segments.x {
        return;
    }
    let max_vertices = params.segments.y;
    let input = invocation * max_vertices;
    let factor = params.segments.w;
    var strip_vertices = 0u;
    for (var local = 0u; local < max_vertices; local += 1u) {
        let slot = input + local;
        let record = source[slot * (params.segments.z + 1u)];
        let emitted = local < counts[invocation] && record.y == 0u;
        if !emitted || record.x != 0u {
            strip_vertices = 0u;
        }
        if emitted {
            strip_vertices += 1u;
        }
        let valid = strip_vertices >= factor;
        let dst = slot * factor;
        if factor == 3u {
            let odd = (strip_vertices & 1u) == 0u;
            write_vertex(dst, slot - 2u, valid);
            write_vertex(dst + 1u, select(slot - 1u, slot, odd), valid);
            write_vertex(dst + 2u, select(slot, slot - 1u, odd), valid);
        } else {
            if factor == 2u {
                write_vertex(dst, slot - 1u, valid);
            }
            write_vertex(dst + factor - 1u, slot, valid);
        }
    }
}
