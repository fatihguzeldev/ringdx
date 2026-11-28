struct BlitParams {
    source_rect: vec4i,
    target_rect: vec4i,
    formats_rop_flags: vec4u,
    keys: vec4u,
    fill: vec4u,
}

@group(0) @binding(0) var<uniform> blit: BlitParams;
@group(0) @binding(1) var blit_source: texture_2d<f32>;
@group(0) @binding(2) var blit_destination: texture_2d<f32>;
@group(0) @binding(3) var blit_palettes: texture_2d<f32>;

fn rop3(op: u32, pattern: u32, src: u32, dst: u32) -> u32 {
    switch op {
        case 0u: { return 0u; }
        case 0xffu: { return 0xffffffffu; }
        case 0xccu: { return src; }
        case 0xf0u: { return pattern; }
        default: {
            var result = 0u;
            for (var i = 0u; i < 8u; i += 1u) {
                if ((op & (1u << i)) != 0u) {
                    let p = select(~pattern, pattern, (i & 4u) != 0u);
                    let s = select(~src, src, (i & 2u) != 0u);
                    let d = select(~dst, dst, (i & 1u) != 0u);
                    result |= p & s & d;
                }
            }
            return result;
        }
    }
}

fn converted_source(raw: u32, source_format: u32, target_format: u32) -> u32 {
    if (source_format == target_format) { return raw; }
    var color = fixed_alpha(raw_to_color(raw, source_format), source_format);
    if (source_format == indexed8) {
        color = textureLoad(blit_palettes, vec2i(i32(raw & 255u), 0), 0);
    }
    if (target_format == indexed8) {
        var best = 0u;
        var best_error = 4.0;
        for (var index = 0u; index < 256u; index += 1u) {
            let delta = textureLoad(blit_palettes, vec2i(i32(index), 1), 0).rgb - color.rgb;
            let error = dot(delta, delta);
            if (error < best_error) {
                best = index;
                best_error = error;
            }
        }
        return best;
    }
    return color_to_raw(color, target_format);
}

fn scaled_coordinate(offset: u32, source_extent: u32, target_extent: u32) -> i32 {
    if (offset <= 0xffffffffu / source_extent) {
        return i32(offset * source_extent / target_extent);
    }

    // Each bit extends the quotient/remainder by 2*q and a conditional offset.
    // Comparing to the distance from the divisor keeps the remainder in u32.
    var remaining = 32u - countLeadingZeros(source_extent);
    var quotient = 0u;
    var remainder = 0u;
    while (remaining > 0u) {
        remaining -= 1u;
        quotient *= 2u;
        let distance = target_extent - remainder;
        if (remainder >= distance) {
            remainder -= distance;
            quotient += 1u;
        } else {
            remainder *= 2u;
        }
        if ((source_extent & (1u << remaining)) != 0u) {
            let offset_distance = target_extent - offset;
            if (remainder >= offset_distance) {
                remainder -= offset_distance;
                quotient += 1u;
            } else {
                remainder += offset;
            }
        }
    }
    return i32(quotient);
}

@fragment fn blit_fragment(input: FullscreenVertex) -> @location(0) vec4f {
    let p = vec2i(input.position.xy);
    let config = blit.formats_rop_flags;
    let flags = config.w;
    var source = blit.fill.x;
    var destination = 0u;
    if ((flags & 32u) != 0u) {
        destination = color_to_raw(textureLoad(blit_destination, p, 0), config.y);
    }
    if ((flags & 4u) != 0u && (destination < blit.keys.z || destination > blit.keys.w)) {
        discard;
    }
    if ((flags & 1u) != 0u) {
        let source_size = blit.source_rect.zw - blit.source_rect.xy;
        let target_size = bitcast<vec2u>(blit.target_rect.zw) - bitcast<vec2u>(blit.target_rect.xy);
        let offset = bitcast<vec2u>(p) - bitcast<vec2u>(blit.target_rect.xy);
        var sample_offset = vec2i(
            scaled_coordinate(offset.x, u32(source_size.x), target_size.x),
            scaled_coordinate(offset.y, u32(source_size.y), target_size.y));

        if ((flags & 8u) != 0u) { sample_offset.x = source_size.x - 1 - sample_offset.x; }
        if ((flags & 16u) != 0u) { sample_offset.y = source_size.y - 1 - sample_offset.y; }
        let pixel = textureLoad(blit_source, blit.source_rect.xy + sample_offset, 0);
        let raw = color_to_raw(pixel, config.x);
        if ((flags & 2u) != 0u && raw >= blit.keys.x && raw <= blit.keys.y) {
            discard;
        }
        source = converted_source(raw, config.x, config.y);
    }
    let bits = rop3(config.z, blit.fill.x, source, destination);
    return raw_to_color(bits, config.y);
}
