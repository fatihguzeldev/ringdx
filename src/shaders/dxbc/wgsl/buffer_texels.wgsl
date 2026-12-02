// BufferEncoding in graphics/typed_format.rs owns the codec values.
fn dx_buffer_lane(lane: u32, encoding: u32) -> u32 {
    if encoding == 6u && lane < 3u { return 2u - lane; }
    return lane;
}

fn dx_buffer_packed_bits(lane: u32, encoding: u32) -> vec2<u32> {
    if encoding == 5u { return vec2u(lane * 11u, select(11u, 10u, lane == 2u)); }
    return vec2u(lane * 10u, select(10u, 2u, lane == 3u));
}

fn dx_buffer_float(word: u32, start: u32, width: u32, encoding: u32) -> u32 {
    if encoding == 0u { return dx_half_as_float(word >> start); }
    if encoding == 5u {
        return dx_half_as_float(extractBits(word, start, width) << (15u - width));
    }
    if encoding == 2u {
        let max_signed = i32((1u << (width - 1u)) - 1u);
        let signed = max(-max_signed, extractBits(bitcast<i32>(word), start, width));
        let value = dx_buffer_normalized_ratio(u32(abs(signed)), u32(max_signed));
        return bitcast<u32>(value) | select(0u, 0x80000000u, signed < 0);
    }
    return bitcast<u32>(dx_buffer_normalized_ratio(extractBits(word, start, width), (1u << width) - 1u));
}
