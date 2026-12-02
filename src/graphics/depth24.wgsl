fn dx_depth24_code(value: f32) -> u32 {
    let z = clamp(value, 0.0, 1.0);
    if !(z > 0.0) {
        return 0u;
    }
    if z == 1.0 {
        return 16777215u;
    }

    let bits = bitcast<u32>(z);
    let exponent = (bits >> 23u) & 255u;
    if exponent < 102u {
        return 0u;
    }
    let shift = 150u - exponent;
    let mantissa = (bits & 0x7fffffu) | 0x800000u;
    // Exact 48-bit mantissa * (2^24 - 1), followed by round-to-nearest.
    let shifted = mantissa << 24u;
    var low = shifted - mantissa;
    var high = (mantissa >> 8u) - select(0u, 1u, shifted < mantissa);
    if shift <= 32u {
        let rounded = low + (1u << (shift - 1u));
        high += select(0u, 1u, rounded < low);
        low = rounded;
    } else {
        high += 1u << (shift - 33u);
    }
    var code = 0u;
    if shift < 32u {
        code = (high << (32u - shift)) | (low >> shift);
    } else {
        code = high >> (shift - 32u);
    }
    return code;
}

fn dx_depth24_normalized(code: u32) -> f32 {
    if code == 0u {
        return 0.0;
    }

    // n / (2^24 - 1) is between one half and one ULP above n / 2^24.
    let scaled = f32(code) * (1.0 / 16777216.0);
    return bitcast<f32>(bitcast<u32>(scaled) + 1u);
}
