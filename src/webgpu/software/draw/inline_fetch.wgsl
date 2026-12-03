fn inline_decode(words: vec4u, format: u32, components: u32, default_w: u32) -> vec4u {
    if (format & 0x80000000u) != 0u { return dx_ia_convert_packed(words.xy, format); }
    switch format {
        case 1u: { return (vec4u(words.x) >> vec4u(0u, 8u, 16u, 24u)) & vec4u(255u); }
        case 2u: { return bitcast<vec4u>(unpack4x8unorm(words.x)); }
        case 3u: {
            var result = vec4u(0u, 0u, 0u, default_w);
            for (var lane = 0u; lane < components; lane++) {
                let raw = words[lane / 2u] << (16u - (lane & 1u) * 16u);
                result[lane] = bitcast<u32>(bitcast<i32>(raw) >> 16u);
            }
            return result;
        }
        case 4u: {
            let low = bitcast<vec2u>(unpack2x16snorm(words.x));
            let high = bitcast<vec2u>(unpack2x16snorm(words.y));
            if components == 2u { return vec4u(low, 0u, default_w); }
            return vec4u(low, high);
        }
        default: {
            return vec4u(
                words.xy,
                select(0u, words.z, components >= 3u),
                select(default_w, words.w, components == 4u),
            );
        }
    }
}

fn software_inline_vertex(raw: u32, instance: u32) -> array<vec4u, 32> {
    let bias = captured_arguments[select(2u, 3u, SOFTWARE_INLINE_INDEXED)];
    return dx_software_vertex(software_inline_inputs(vec2u(raw + bias, raw), instance));
}
