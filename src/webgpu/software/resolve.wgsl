struct ColorResolve {
    extent: vec4<u32>,
    widths: vec4<u32>,
    // Words per sample, output format or packed xy offset, source samples.
    shape: vec4<u32>,
    // Source row stride in pixels, slab-local xy offset and resolve mode.
    source: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> samples: array<u32>;
@group(0) @binding(1) var<storage, read_write> output: array<u32>;
@group(0) @binding(2) var<uniform> params: ColorResolve;

const RESOLVE_DECOMPRESS = 0u;
const RESOLVE_MAX = 2u;
const RESOLVE_AVERAGE = 3u;

fn resolve_bits(pixel: vec2u) -> vec4u {
    let count = params.shape.w;
    let p = pixel + params.source.yz;
    let base = (p.x + p.y * params.source.x) * count;
    let mode = params.source.w;
    let kind = params.extent.w;
    var selected: vec4u;
    var color: vec4<f32>;
    for (var sample = 0u; sample < count; sample++) {
        let index = (base + sample) * params.shape.x;
        var packed: vec4<u32>;
        for (var word = 0u; word < params.shape.x; word++) {
            packed[word] = samples[index + word];
        }
        let bits = raster_unpack_color(packed, params.widths);
        if kind == RASTER_COLOR_UINT || kind == RASTER_COLOR_SINT {
            // Comparing through f32 would collapse distinct 32-bit integers.
            var greater = bits > selected;
            if kind == RASTER_COLOR_SINT {
                greater = raster_decode_sint_color(bits, params.widths)
                    > raster_decode_sint_color(selected, params.widths);
            }
            if sample == 0u {
                selected = bits;
            } else {
                selected = select(selected, bits, greater == vec4<bool>(mode == RESOLVE_MAX));
            }
        } else {
            let value = raster_decode_float_color(bits, params.widths, kind);
            if mode == RESOLVE_AVERAGE {
                color += value / f32(count);
            } else if sample == 0u {
                color = value;
            } else {
                for (var lane = 0u; lane < 4u; lane++) {
                    color[lane] = raster_extremum(color[lane], value[lane], mode == RESOLVE_MAX);
                }
            }
        }
    }
    if kind == RASTER_COLOR_UINT || kind == RASTER_COLOR_SINT { return selected; }
    return raster_encode_color(bitcast<vec4<u32>>(color), params.widths, kind);
}

fn resolve_color(pixel: vec2u) -> vec4u {
    let bits = resolve_bits(pixel);
    let kind = params.extent.w;
    if params.shape.z == 2u {
        if kind == RASTER_COLOR_UINT { return raster_decode_uint_color(bits, params.widths); }
        if kind == RASTER_COLOR_SINT { return bitcast<vec4u>(raster_decode_sint_color(bits, params.widths)); }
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
    let copy = params.source.w == RESOLVE_DECOMPRESS;
    let stride = words * select(1u, params.shape.w, copy);
    let address = (id.y + params.shape.z) * params.extent.z + (id.x + params.shape.y) * stride;
    if copy {
        let p = id.xy + params.source.yz;
        let base = (p.x + p.y * params.source.x) * stride;
        for (var i = 0u; i < stride; i++) {
            output[address + i] = samples[base + i];
        }
        return;
    }
    let value = raster_pack_color(resolve_bits(id.xy), params.widths);
    for (var word = 0u; word < words; word++) {
        output[address + word] = value[word];
    }
}
