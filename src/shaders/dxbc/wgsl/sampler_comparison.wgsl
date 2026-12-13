struct DxSamplerComparison {
    predicate: u32,
    reference: f32,
    unorm_bits: u32,
    channel: u32,
}
const DX_ORDINARY_SAMPLE = DxSamplerComparison(0u, 0.0, 0u, 0u);

fn dx_sample_unorm_code(value: f32, width: u32) -> u32 {
    if !(value > 0.0) { return 0u; }
    let maximum = (1u << width) - 1u;
    if value >= 1.0 { return maximum; }
    let bits = bitcast<u32>(value);
    let exponent = (bits >> 23u) & 255u;
    if exponent < 126u - width { return 0u; }
    let shift = 150u - exponent;
    let mantissa = (bits & 0x7fffffu) | 0x800000u;

    // Keep the fractional bits through the hardware depth conversion so
    // fractional quantization boundaries are not rounded twice in f32.
    let shifted = mantissa << width;
    var low = shifted - mantissa;
    var high = (mantissa >> (32u - width)) - select(0u, 1u, shifted < mantissa);
    if shift < 33u {
        let rounded = low + (1u << (shift - 1u));
        high += select(0u, 1u, rounded < low);
        low = rounded;
    } else {
        high += 1u << (shift - 33u);
    }
    if shift < 32u {
        return (high << (32u - shift)) | (low >> shift);
    }
    return high >> (shift - 32u);
}

fn dx_compare_sample(color: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    if comparison.predicate == 0u { return color; }
    if comparison.predicate == 8u { return vec4<f32>(1.0); }
    var reference = comparison.reference;
    var depth = select(color[comparison.channel & 3u], f32(comparison.channel & 1u), comparison.channel >= 4u);
    if comparison.unorm_bits != 0u {
        reference = f32(dx_sample_unorm_code(reference, comparison.unorm_bits));
        depth = f32(dx_sample_unorm_code(depth, comparison.unorm_bits));
    } else {
        let ref_bits = bitcast<u32>(reference) & 0x7fffffffu;
        let texel_bits = bitcast<u32>(depth) & 0x7fffffffu;
        if ref_bits > 0x7f800000u || texel_bits > 0x7f800000u {
            return vec4<f32>(select(0.0, 1.0, comparison.predicate == 6u));
        }
        reference = select(reference, 0.0, ref_bits < 0x00800000u);
        depth = select(depth, 0.0, texel_bits < 0x00800000u);
    }
    var passes = false;
    switch comparison.predicate {
        case 2u: { passes = reference < depth; }
        case 3u: { passes = reference == depth; }
        case 4u: { passes = reference <= depth; }
        case 5u: { passes = reference > depth; }
        case 6u: { passes = reference != depth; }
        case 7u: { passes = reference >= depth; }
        default: {}
    }
    return vec4<f32>(select(0.0, 1.0, passes));
}
