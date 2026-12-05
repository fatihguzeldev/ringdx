struct ColorResolve {
    extent: vec4<u32>,
    widths: vec4<u32>,
    shape: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> samples: array<u32>;
@group(0) @binding(1) var<storage, read_write> output: array<u32>;
@group(0) @binding(2) var<uniform> params: ColorResolve;

fn resolve_bits(pixel: vec2u) -> vec4u {
    let count = params.shape.w;
    let base = (pixel.x + pixel.y * params.extent.x) * count;
    let kind = params.extent.w;
    var color: vec4<f32>;
    for (var sample = 0u; sample < count; sample++) {
        let index = (base + sample) * params.shape.x;
        var packed: vec4<u32>;
        for (var word = 0u; word < params.shape.x; word++) {
            packed[word] = samples[index + word];
        }
        let bits = raster_unpack_color(packed, params.widths);
        color += raster_decode_float_color(bits, params.widths, kind) / f32(count);
    }
    return raster_encode_color(bitcast<vec4<u32>>(color), params.widths, kind);
}

fn resolve_color(pixel: vec2u) -> vec4u {
    let bits = resolve_bits(pixel);
    let kind = params.extent.w;
    if params.shape.z == 2u {
        return bitcast<vec4<u32>>(raster_decode_float_color(bits, params.widths, kind));
    }
    if params.shape.z == 1u {
        // Legacy colors expand to the renderer's byte-wise BGRA carrier. An
        // encoded sRGB target still carries the same encoded bytes.
        let bgra = raster_decode_float_color(bits, params.widths, RASTER_COLOR_UNORM).bgra;
        let channels = raster_encode_color(bitcast<vec4<u32>>(bgra), vec4<u32>(8u), RASTER_COLOR_UNORM);
        return raster_pack_color(channels, vec4<u32>(8u));
    }
    return raster_pack_color(bits, params.widths);
}

@compute @workgroup_size(8, 8)
fn resolve_samples(@builtin(global_invocation_id) id: vec3<u32>) {
    let bytes = params.shape.y;
    let pixels_per_cell = max(1u, 4u / bytes);
    let x = id.x * pixels_per_cell;
    if x >= params.extent.x || id.y >= params.extent.y { return; }
    let row = id.y * params.extent.z;
    if pixels_per_cell > 1u {
        var value = 0u;
        for (var lane = 0u; lane < pixels_per_cell && x + lane < params.extent.x; lane++) {
            value |= resolve_color(vec2<u32>(x + lane, id.y)).x << (lane * bytes * 8u);
        }
        output[row + id.x] = value;
    } else {
        let packed = resolve_color(vec2<u32>(x, id.y));
        let words = bytes / 4u;
        for (var word = 0u; word < words; word++) {
            output[row + x * words + word] = packed[word];
        }
    }
}

@compute @workgroup_size(8, 8)
fn resolve_packed(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= params.extent.xy) { return; }
    let words = params.shape.x;
    let value = raster_pack_color(resolve_bits(id.xy + vec2u(0u, params.shape.y)), params.widths);
    let address = (id.y + params.shape.z) * params.extent.z + id.x * words;
    for (var word = 0u; word < words; word++) {
        output[address + word] = value[word];
    }
}
