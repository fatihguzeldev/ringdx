// The integer ratio rounds once to float32. WebGPU's floating divide can
// lower to reciprocal followed by multiplication, which rounds twice.
fn normalized_color_ratio(value: u32, maximum: u32) -> f32 {
    if value == 0u { return 0.0; }
    if value == maximum { return 1.0; }
    var exponent = firstLeadingBit(maximum) - firstLeadingBit(value);
    var numerator = value << exponent;
    if numerator < maximum {
        numerator <<= 1u;
        exponent += 1u;
    }
    var remainder = numerator - maximum;
    var fraction = 0u;
    if maximum <= 512u {
        let scaled = remainder << 23u;
        fraction = scaled / maximum;
        remainder = scaled - fraction * maximum;
    } else if maximum <= 65535u {
        let upper = remainder << 16u;
        let high = upper / maximum;
        let lower = (upper - high * maximum) << 7u;
        let low = lower / maximum;
        fraction = (high << 7u) | low;
        remainder = lower - low * maximum;
    } else {
        let upper = remainder << 8u;
        let high = upper / maximum;
        let middle = (upper - high * maximum) << 8u;
        let mid = middle / maximum;
        let lower = (middle - mid * maximum) << 7u;
        let low = lower / maximum;
        fraction = (high << 15u) | (mid << 7u) | low;
        remainder = lower - low * maximum;
    }
    let twice = remainder << 1u;
    let round_up = twice > maximum || (twice == maximum && (fraction & 1u) != 0u);
    return bitcast<f32>(((127u - exponent) << 23u) + fraction + u32(round_up));
}
