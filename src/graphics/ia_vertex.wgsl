// Packed layouts encode four 5-bit channel widths and one conversion kind.
fn dx_ia_convert_packed(words: vec2u, encoding: u32) -> vec4u {
    let kind = (encoding >> 20u) & 7u;
    var components = vec4u(0u, 0u, 0u, select(0x3f800000u, 1u, kind <= 1u));
    var start = 0u;
    for (var lane = 0u; lane < 4u; lane += 1u) {
        let width = (encoding >> (lane * 5u)) & 31u;
        if width == 0u { break; }
        let mask = (1u << width) - 1u;
        let bits = (words[start / 32u] >> (start % 32u)) & mask;
        let signed = bitcast<i32>(bits << (32u - width)) >> (32u - width);
        start += width;
        switch kind {
            case 0u: { components[lane] = bits; }
            case 1u: { components[lane] = bitcast<u32>(signed); }
            case 3u: {
                let maximum = f32((1u << (width - 1u)) - 1u);
                components[lane] = bitcast<u32>(max(f32(signed) / maximum, -1.0));
            }
            case 4u: { components[lane] = bitcast<u32>(unpack2x16float(bits).x); }
            case 5u: { components[lane] = bitcast<u32>(unpack2x16float(bits << (15u - width)).x); }
            default: { components[lane] = bitcast<u32>(f32(bits) / f32(mask)); }
        }
    }
    if kind == 6u { return components.zyxw; }
    return components;
}

fn dx_ia_join_words(first: u32, second: u32, bit_offset: u32) -> u32 {
    if bit_offset == 0u { return first; }
    return (first >> bit_offset) | (second << (32u - bit_offset));
}
