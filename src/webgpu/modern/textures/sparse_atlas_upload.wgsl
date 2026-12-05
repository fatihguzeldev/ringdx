struct SparseSample {
    source: vec4u, // offset, row pitch, bytes per sample, samples per texel
    shape: vec4u, // width, height, sample, interpretation
    position: vec4u, // destination x, y, layer, swap red/blue
    channels: vec4u,
}

@group(0) @binding(0) var<storage, read> page: array<u32>;
@group(0) @binding(1) var atlas: texture_storage_2d_array<rgba32uint, write>;
@group(0) @binding(2) var<uniform> parameters: SparseSample;

fn raw_sample(address: u32, bytes: u32) -> vec4u {
    let start = address / 4u;
    if bytes < 4u {
        let shift = (address % 4u) * 8u;
        return vec4u((page[start] >> shift) & texel_width_mask(bytes * 8u), 0u, 0u, 0u);
    }
    var bits = vec4u(0u);
    for (var word = 0u; word < bytes / 4u; word++) {
        bits[word] = page[start + word];
    }
    return bits;
}

fn sparse_sample(bits: vec4u, kind: u32, swap_rb: bool, widths: vec4u) -> vec4u {
    // Color kinds 0–8 match the shared raster format decoder.
    if kind <= RASTER_COLOR_OPAQUE_UNORM {
        var channels = raster_unpack_color(bits, widths);
        if swap_rb { channels = channels.zyxw; }
        if kind == RASTER_COLOR_UINT {
            return raster_decode_uint_color(channels, widths);
        }
        if kind == RASTER_COLOR_SINT {
            return bitcast<vec4u>(raster_decode_sint_color(channels, widths));
        }
        return bitcast<vec4u>(raster_decode_float_color(channels, widths, kind));
    }
    switch kind {
        case 9u: {
            return bitcast<vec4u>(vec4f(normalized_color_ratio(bits.x & 0xffffu, 65535u), 0.0, 0.0, 1.0));
        }
        case 10u: {
            return bitcast<vec4u>(vec4f(normalized_color_ratio(bits.x & 0xffffffu, 16777215u), 0.0, 0.0, 1.0));
        }
        case 11u: {
            return vec4u(bits.x, 0u, 0u, bitcast<u32>(1.0f));
        }
        case 12u: {
            return vec4u(0u, bits.x >> 24u, 0u, 1u);
        }
        case 13u: {
            return vec4u(0u, bits.y & 255u, 0u, 1u);
        }
        case 14u: {
            let channels = (vec3u(bits.x) >> vec3u(0u, 9u, 18u)) & vec3u(511u);
            let scale = exp2(f32(bits.x >> 27u) - 24.0);
            return bitcast<vec4u>(vec4f(vec3f(channels) * scale, 1.0));
        }
        default: {
            let channels = raster_unpack_color(bits, vec4u(10u, 10u, 10u, 2u));
            let rgb = (vec3f(channels.xyz) - vec3f(384.0)) / 510.0;
            return bitcast<vec4u>(vec4f(rgb, f32(channels.w) / 3.0));
        }
    }
}

@compute @workgroup_size(8, 8)
fn upload(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= parameters.shape.xy) { return; }
    let offset = parameters.source.x + id.y * parameters.source.y
        + (id.x * parameters.source.w + parameters.shape.z) * parameters.source.z;
    let bits = raw_sample(offset, parameters.source.z);
    let value = sparse_sample(bits, parameters.shape.w, parameters.position.w != 0u, parameters.channels);
    textureStore(atlas, vec2i(parameters.position.xy + id.xy), i32(parameters.position.z), value);
}
