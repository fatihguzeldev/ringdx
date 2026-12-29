fn dx_extract_bits(width: vec4<u32>, offset: vec4<u32>, value: vec4<u32>, signed: bool) -> vec4<u32> {
    let count = width & vec4<u32>(31u);
    let start = offset & vec4<u32>(31u);
    let left = vec4<u32>(32u) - min(vec4<u32>(32u), count + start);
    let right = (left + start) & vec4<u32>(31u);
    let shifted = value << (left & vec4<u32>(31u));
    let bits = select(shifted >> right, bitcast<vec4<u32>>(bitcast<vec4<i32>>(shifted) >> right), signed);
    return select(vec4<u32>(0u), bits, count != vec4<u32>(0u));
}

fn dx_insert_bits(width: vec4<u32>, offset: vec4<u32>, value: vec4<u32>, base: vec4<u32>) -> vec4<u32> {
    let start = offset & vec4<u32>(31u);
    let mask = ((vec4<u32>(1u) << (width & vec4<u32>(31u))) - vec4<u32>(1u)) << start;
    return ((value << start) & mask) | (base & ~mask);
}

fn dx_float_as_half(bits: u32) -> u32 {
    let sign = (bits >> 16u) & 0x8000u;
    let exponent = (bits >> 23u) & 255u;
    let fraction = bits & 0x7fffffu;
    if exponent == 255u { return sign | select(0x7c00u, 0x7e00u, fraction != 0u); }
    // DXBC narrows toward zero, preserving denormals and clamping finite overflow.
    if exponent >= 143u { return sign | 0x7bffu; }
    if exponent >= 113u { return sign | ((exponent - 112u) << 10u) | (fraction >> 13u); }
    if exponent >= 103u { return sign | ((0x800000u | fraction) >> (126u - exponent)); }
    return sign;
}

fn dx_pack_half(value: vec4<u32>) -> vec4<u32> {
    return vec4<u32>(dx_float_as_half(value.x), dx_float_as_half(value.y),
        dx_float_as_half(value.z), dx_float_as_half(value.w));
}

fn dx_half_as_float(bits: u32) -> u32 {
    let sign = (bits & 0x8000u) << 16u;
    let exponent = (bits >> 10u) & 31u;
    let fraction = bits & 1023u;
    if exponent == 31u { return sign | 0x7f800000u | (fraction << 13u); }
    if exponent != 0u { return sign | ((exponent + 112u) << 23u) | (fraction << 13u); }
    if fraction == 0u { return sign; }
    let leading = firstLeadingBit(fraction);
    let mantissa = (fraction << (23u - leading)) & 0x7fffffu;
    return sign | ((103u + leading) << 23u) | mantissa;
}

fn dx_unpack_half(value: vec4<u32>) -> vec4<u32> {
    return vec4<u32>(dx_half_as_float(value.x), dx_half_as_float(value.y),
        dx_half_as_float(value.z), dx_half_as_float(value.w));
}

fn dx_msad(reference_bytes: vec4<u32>, source: vec4<u32>, base: vec4<u32>) -> vec4<u32> {
    var sum = base;
    for (var shift = 0u; shift < 32u; shift += 8u) {
        let a = extractBits(reference_bytes, shift, 8u);
        let b = extractBits(source, shift, 8u);
        sum += select(max(a, b) - min(a, b), vec4<u32>(0), a == vec4<u32>(0));
    }
    return sum;
}
