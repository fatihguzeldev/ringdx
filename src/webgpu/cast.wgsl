struct Params {
    shape: vec4u,
    layouts: vec4u,
    origins: vec4u,
}
@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> dest: array<u32>;
@group(0) @binding(2) var<uniform> params: Params;

fn reverse_red_blue(word: u32) -> u32 {
    return (word & 0xff00ff00u) | ((word & 255u) << 16u) | ((word >> 16u) & 255u);
}

fn decode(word: u32) -> u32 {
    switch params.layouts.z {
        case 1u: { return reverse_red_blue(word); }
        case 2u: { return ((word >> 16u) & 255u) | (word & 0xff00u); }
        case 3u: { return (word >> 16u) & 255u; }
        default: { return word; }
    }
}

fn encode(word: u32) -> u32 {
    switch params.layouts.w {
        case 1u: { return reverse_red_blue(word); }
        case 2u: { return 0xff000000u | ((word & 255u) << 16u) | (word & 0xff00u); }
        case 3u: { return 0xff000000u | ((word & 255u) << 16u); }
        default: { return word; }
    }
}

@compute @workgroup_size(8, 8)
fn cast_pixels(@builtin(global_invocation_id) id: vec3u) {
    if params.layouts.y == 16u {
        if id.x < params.shape.x && id.y < params.shape.y {
            let src_index = id.y * params.shape.z + id.x * 4u;
            let dst_index = id.y * params.shape.w + id.x * 4u;
            dest[dst_index] = source[src_index];
            dest[dst_index + 1u] = source[src_index + 1u];
            dest[dst_index + 2u] = source[src_index + 2u];
            dest[dst_index + 3u] = params.layouts.w;
        }
        return;
    }
    let group = 4u / params.layouts.y;
    let first = id.x * group;
    if first >= params.shape.x || id.y >= params.shape.y {
        return;
    }
    let source_mask = 0xffffffffu >> ((4u - params.layouts.x) * 8u);
    let dest_mask = 0xffffffffu >> ((4u - params.layouts.y) * 8u);
    var packed = 0u;
    for (var lane = 0u; lane < group && first + lane < params.shape.x; lane += 1u) {
        let offset = (first + lane) * params.layouts.x;
        let source_word = source[params.origins.x + id.y * params.shape.z + offset / 4u];
        let value = (source_word >> ((offset & 3u) * 8u)) & source_mask;
        packed |= (encode(decode(value)) & dest_mask) << (lane * params.layouts.y * 8u);
    }
    dest[params.origins.y + id.y * params.shape.w + id.x] = packed;
}
