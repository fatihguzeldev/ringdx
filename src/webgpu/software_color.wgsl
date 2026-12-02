const RASTER_COLOR_FLOAT32 = 0u;
const RASTER_COLOR_FLOAT16 = 1u;
const RASTER_COLOR_UNORM = 2u;
const RASTER_COLOR_SNORM = 3u;
const RASTER_COLOR_SRGB = 4u;
const RASTER_COLOR_UINT = 5u;
const RASTER_COLOR_SINT = 6u;
const RASTER_COLOR_UFLOAT = 7u;

struct RasterColorFormat {
    kind: u32,
    // Stored samples contain native channel bits in RGBA order. Zero-width
    // channels are absent; loads expand their defaults before blending.
    widths: vec4<u32>,
}

struct RasterBlend {
    source: u32,
    destination: u32,
    operation: u32,
}

struct RasterColorState {
    format: RasterColorFormat,
    write_mask: u32,
    blend: bool,
    rgb: RasterBlend,
    alpha: RasterBlend,
    constant: vec4<f32>,
}

fn raster_width_mask(width: u32) -> u32 {
    if width == 32u { return 0xffffffffu; }
    return (1u << width) - 1u;
}

fn raster_sign_extend(bits: u32, width: u32) -> i32 {
    let shift = 32u - width;
    return bitcast<i32>(bits << shift) >> shift;
}

fn raster_srgb_decode(value: f32) -> f32 {
    if value <= 0.04045 { return value / 12.92; }
    return pow((value + 0.055) / 1.055, 2.4);
}

fn raster_srgb_encode(value: f32) -> f32 {
    if value <= 0.0031308 { return value * 12.92; }
    return (1.055 * pow(value, 1.0 / 2.4)) - 0.055;
}

fn raster_float_nan(value: f32) -> bool {
    return (bitcast<u32>(value) & 0x7fffffffu) > 0x7f800000u;
}

fn raster_mini_float(value: f32, fraction: u32, signed: bool) -> u32 {
    let bits = bitcast<u32>(value);
    if !signed && (bits >> 31u) != 0u && !raster_float_nan(value) { return 0u; }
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

fn raster_decode_float16(bits: u32) -> f32 {
    let sign = (bits & 0x8000u) << 16u;
    let exponent = (bits >> 10u) & 31u;
    let mantissa = bits & 1023u;
    if exponent == 0u {
        return bitcast<f32>(sign | bitcast<u32>(f32(mantissa) * 0x1p-24));
    }
    let exponent32 = select(exponent + 112u, 255u, exponent == 31u);
    return bitcast<f32>(sign | (exponent32 << 23u) | (mantissa << 13u));
}

fn raster_decode_channel(bits: u32, width: u32, lane: u32, kind: u32) -> f32 {
    if width == 0u { return f32(lane == 3u); }
    switch kind {
        case RASTER_COLOR_FLOAT32: { return bitcast<f32>(bits); }
        case RASTER_COLOR_FLOAT16: { return raster_decode_float16(bits); }
        case RASTER_COLOR_UFLOAT: { return raster_decode_float16(bits << (15u - width)); }
        case RASTER_COLOR_SNORM: {
            let maximum = i32(raster_width_mask(width - 1u));
            let signed_bits = max(-maximum, raster_sign_extend(bits, width));
            let magnitude = normalized_color_ratio(u32(abs(signed_bits)), u32(maximum));
            return select(magnitude, -magnitude, signed_bits < 0);
        }
        default: {
            let maximum = raster_width_mask(width);
            let value = normalized_color_ratio(bits & maximum, maximum);
            if kind == RASTER_COLOR_SRGB && lane < 3u { return raster_srgb_decode(value); }
            return value;
        }
    }
}

fn raster_encode_channel(source: u32, width: u32, lane: u32, kind: u32) -> u32 {
    if kind == RASTER_COLOR_UINT { return min(source, raster_width_mask(width)); }
    if kind == RASTER_COLOR_SINT {
        if width == 32u { return source; }
        let max_value = i32(raster_width_mask(width - 1u));
        return bitcast<u32>(clamp(bitcast<i32>(source), -max_value - 1, max_value)) & raster_width_mask(width);
    }
    if kind == RASTER_COLOR_FLOAT32 { return source; }
    let value = bitcast<f32>(source);
    if kind == RASTER_COLOR_FLOAT16 { return raster_mini_float(value, 10u, true); }
    if kind == RASTER_COLOR_UFLOAT { return raster_mini_float(value, width - 5u, false); }
    if kind == RASTER_COLOR_SNORM {
        let magnitude = raster_unorm(abs(value), raster_width_mask(width - 1u));
        return select(magnitude, 0u - magnitude, value < 0.0) & raster_width_mask(width);
    }
    if kind == RASTER_COLOR_SRGB && lane < 3u {
        return raster_unorm(raster_srgb_encode(value), raster_width_mask(width));
    }
    return raster_unorm(value, raster_width_mask(width));
}

fn raster_color_input(color: vec4<f32>, kind: u32) -> vec4<f32> {
    var result = color;
    if kind == RASTER_COLOR_UNORM || kind == RASTER_COLOR_SRGB || kind == RASTER_COLOR_SNORM || kind == RASTER_COLOR_UFLOAT {
        let minimum = select(0.0, -1.0, kind == RASTER_COLOR_SNORM);
        result = select(result, vec4<f32>(minimum), result < vec4<f32>(minimum));
        if kind != RASTER_COLOR_UFLOAT {
            result = select(result, vec4<f32>(1.0), result > vec4<f32>(1.0));
        }
    }
    return result;
}

// IDs follow graphics::BlendFactor and programmable::BlendOp.
fn raster_blend_factor(kind: u32, source: vec4<f32>, dest: vec4<f32>, factor: vec4<f32>) -> vec4<f32> {
    switch kind {
        case 0u: { return vec4<f32>(0.0); }
        case 1u: { return vec4<f32>(1.0); }
        case 2u: { return source; }
        case 3u: { return 1.0 - source; }
        case 4u: { return vec4<f32>(source.a); }
        case 5u: { return vec4<f32>(1.0 - source.a); }
        case 6u: { return vec4<f32>(dest.a); }
        case 7u: { return vec4<f32>(1.0 - dest.a); }
        case 8u: { return dest; }
        case 9u: { return 1.0 - dest; }
        case 10u: { return vec4<f32>(vec3<f32>(raster_extremum(source.a, 1.0 - dest.a, false)), 1.0); }
        case 11u: { return factor; }
        default: { return 1.0 - factor; }
    }
}

fn raster_extremum(x: f32, y: f32, upper: bool) -> f32 {
    if raster_float_nan(x) { return y; }
    if raster_float_nan(y) { return x; }
    if x == y && x == 0.0 {
        let a = bitcast<u32>(x);
        let b = bitcast<u32>(y);
        return bitcast<f32>(select(a | b, a & b, upper));
    }
    return select(min(x, y), max(x, y), upper);
}

fn raster_blend_lane(source: f32, dest: f32, source_factor: f32, dest_factor: f32, operation: u32) -> u32 {
    if operation >= 3u {
        return bitcast<u32>(raster_extremum(source, dest, operation == 4u));
    }
    if raster_float_nan(source) || raster_float_nan(dest) || raster_float_nan(source_factor) || raster_float_nan(dest_factor) {
        return 0x7fc00000u;
    }
    let src = source * source_factor;
    let dst = dest * dest_factor;
    switch operation {
        case 1u: { return bitcast<u32>(src - dst); }
        case 2u: { return bitcast<u32>(dst - src); }
        default: { return bitcast<u32>(src + dst); }
    }
}

fn raster_color_sample(before: vec4<u32>, shader: vec4<u32>, state: RasterColorState) -> vec4<u32> {
    let kind = state.format.kind;
    let widths = state.format.widths;
    var source = shader;
    if state.blend && kind != RASTER_COLOR_UINT && kind != RASTER_COLOR_SINT {
        let input = raster_color_input(bitcast<vec4<f32>>(shader), kind);
        let factor = raster_color_input(state.constant, kind);
        let dest = vec4<f32>(
            raster_decode_channel(before.x, widths.x, 0u, kind),
            raster_decode_channel(before.y, widths.y, 1u, kind),
            raster_decode_channel(before.z, widths.z, 2u, kind),
            raster_decode_channel(before.w, widths.w, 3u, kind)
        );
        let src_rgb = raster_blend_factor(state.rgb.source, input, dest, factor);
        let dst_rgb = raster_blend_factor(state.rgb.destination, input, dest, factor);
        let src_alpha = raster_blend_factor(state.alpha.source, input, dest, factor).a;
        let dst_alpha = raster_blend_factor(state.alpha.destination, input, dest, factor).a;
        source = vec4<u32>(
            raster_blend_lane(input.r, dest.r, src_rgb.r, dst_rgb.r, state.rgb.operation),
            raster_blend_lane(input.g, dest.g, src_rgb.g, dst_rgb.g, state.rgb.operation),
            raster_blend_lane(input.b, dest.b, src_rgb.b, dst_rgb.b, state.rgb.operation),
            raster_blend_lane(input.a, dest.a, src_alpha, dst_alpha, state.alpha.operation)
        );
    }
    var result = before;
    for (var lane = 0u; lane < 4u; lane++) {
        if (state.write_mask & (1u << lane)) != 0u && widths[lane] != 0u {
            result[lane] = raster_encode_channel(source[lane], widths[lane], lane, kind);
        }
    }
    return result;
}

fn raster_merge_fragment_color(visible: u32, shader: array<vec4<u32>, 8>, per_sample: bool, state: RasterColorState, samples: ptr<function, array<vec4<u32>, 8>>) {
    if state.write_mask == 0u { return; }
    var remaining = visible & 255u;
    while remaining != 0u {
        let index = firstTrailingBit(remaining);
        remaining &= remaining - 1u;
        let input = shader[select(0u, index, per_sample)];
        (*samples)[index] = raster_color_sample((*samples)[index], input, state);
    }
}

fn raster_unpack_color(words: vec4<u32>, widths: vec4<u32>) -> vec4<u32> {
    var channels: vec4<u32>;
    var offset = 0u;
    for (var lane = 0u; lane < 4u; lane++) {
        let width = widths[lane];
        if width != 0u {
            channels[lane] = (words[offset / 32u] >> (offset % 32u)) & raster_width_mask(width);
        }
        offset += width;
    }
    return channels;
}

fn raster_pack_color(channels: vec4<u32>, widths: vec4<u32>) -> vec4<u32> {
    var words: vec4<u32>;
    var offset = 0u;
    for (var lane = 0u; lane < 4u; lane++) {
        let width = widths[lane];
        if width != 0u {
            words[offset / 32u] |= (channels[lane] & raster_width_mask(width)) << (offset % 32u);
        }
        offset += width;
    }
    return words;
}

fn raster_decode_float_color(bits: vec4<u32>, widths: vec4<u32>, kind: u32) -> vec4<f32> {
    return vec4<f32>(
        raster_decode_channel(bits.r, widths.r, 0u, kind),
        raster_decode_channel(bits.g, widths.g, 1u, kind),
        raster_decode_channel(bits.b, widths.b, 2u, kind),
        raster_decode_channel(bits.a, widths.a, 3u, kind)
    );
}

fn raster_encode_color(bits: vec4<u32>, widths: vec4<u32>, kind: u32) -> vec4<u32> {
    var channels: vec4<u32>;
    for (var lane = 0u; lane < 4u; lane++) {
        if widths[lane] != 0u {
            channels[lane] = raster_encode_channel(bits[lane], widths[lane], lane, kind);
        }
    }
    return channels;
}

fn raster_decode_uint_color(bits: vec4<u32>, widths: vec4<u32>) -> vec4<u32> {
    return select(bits, vec4<u32>(0u, 0u, 0u, 1u), widths == vec4<u32>(0u));
}

fn raster_decode_sint_color(bits: vec4<u32>, widths: vec4<u32>) -> vec4<i32> {
    var color = vec4<i32>(0, 0, 0, 1);
    for (var lane = 0u; lane < 4u; lane++) {
        if widths[lane] != 0u {
            color[lane] = raster_sign_extend(bits[lane], widths[lane]);
        }
    }
    return color;
}
