fn texel_multiply_words(x: u32, y: u32) -> vec2<u32> {
    let x_lo = x & 65535u;
    let x_hi = x >> 16u;
    let y_lo = y & 65535u;
    let y_hi = y >> 16u;
    let low = x_lo * y_lo;
    let middle = x_hi * y_lo + (low >> 16u);
    let carry = x_lo * y_hi + (middle & 65535u);
    let hi = x_hi * y_hi + (middle >> 16u) + (carry >> 16u);
    let lo = (carry << 16u) | (low & 65535u);
    return vec2<u32>(lo, hi);
}

fn texel_width_mask(width: u32) -> u32 {
    if width == 32u { return 0xffffffffu; }
    return (1u << width) - 1u;
}

fn texel_float_nan(value: f32) -> bool {
    return (bitcast<u32>(value) & 0x7fffffffu) > 0x7f800000u;
}

fn texel_encode_mini_float(value: f32, fraction: u32, signed: bool) -> u32 {
    let bits = bitcast<u32>(value);
    if !signed && (bits >> 31u) != 0u && !texel_float_nan(value) { return 0u; }
    let sign = select(0u, (bits >> 31u) << (5u + fraction), signed);
    let exponent = (bits >> 23u) & 255u;
    let mantissa = bits & 0x7fffffu;
    let infinity = 31u << fraction;
    if exponent == 255u {
        return sign | infinity | select(0u, 1u << (fraction - 1u), mantissa != 0u);
    }
    if exponent > 142u { return sign | (infinity - 1u); }
    var shift = 23u - fraction;
    var base = 0u;
    var significand = mantissa;
    if exponent < 113u {
        shift += 113u - exponent;
        significand |= 0x800000u;
    } else {
        base = (exponent - 112u) << fraction;
    }
    if shift > 24u { return sign; }
    var encoded = base + (significand >> shift);
    // R11G11B10_FLOAT uses round-to-nearest-even. Binary16 color conversion
    // truncates magnitude under the Direct3D high-to-low float conversion rule.
    if !signed {
        let halfway = 1u << (shift - 1u);
        let remainder = significand & ((halfway << 1u) - 1u);
        encoded += u32(remainder > halfway || (remainder == halfway && (encoded & 1u) != 0u));
    }
    return sign | min(encoded, infinity - 1u);
}

fn texel_encode_unorm(value: f32, maximum: u32) -> u32 {
    if !(value > 0.0) { return 0u; }
    if value >= 1.0 { return maximum; }
    // Convert the f32 significand exactly. Multiplication in f32 first can
    // round onto the wrong side of a D24 half-integer.
    let bits = bitcast<u32>(value);
    let shift = 150u - (bits >> 23u);
    if shift > 48u { return 0u; }
    let significand = (bits & 0x007fffffu) | 0x00800000u;
    let product = texel_multiply_words(significand, maximum);
    var integer = 0u;
    var half = 0u;
    var remainder = 0u;
    var low = 0u;
    if shift < 32u {
        integer = (product.x >> shift) | (product.y << (32u - shift));
        half = 1u << (shift - 1u);
        remainder = product.x & ((half << 1u) - 1u);
    } else if shift == 32u {
        integer = product.y;
        half = 0x80000000u;
        remainder = product.x;
    } else {
        let hi_shift = shift - 32u;
        integer = product.y >> hi_shift;
        half = 1u << (hi_shift - 1u);
        remainder = product.y & ((half << 1u) - 1u);
        low = product.x;
    }
    return integer + u32(remainder > half || (remainder == half && (low != 0u || (integer & 1u) != 0u)));
}

fn texel_encode_snorm(value: f32, width: u32) -> u32 {
    let magnitude = texel_encode_unorm(abs(value), texel_width_mask(width - 1u));
    return select(magnitude, 0u - magnitude, value < 0.0) & texel_width_mask(width);
}

fn texel_encode_sint(source: u32, width: u32) -> u32 {
    if width == 32u { return source; }
    let max_value = i32(texel_width_mask(width - 1u));
    return bitcast<u32>(clamp(bitcast<i32>(source), -max_value - 1, max_value)) & texel_width_mask(width);
}
